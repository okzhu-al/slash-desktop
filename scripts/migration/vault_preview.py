"""Generate Phase 1 G's read-only manifest from a quiesced vault or an isolated copy."""
import sys
sys.dont_write_bytecode=True
import argparse
from collections import defaultdict
import getpass
import hashlib
import json
import os
from pathlib import Path
import posixpath
import tempfile
from urllib.parse import urlsplit, urlencode
from urllib.request import Request,build_opener,HTTPRedirectHandler
from uuid import UUID

from vault_inventory import scan, path_key, portable

def inside(path, parent):
    return path==parent or path.startswith(parent+'/')

def relative(p):
    p=p.replace('\\','/').rstrip('/')
    if not portable(p):raise ValueError('unsafe relative path')
    return p

def uid(raw):
    return str(UUID(raw))

def fingerprint(obj):
    return hashlib.sha256(json.dumps(obj,sort_keys=True,ensure_ascii=True,separators=(',',':')).encode()).hexdigest()

def authorized(scope,path):
    boundaries=[v.rstrip('/') for v in scope['managed_dirs'] if inside(path,v.rstrip('/'))]
    deepest=max(boundaries,key=len,default='')
    return any(d['role'] in ('owner','team_member') and inside(path,d['directory_path'].rstrip('/'))
               and (not deepest or inside(d['directory_path'].rstrip('/'),deepest))
               and d['directory_path'].rstrip('/').upper() not in PARA for d in scope['scope_dirs'])

PARA={'00_INBOX','01_PROJECTS','02_AREAS','03_RESOURCE','03_RESOURCES','04_ARCHIVE','04_ARCHIVES'}

class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self,*args):return None

def fetch_team(server,team,user,token):
    """Only authenticated GETs. The caller supplies an already issued migration credential."""
    target=urlsplit(server)
    if target.username or target.password or target.query or target.fragment or not target.hostname:
        raise ValueError('invalid server address')
    if target.scheme!='https' and not (target.scheme=='http' and target.hostname in ('127.0.0.1','localhost','::1')):
        raise ValueError('non-local server requires HTTPS')
    opener=build_opener(NoRedirect())
    def get(path):
        req=Request(server.rstrip('/')+'/api/v2/'+path,headers={'Authorization':'Bearer '+token})
        with opener.open(req,timeout=20) as response:return json.load(response)
    account=get('auth/me')
    if uid(account['id'])!=uid(user):raise ValueError('credential account mismatch')
    query='?'+urlencode({'vault_id':uid(team)})
    scope=get('team/my-scope'+query)
    if scope['vault_id']!=team:raise ValueError('scope team mismatch')
    vaults=get('sync/vaults')
    team_name=next(v['name'] for v in vaults if v['id']==team and v['space_type']=='team')
    files={};directories={};hashes={};editors={}
    def visit(nodes):
        for n in nodes:
            p=relative(n['path'])
            if n['is_dir']:
                if authorized(scope,p):directories[p]=n.get('directory_id')
                visit(n.get('children') or [])
            elif authorized(scope,p):
                files[p]=n.get('file_id')
                editors[p]=n.get('editor_id')
                if n.get('content_hash'):hashes[p]=n['content_hash']
    visit(get('sync/vaults/tree'+query))
    if scope!=get('team/my-scope'+query):raise ValueError('scope changed during preview')
    return dict(scope=scope,files=files,editors=editors,hashes=hashes,directories=directories,server=server,user=user,username=account['username'],name=team_name)

