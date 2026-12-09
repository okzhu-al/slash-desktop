import { useState } from 'react';
import { LegacyCleanupChoice, clearLegacyNotes, type CleanupChoice, type LegacyAccount } from './LegacyCleanup';
import { createRoot } from 'react-dom/client';
import { useTranslation } from 'react-i18next';

export interface SplitPreview {
    personal: string;
    source: string;
    groups: Record<string, string[]>;
    cleanupAccounts?: LegacyAccount[];
    recycledFiles?: number;
    archived: string[];
    fingerprint: string;
    resume: boolean;
}

export function reviewOfflineSplit(path: string, preview: SplitPreview, apply: () => Promise<void>) {
    const host = document.createElement('div');
    document.body.appendChild(host);
    const root = createRoot(host);
    return new Promise<void>(resolve => {
        const close = () => { root.unmount(); host.remove(); resolve(); };
        function Review() {
            const { t } = useTranslation();
            const [busy, setBusy] = useState(false);
            const [error, setError] = useState('');
            const [choice,setChoice] = useState<CleanupChoice|null>(null);
            const [result,setResult] = useState('');
            const submit = async () => {
                setBusy(true);
                try {
                    await apply();
                    if (!choice) { close(); window.location.reload(); return; }
                    try {
                        const outcome = await clearLegacyNotes(path,choice);
                        setResult(t('vault.cleanup_result',{...outcome}));
                    } catch(e) {setResult(t('vault.cleanup_retry',{error:String(e)}));}
                    setChoice(null); setBusy(false);
                }
                catch (e) { setError(String(e)); setBusy(false); }
            };
            const group = (title: string, files: string[]) => <section key={title} className="min-w-0">
                <h3 className="font-medium break-all">{title}</h3>
                <ul className="mt-2 max-h-60 overflow-auto text-sm">{files.map(file => <li className="break-all" key={file}>{file}</li>)}</ul>
            </section>;
            if (result) return <div className="fixed inset-0 z-[1000] grid place-items-center bg-black/35">
                <section role="dialog" className="rounded-xl bg-white p-6 dark:bg-zinc-900"><p>{result}</p>
                    <button onClick={()=>{close();window.location.reload();}}>{t('vault.cleanup_continue')}</button></section></div>;
            return <div className="fixed inset-0 z-[1000] grid place-items-center bg-black/35 p-5">
                <section role="dialog" aria-modal="true" aria-labelledby="split-heading" className="max-h-full w-full max-w-3xl overflow-auto rounded-xl bg-white p-6 text-zinc-900 shadow-xl dark:bg-zinc-900 dark:text-zinc-100">
                    <h2 id="split-heading" className="text-lg font-semibold">{t('vault.migration_pending')}</h2>
                    <p className="mt-2 text-sm">{t('vault.offline_summary')}</p>
                    <p className="mt-1 break-all text-xs opacity-70">{path}</p>
                    <div className="my-5 grid grid-cols-2 gap-5">
                        <div><p className="mb-2 text-xs opacity-70">{t('vault.personal_column')}</p><LegacyCleanupChoice accounts={preview.cleanupAccounts ?? []} choice={choice} onChange={setChoice} disabled={busy}/>{group(preview.personal,preview.groups[preview.personal])}{!!preview.recycledFiles && <p className="mt-2 text-sm">{t('vault.local_trash', {count: preview.recycledFiles})}</p>}</div>
                        <div><p className="mb-2 text-xs opacity-70">{t('vault.team_column')}</p>{Object.entries(preview.groups).filter(([n])=>n!==preview.personal).map(([n,f])=>group(n,f))}</div>
                    </div>
                    {preview.archived.length>0 && <details><summary>{t('vault.archive_only')} ({preview.archived.length})</summary>{preview.archived.map(p=><p key={p}>{p}</p>)}</details>}
                    {error && <p role="alert" className="my-3 text-red-600">{error}</p>}
                    <div className="mt-5 flex justify-end gap-3">
                        <button disabled={busy} onClick={close}>{t('vault.later')}</button>
                        <button disabled={busy || (!!choice && !choice.password)} onClick={submit} className="rounded bg-[#002FA7] px-4 py-2 text-white disabled:opacity-60">{t(busy?'vault.splitting':preview.resume?'vault.resume_split':'vault.accept_split')}</button>
                    </div>
                </section>
            </div>;
        }
        root.render(<Review />);
    });
}
