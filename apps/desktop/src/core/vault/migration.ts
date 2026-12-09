import { useFileSystemStore } from '@/core/fs/store';
import { drainVaultRequests, setVaultRequestsActive } from './serverRequests';
import { invoke } from '@tauri-apps/api/core';
import { autoSyncManager } from '@/services/AutoSyncManager';

interface PendingEdit {
    path: string;
    fileId: string | null;
    body: string;
    frontmatter: string;
}
type CaptureEdit = () => { draft: PendingEdit; save: () => Promise<void> } | undefined;
let captureEdit: CaptureEdit | undefined;
let pausing = false;

export function registerMigrationSave(capture: CaptureEdit) {
    captureEdit = capture;
    return () => { if (captureEdit === capture) captureEdit = undefined; };
}

export async function pauseVaultForMigration(path: string) {
    if (pausing) return;
    pausing = true;
    const root = document.getElementById('root');
    if (root) root.inert = true;
    const restart = autoSyncManager.getVaultPath() === path;
    let draining = false;
    autoSyncManager.stop();
    try {
        const edit = captureEdit?.();
        const requests = drainVaultRequests();
        await invoke('begin_vault_pause', { path, draft: edit?.draft ?? null });
        draining = true;
        await requests;
        await edit?.save();
        await invoke('pause_vault_for_migration', { path });
        window.location.reload();
    } catch (error) {
        if (draining) await invoke('cancel_vault_pause', { path }).catch(console.error);
        if (await invoke<boolean>('vault_migration_pending', { path })) {
            window.location.reload();
            return;
        }
        setVaultRequestsActive(true);
        if (restart) await autoSyncManager.start(path);
        pausing = false;
        if (root) root.inert = false;
        throw error;
    }
}

export async function flushPersonalEdit(root:string) {
    if (useFileSystemStore.getState().root?.path!==root) throw Error('Vault changed');
    await captureEdit?.()?.save();
}