def history(meta):
    maps=[];teams=set();bindings=defaultdict(list);baseline={};errors=[];backup=[]
    for name,data in meta.items():
        try:
            if not isinstance(data,dict):raise ValueError('unsupported metadata layout')
            if name=='vault_binding.json':
                for b in data.get('bindings',[data]):
                    if b['mode']=='personal':backup.append('legacy personal server')
                    elif b['mode']=='team':
                        t=uid(b['teamVaultId']);teams.add(t);bindings[t].append((b['serverUrl'].rstrip('/'),uid(b['userId'])))
                    else:raise ValueError('unknown binding mode')
            elif name in ('team_directory_mappings.json','team_file_mappings.json','team_path_mappings.json'):
                groups=data.get('teams')
                if groups is None and name=='team_path_mappings.json':groups={data['vault_id']:data['mappings']}
                for team,group in groups.items():
                    t=uid(team);teams.add(t)
                    if name=='team_path_mappings.json':
                        for local,remote in group.items():maps.append((t,relative(local),relative(remote),None,'directory','active'))
                    else:
                        is_file=name=='team_file_mappings.json'
                        for identity,entry in group['files' if is_file else 'directories'].items():
                            field='file_id' if is_file else 'directory_id'
                            if uid(identity)!=uid(entry[field]):raise ValueError('inconsistent mapping UUID')
                            maps.append((t,relative(entry['local_path']),relative(entry['remote_path']),uid(identity),'file' if is_file else 'directory',entry['status']))
            elif name=='unified_sync_state.json':
                for p,state in data.items():
                    if not isinstance(state,dict):raise ValueError('invalid baseline')
                    baseline.setdefault(relative(p),{}).update({k:v for k,v in state.items() if k in ('team_hash','personal_hash','local_snapshot','file_id')})
            elif name=='team_sync_state.json':teams.add(uid(data['vault_id']))
            elif name.startswith('team_sync_'):
                t=uid(name[len('team_sync_'):-5]);teams.add(t)
                for path,h in data.items():baseline.setdefault(relative(path),{}).update(legacyTeam=t,legacyTeamHash=h)
            elif name=='sync_state.json':
                backup.append('legacy personal baseline')
                for path,h in data.items():baseline.setdefault(relative(path),{})['legacyPersonalHash']=h
        except (KeyError,TypeError,AttributeError,ValueError) as e:errors.append([name,'invalid historical evidence: '+type(e).__name__])
    return maps,teams,bindings,baseline,errors,sorted(set(backup))

