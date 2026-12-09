"""File-level inventory. No normal Desktop initialization or writes to the source."""
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import tempfile
import unicodedata
from urllib.parse import unquote

def path_key(path):
    return unicodedata.normalize('NFC', path).casefold()

def portable(path):
    parts = path.split('/')
    return all(p and p not in ('.', '..') and not p.endswith(('.', ' '))
               and not re.search(r'[<>:"\\|?*\x00-\x1f]', p)
               and not re.fullmatch(r'(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])',p.split('.')[0],re.I)
               for p in parts)

def signature(info):
    return [info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns]

def linked(info):
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info,'st_file_attributes',0) & 0x400)

def scan(root, scratch):
    rows, metadata, notes, errors = {}, {}, {}, []
    queue = []
    def walk(folder, parent, opened=None):
        try:
            names = sorted(os.listdir(opened if opened is not None else folder))
        except OSError as e:
            errors.append([parent or '.',type(e).__name__])
            return
        for name in names:
            rel = '/'.join(filter(None,(parent,name)))
            path = folder/name
            lookup = name if opened is not None else path
            row = rows[rel] = {'path':rel}
            try:
                info = os.stat(lookup,dir_fd=opened,follow_symlinks=False)
                row['stat'] = signature(info)
                if linked(info):
                    row.update(kind='link',link=os.readlink(lookup,dir_fd=opened))
                    if rel=='.slash' or parent=='.slash':errors.append([rel,'linked metadata'])
                elif stat.S_ISDIR(info.st_mode):
                    row['kind']='directory'
                    if opened is None:
                        walk(path,rel)
                    else:
                        fd=os.open(name,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=opened)
                        try:
                            if signature(os.fstat(fd))!=row['stat']:raise ValueError('changed directory')
                            walk(path,rel,fd)
                        finally: os.close(fd)
                elif stat.S_ISREG(info.st_mode):
                    row['kind']='file'
                    flags=os.O_RDONLY|getattr(os,'O_NOFOLLOW',0)|getattr(os,'O_BINARY',0)
                    with os.fdopen(os.open(lookup,flags,dir_fd=opened),'rb') as stream:
                        if signature(os.fstat(stream.fileno()))!=row['stat']:raise ValueError('changed file')
                        digest=hashlib.sha256()
                        is_meta=parent=='.slash' and name.endswith('.json') and (
                            name.startswith('team_sync_') or name in METADATA)
                        is_note=not rel.startswith('.slash/') and name.lower().endswith('.md')
                        payload=bytearray() if is_note or is_meta else None
                        dbcopy=parent=='.slash' and name in ('slash.db','slash.db-wal')
                        target=(scratch/name).open('wb') if dbcopy else None
                        try:
                            while block:=stream.read(1024*1024):
                                digest.update(block)
                                if target:target.write(block)
                                if payload is not None:payload.extend(block)
                        finally:
                            if target:target.close()
                        if signature(os.fstat(stream.fileno()))!=row['stat']:raise ValueError('changed during read')
                        row['sha256']=digest.hexdigest()
                    if is_meta:metadata[name]=json.loads(payload)
                    if is_note:
                        body=payload.decode('utf-8-sig')
                        front=re.match(r'^---\r?\n(.*?)\r?\n---(?:\r?\n|$)',body,re.S)
                        uid=re.search(r'''(?m)^slash_id:\s*['"]?([\w-]+)''',front[1]) if front else None
                        if uid:
                            from uuid import UUID
                            row['fileId']=str(UUID(uid[1]))
                        markup = re.sub(r"(?<!`)(`+)(?!`)[^\n]*?(?<!`)\1(?!`)", "", body)
                        notes[rel] = []
                        for wiki, angled, plain in re.findall(r'!?\[\[([^\]|]+)(?:\|[^\]]*)?\]\]|\]\(\s*<([^>]+)>\s*\)|\]\(([^)]+)\)', markup):
                            target = unquote((wiki or angled or plain).split('#')[0].strip())
                            if target and not re.match(r'\w+:|//', target):
                                notes[rel].append((target, bool(wiki)))
                else:row['kind']='special'
            except (OSError,ValueError,TypeError) as e:
                row['error']=type(e).__name__
                errors.append([rel,row['error']])
    root_id=signature(root.lstat())
    if linked(root.lstat()):raise ValueError('source root is a link')
    if os.name=='posix':
        fd=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
        try:walk(root,'',fd)
        finally:os.close(fd)
    else:walk(root,'')
    if (scratch/'slash.db').exists():
        try:
            db=sqlite3.connect((scratch/'slash.db').as_uri()+'?mode=ro',uri=True)
            try:
                db.row_factory=sqlite3.Row
                if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='transfer_queue'").fetchone():
                    queue=[dict(r) for r in db.execute('SELECT id,vault_id,hash,asset_path,direction,status,total_bytes,transferred_bytes,retry_count FROM transfer_queue ORDER BY id')]
            finally:db.close()
        except sqlite3.Error as e:errors.append(['.slash/slash.db',type(e).__name__])
    if signature(root.lstat())!=root_id:errors.append(['.','source directory changed'])
    return rows,metadata,notes,queue,errors,root_id

METADATA={'team_directory_mappings.json','team_file_mappings.json','team_path_mappings.json','vault_binding.json','unified_sync_state.json','sync_state.json'}
