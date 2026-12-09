import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { createOrganizationDirectory } from './organizationFiles';

export function NewOrganizationDirectory({root,parent,onClose,onCreated}: {
    root: string; parent: string; onClose: () => void; onCreated: () => void;
}) {
    const {t} = useTranslation();
    const [name,setName] = useState('');
    const [error,setError] = useState('');
    const [busy,setBusy] = useState(false);
    const requestId = useRef(crypto.randomUUID());
    return <div className="fixed inset-0 z-50 grid place-items-center bg-black/20">
        <form role="dialog" aria-label={t('sidebar.new_folder')} className="rounded-md bg-white dark:bg-zinc-900 p-4 space-y-3 shadow-lg" onSubmit={async event=>{
            event.preventDefault();
            if (busy || !name.trim()) return;
            setBusy(true);
            try { await createOrganizationDirectory(root,parent,name.trim(),requestId.current); onCreated(); }
            catch(e) {setError(String(e));}
            finally {setBusy(false);}
        }}>
            <label className="block">{t('sidebar.new_folder')}
                <input autoFocus className="block border rounded px-2 py-1 mt-2" disabled={busy} value={name} onChange={event=>{
                    setName(event.target.value); requestId.current=crypto.randomUUID(); setError('');
                }}/>
            </label>
            {error && <p role="alert">{error}</p>}
            <button type="button" disabled={busy} onClick={onClose}>{t('common.cancel')}</button>
            <button className="ml-3" disabled={busy || !name.trim()}>{t('common.confirm')}</button>
        </form>
    </div>;
}
