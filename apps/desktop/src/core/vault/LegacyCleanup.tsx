import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';

export interface LegacyAccount {address:string; username:string; owner:string; vault:string}
export interface CleanupChoice {account:LegacyAccount; password:string}
interface CleanupResult {removed:number; retained:number; localSkipped:number; serverSkipped:number}

export function clearLegacyNotes(path:string, choice:CleanupChoice) {
    return invoke<CleanupResult>('legacy_cleanup_apply', {path, ...choice});
}

export function LegacyCleanupChoice({accounts, choice, onChange, disabled=false}:{
    accounts:LegacyAccount[]; choice:CleanupChoice|null; onChange:(choice:CleanupChoice|null)=>void; disabled?:boolean
}) {
    const { t } = useTranslation();
    const [index,setIndex] = useState(0);
    const account = accounts[index];
    const [available,setAvailable] = useState('');
    useEffect(() => {
        let current = true;
        setAvailable('');
        if (account) invoke<boolean>('legacy_cleanup_available',{address:account.address})
            .then(ok=>{if(current && ok)setAvailable(account.address);}).catch(()=>{});
        return ()=>{current=false;};
    },[account]);
    return <fieldset disabled={disabled} className="my-2 space-y-2 text-sm">
        {accounts.length>1 && <select aria-label={t('vault.cleanup_account')} value={index} onChange={e=>{onChange(null);setIndex(Number(e.target.value));}}>
            {accounts.map((a,i)=><option key={a.owner+a.address} value={i}>{a.username} · {a.address}</option>)}
        </select>}
        <label className="flex items-center gap-2"><input type="checkbox" className="m-0 shrink-0" disabled={!account || available!==account.address}
            checked={!!choice} onChange={e=>onChange(e.target.checked ? {account,password:''} : null)}/><span>{t('vault.cleanup_choice')}</span></label>
        {account && <p className="break-all text-xs">{account.username} · {account.address}</p>}
        {(!account || available !== account.address) &&
            <p className="text-xs opacity-75">{t(account ? 'vault.cleanup_unavailable' : 'vault.cleanup_no_identity')}</p>}
        {choice && <input type="password" autoComplete="current-password" aria-label={t('vault.cleanup_password')} placeholder={t('vault.cleanup_password')}
            value={choice.password} onChange={e=>onChange({...choice,password:e.target.value})} className="w-full rounded border p-2"/>}
    </fieldset>;
}

export function DeferredLegacyCleanup({path}:{path:string}) {
    const { t } = useTranslation();
    const [accounts,setAccounts]=useState<LegacyAccount[]>([]);
    const [choice,setChoice]=useState<CleanupChoice|null>(null);
    const [busy,setBusy]=useState(false);
    const [message,setMessage]=useState('');
    useEffect(()=>{
        let current=true;
        invoke<LegacyAccount[]>('legacy_cleanup_accounts',{path}).then(a=>{if(current)setAccounts(a)}).catch(()=>{});
        return ()=>{current=false};
    },[path]);
    if(!accounts.length)return null;
    return <section className="pt-4 border-t"><h3>{t('vault.cleanup_title')}</h3>
        <LegacyCleanupChoice accounts={accounts} choice={choice} onChange={value=>{setChoice(value);setMessage('');}} disabled={busy}/>
        <button type="button" className="mt-2 inline-flex rounded-lg bg-[#002FA7] px-4 py-2 text-sm font-medium text-white disabled:cursor-not-allowed disabled:opacity-50" disabled={busy || !choice?.password} onClick={async()=>{
            if(!choice)return;
            setBusy(true);setMessage('');
            try {const result=await clearLegacyNotes(path,choice);setMessage(t('vault.cleanup_result',{...result}));setChoice(null);}
            catch(e){setMessage(String(e));} finally{setBusy(false);}
        }}>{t('vault.cleanup_confirm')}</button>
        {message && <p role="status">{message}</p>}
    </section>;
}