def plan(root,inventory,remotes):
    rows,meta,notes,queue,errors,root_id=inventory
    maps,teams,bindings,base,issues,backup=history(meta)
    for q in queue:
        if q['status']!='completed' and q['vault_id'] and q['vault_id'] not in teams:
            issues.append([q['asset_path'],'unresolved transfer destination'])
    for p in ('.slash/sync_vault_id','.slash/sync-service.json'):
        if p in rows and not maps and not bindings:issues.append([p,'connection evidence requires identification'])
    teams.update(remotes)
    issues+=errors
    for t in sorted(teams):
        r=remotes.get(t)
        if not r:issues.append([t,'scope unavailable']);continue
        if bindings[t] and any(pair!=(r['server'].rstrip('/'),r['user']) for pair in bindings[t]):
            issues.append([t,'binding identity mismatch']);continue
    uncertain=bool(issues)
    remote_ids=defaultdict(list);remote_rows={}
    for t,r in remotes.items():
        if not r or any(item[0]==t for item in issues):continue
        for path,identity in r.get('directories',{}).items():
            remote_rows[t,path,'directory']=identity
        for path,fid in r['files'].items():
            if authorized(r['scope'],path):
                remote_rows[t,path,'file']=fid
                if fid:remote_ids[fid].append((t,path))
        for d in (r['scope'].get('registered_dirs') or [])+r['scope']['scope_dirs']:
            p=d['directory_path'].rstrip('/')
            if authorized(r['scope'],p):remote_rows[t,p,'directory']=d.get('directory_id')
    pending_downloads={q['asset_path'].replace('\\','/'):q for q in queue if q['direction']=='download' and q['status']!='completed'}
    seen=set()
    def decide(row,category,reason,targets=()):
        row.update(disposition=category,reason=reason,targets=list(targets))
    ids=defaultdict(list)
    for p,row in rows.items():
        if row.get('fileId'):ids[row['fileId']].append(p)
    for p,row in sorted(rows.items()):
        kind=row.get('kind');state=base.get(p,{})
        if state:row['baseline']=state
        if state.get('legacyTeam') and not state.get('file_id'):
            # Legacy team_sync_<id> keys are remote, not authoritative local paths.
            row['legacyBaselineOnly']=True
        if row.get('error') or kind in ('link','special') or not portable(p):
            decide(row,'review','unreadable, nonportable or non-regular source');continue
        if inside(p,'.slash') and not inside(p,'.slash/assets'):
            reason='preserve application state outside sync roots'
            if p.endswith(('slash.db','slash.db-wal','slash.db-shm')):reason='preserve database and queue outside sync roots'
            elif p.split('/')[-1] in meta:reason='historical evidence; never copy as a new binding'
            elif p.endswith('.part') or '/transfers/' in p:reason='partial transfer; retain locally for review'
            elif p.startswith('.slash/recovery/'):reason='retain recovery copy outside sync roots'
            decide(row,'internal',reason);continue
        if (not inside(p,'.slash/assets') and any(part.startswith('.') for part in p.split('/'))) or p.endswith(('.part','.tmp')):
            decide(row,'review','hidden or incomplete item');continue
        if uncertain:
            decide(row,'review','source or authorization evidence incomplete');continue
        fid=row.get('fileId')
        if fid and (len(ids[fid])>1 or (state.get('file_id') and state['file_id']!=fid)):
            decide(row,'review','duplicate or inconsistent file UUID');continue
        candidates=[];denied=False
        for t,local,remote,identity,mkind,status in maps:
            exact=mkind=='file'
            if not (p==local or (not exact and inside(p,local)) or (exact and fid and fid==identity)):continue
            row.setdefault('historicalClaims',[]).append(dict(team=t,localPath=local,remotePath=remote,id=identity,status=status))
            scope=remotes[t]['scope'];dest=remote+p[len(local):] if not exact else remote
            if exact and fid!=identity:denied=True
            if not exact and identity:
                boundaries=[d for d in (scope.get('registered_dirs') or [])+scope['managed_scope_dirs']+scope['scope_dirs'] if d.get('directory_id')==identity]
                if not boundaries:denied=True
                else:dest=boundaries[0]['directory_path'].rstrip('/')+p[len(local):]
            if status!='active':denied=True
            candidates.append((t,dest,len(local),exact))
        by_id=remote_ids.get(fid,[]) if fid else []
        if len(set(t for t,_,_,_ in candidates)|{t for t,_ in by_id})>1:
            decide(row,'review','multiple teams claim source');continue
        if candidates or by_id:
            if candidates:
                n=max((exact,length) for _,_,length,exact in candidates)
                choices={(t,d) for t,d,length,exact in candidates if (exact,length)==n}
            else:choices=set(by_id)
            if by_id and len(by_id)==1:choices=set(by_id)
            if len(choices)!=1:denied=True
            t,d=sorted(choices)[0]
            remote_id=remote_rows.get((t,d,kind))
            if denied or not authorized(remotes[t]['scope'],d) or (remote_id and kind=='file' and remote_id!=fid):
                decide(row,'review','historical claim revoked, ambiguous or identity mismatch');continue
            seen.add((t,d,kind))
            row['remotePath']=d;row['currentRemoteId']=remote_id
            if kind=='file' and (t,d,kind) not in remote_rows:
                decide(row,'team-conflict','authorized local-only content; preserve each device version',[t])
            else:decide(row,'team','historical mapping or file UUID within current member scope',[t])
            if kind=='file' and state.get('local_snapshot'):row['differsFromLocalSnapshot']=row['sha256']!=state['local_snapshot']
        elif any(t not in {m[0] for m in maps} for t in teams):
            decide(row,'review','team history present without local mapping evidence')
        elif state.get('team_hash') or state.get('legacyTeam') or (teams and kind=='file' and p.lower().endswith('.md') and not fid):
            decide(row,'review','team baseline without mapping or insufficient file identity')
        elif (inside(p,'assets') or inside(p,'.slash/assets')) and kind=='file':decide(row,'review','await attachment reference analysis')
        elif kind=='directory' or p.lower().endswith('.md'):
            decide(row,'personal','no historical or authorized remote claim',['personal'])
        else:decide(row,'review','unclassified file type')
    for (team,local,remote,identity,kind,status) in maps:
        if local not in rows and not (identity and (team,remote,kind) in seen):
            issues.append([local,'historical local mapping absent',team,remote,identity])
    references=defaultdict(list);missing=[];cross=[]
    titles = defaultdict(list)
    for note in notes:
        if not note.startswith("."):
            titles[posixpath.basename(note).removesuffix(".md")].append(note)
    for p,links in notes.items():
        if p.startswith('.'):continue
        for link, wiki in links:
            link=link.replace('\\','/')
            path=posixpath.normpath(link.lstrip('/') if link.startswith(('/','assets/','.slash/assets/')) else posixpath.join(posixpath.dirname(p),link))
            if path not in rows and path+'.md' in rows:path+='.md'
            if wiki and path not in rows and '/' not in link:
                matches = titles.get(link.removesuffix('.md'), [])
                if len(matches) == 1:
                    path = matches[0]
            if path not in rows:
                missing.append({'source':p,'reference':link});continue
            references[path].append(p)
    for p,sources in references.items():
        row=rows[p]
        if (inside(p,'assets') or inside(p,'.slash/assets')) and row.get('kind')=='file' and not row.get('error'):
            targets=set().union(*(rows[src]['targets'] for src in sources))
            stem=p.split('/')[-1].split('.')[0]
            if len(stem)==64 and stem.lower()!=row['sha256']:
                decide(row,'review','attachment filename digest differs from actual bytes')
            elif any(path==p or path.endswith('/'+p) or (q.get('hash') and q['hash']==stem) for path,q in pending_downloads.items()):
                decide(row,'review','incomplete download; keep queue paused')
            elif portable(p) and not uncertain and all(rows[src]['targets'] for src in sources) and targets:
                decide(row,'shared' if len(targets)>1 else ('personal' if targets=={'personal'} else 'team'),'referenced by classified notes',sorted(targets))
            row['referencedBy']=sorted(set(sources))
        else:
            for src in sources:
                if rows[src]['targets']!=row['targets']:cross.append({'source':src,'target':p})
    remote_only=[{'team':t,'remotePath':p,'kind':k,'id':i,'disposition':'remote-only','reason':'authorized remote item without verified local counterpart'} for (t,p,k),i in sorted(remote_rows.items()) if (t,p,k) not in seen]
    return dict(formatVersion=1,mode='read-only-preview',source=str(root),sourceIdentity=root_id,
                sourceFingerprint=fingerprint([(p,r.get('stat'),r.get('sha256'),r.get('link'),r.get('error')) for p,r in sorted(rows.items())]),
                entries=list(sorted(rows.values(),key=lambda r:r['path'])),remoteOnly=remote_only,missingReferences=missing,crossVaultLinks=cross,
                transferQueue=queue,issues=issues,legacyPersonalBackup=backup,teams=sorted(teams),
                baselineWithoutLocalFile={p:v for p,v in base.items() if p not in rows},
                scopeFingerprints={t:fingerprint(r) for t,r in remotes.items() if r},syncAllowed=False)

