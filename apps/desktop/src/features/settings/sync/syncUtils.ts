/**
 * Sync 工具函数
 *
 * 提取自 SyncTab.tsx 中重复的 vault_id 持久化和 batch_update_editor 逻辑
 */
import { invoke } from '@tauri-apps/api/core';
import { organizationDestination } from '@/core/vault/serverRequests';

export async function resolveVaultId(vaultPath?: string): Promise<string> {
    const destination = organizationDestination(vaultPath);
    if (!destination) throw Error('Vault has no organization binding');
    return destination.vaultId;
}

/**
 * 批量更新 vault 内笔记的 editor 字段
 */
export async function batchUpdateEditorName(
    vaultPath: string,
    displayName: string,
    oldDisplayName: string | null | undefined,
): Promise<void> {
    try {
        await invoke('batch_update_editor', {
            vaultPath,
            newName: displayName,
            oldName: oldDisplayName || null,
            editingPath: null,
        });
    } catch (e) {
        console.warn('[SyncUtils] batch_update_editor failed:', e);
    }
}