def generate(root,remotes):
    requested=Path(root).absolute()
    root=requested.parent.resolve(strict=True)/requested.name
    if root.is_symlink() or not root.is_dir():raise ValueError('provide the physical source directory')
    temp=Path(tempfile.gettempdir()).resolve()
    if temp==root or root in temp.parents:raise ValueError('scratch directory is inside source')
    with tempfile.TemporaryDirectory(prefix='slash-g-',dir=temp) as work:
        first=Path(work)/'first';first.mkdir()
        manifest=plan(root,scan(root,first),remotes)
        second=Path(work)/'second';second.mkdir()
        check=plan(root,scan(root,second),remotes)
        if manifest!=check:raise ValueError('source changed during inventory; discard preview')
    targets={'personal':str(root)}
    for team,r in remotes.items():
        if not r or any(i[0]==team for i in manifest['issues']):continue
        folder=r['name']+'-'+r['username']
        target=root.parent/folder
        if not portable(folder) or '/' in folder or target.is_symlink() or target.exists() or path_key(str(target)) in {path_key(v) for v in targets.values()}:
            manifest['issues'].append([team,'invalid, occupied or colliding target']);continue
        targets[team]=str(target)
    manifest['targetRoots']=targets
    collisions=defaultdict(list)
    for row in manifest['entries']:
        for t in row['targets']:
            p=row.get('remotePath',row['path']) if t!='personal' else row['path']
            collisions[t,path_key(p)].append(row)
    for (t,p),colliding in collisions.items():
        if len(colliding)>1:
            manifest['issues'].append([p,'case or Unicode target collision'])
            for row in colliding:row.update(disposition='review',reason='colliding target paths',targets=[])
    by_path={r['path']:r for r in manifest['entries']}
    for row in manifest['entries']:
        if any(not by_path[p]['targets'] for p in row.get('referencedBy',[])):
            row.update(disposition='review',reason='referencing note has unresolved destination',targets=[])
        if any(t not in targets for t in row['targets']):
            row.update(disposition='review',reason='destination root unavailable',targets=[])
        row['destinations']={t:(row.get('remotePath',row['path']) if t!='personal' else row['path']) for t in row['targets']}
    manifest['directoryPolicy']='Directory decisions apply only to the directory entry. Evaluate each descendant independently.'
    manifest['legacyBackupStatus']='not compared'
    manifest['evidenceFingerprint']=fingerprint(manifest)
    return manifest

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source',type=Path)
    parser.add_argument('--team',nargs=3,action='append',metavar=('TEAM_UUID','SERVER','USER_UUID'),default=[])
    parser.add_argument('--personal-backup',type=Path,help='optional restored legacy personal backup directory, read only')
    parser.add_argument('--output',type=Path,required=True,help='new report in an existing external directory')
    args=parser.parse_args()
    remotes={}
    for team,server,user in args.team:
        team=uid(team);user=uid(user)
        if team in remotes:parser.error('duplicate remote team ID')
        try:remotes[team]=fetch_team(server,team,user,getpass.getpass('Read-only session token for '+team+': '))
        except (OSError,ValueError,KeyError,TypeError,StopIteration) as e:
            print('Read-only evidence unavailable:',team,type(e).__name__,file=sys.stderr);remotes[team]=None
    root=args.source.absolute()
    out=args.output.parent.resolve(strict=True)/args.output.name
    sources=[root]+([args.personal_backup.absolute()] if args.personal_backup else [])
    for source in sources:
        physical=source.resolve(strict=True)
        if out==physical or physical in out.parents:parser.error('report must be outside evidence roots')
    report=generate(root,remotes)
    if args.personal_backup:
        if sources[0].resolve()==sources[1].resolve() or any(a.resolve() in b.resolve().parents for a,b in (sources,sources[::-1])):parser.error('source and backup must be independent')
        backup=generate(args.personal_backup,{})
        local={r['path']:r for r in report['entries']}
        report['legacyBackupStatus']='compared with supplied offline copy'
        report['legacyBackupReview']={'source':backup['source'],'fingerprint':backup['evidenceFingerprint'],'issues':backup['issues'],'items':[dict(path=r['path'],sha256=r.get('sha256'),reason='backup only or different; review before recovery') for r in backup['entries'] if r.get('kind')=='file' and (r['path'] not in local or r.get('sha256')!=local[r['path']].get('sha256'))]}
        del report['evidenceFingerprint']
        report['evidenceFingerprint']=fingerprint(report)
    for target in report['targetRoots'].values():
        if Path(target) in out.parents:parser.error('report inside target')
    encoded=json.dumps(report,ensure_ascii=True,indent=2)
    with os.fdopen(os.open(out,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600),'w',encoding='utf-8') as stream:stream.write(encoded)
    print(len(report['entries']),'local entries;',len(report['remoteOnly']),'remote only;',len(report['issues']),'issues;',out)

if __name__=='__main__':main()
