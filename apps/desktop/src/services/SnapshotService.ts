import { useFileSystemStore } from '@/core/fs/store';
import { organizationDestination } from '@/core/vault/serverRequests';
import { vaultFetch } from '@/core/vault/serverRequests';
/**
 * SnapshotService — 版本快照 API 封装
 * Phase 3.1: 替代 PRService，提供版本列表/查看/回退
 */

import { syncService } from './SyncService';
import { useSessionStore } from '@/stores/useSessionStore';
import { parseTeamNoteId } from '@/shared/utils/teamNoteIdentity';

// ============================================================
// Types
// ============================================================

export interface SnapshotInfo {
    id: string;
    file_path: string;
    author_name: string | null;
    change_summary: string | null;
    snapshot_type: string | null; // 'create' | 'sync' | 'push' | 'revert' | 'freeze'
    content_hash: string;
    created_at: string;
}

export interface SnapshotContent {
    content: string;
    content_hash: string;
    author_name: string | null;
    created_at: string;
}

export interface SnapshotListResult {
    snapshots: SnapshotInfo[];
    /** 当前用户是否可回退（Admin | Owner | Editor），前端用于隐藏回退按钮 */
    can_revert: boolean;
}

export interface RevertResult {
    success: boolean;
    message: string;
    new_content_hash: string;
}

export async function calculateSnapshotHash(content: string): Promise<string> {
    const data = new TextEncoder().encode(content);
    const digest = await crypto.subtle.digest('SHA-256', data);
    return Array.from(new Uint8Array(digest))
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('')
        .slice(0, 16);
}

function joinVaultPath(vaultRoot: string, relPath: string): string {
    return `${vaultRoot.replace(/\/$/, '')}/${relPath.replace(/^\/+/, '')}`;
}

async function resolveTeamNoteCandidates(teamNotePath: string): Promise<string[]> {
    const root = useFileSystemStore.getState().root?.path;
    if (!root) return [];
    const destination = organizationDestination(root);
    const parsed = parseTeamNoteId(teamNotePath);
    if (!destination || (parsed.teamVaultId && parsed.teamVaultId !== destination.vaultId)) return [];

    let path = parsed.filePath;
    if (parsed.fileId) {
        // A collision can give this UUID a different physical filename.
        const { readTextFile } = await import('@tauri-apps/plugin-fs');
        try {
            const index = JSON.parse(await readTextFile(joinVaultPath(root, '.slash/org-file-index.json')));
            const entry = index.teams?.[destination.vaultId]?.files?.[parsed.fileId];
            if (entry?.status !== 'active' || entry.file_id !== parsed.fileId) return [];
            path = entry.local_path;
        } catch {
            return [];
        }
    }
    if (organizationDestination(root) !== destination || typeof path !== 'string' ||
        path.includes('\\') || path.includes(':') || path.split('/').some(part => !part || part === '..' || part === '.')) return [];
    return [joinVaultPath(root, path)];
}

async function getLocalNoteCandidates(notePath: string | null | undefined): Promise<string[]> {
    if (!notePath) return [];
    return notePath.startsWith('__team__/')
        ? resolveTeamNoteCandidates(notePath)
        : [notePath];
}

export async function getLocalNoteContentHash(notePath: string | null | undefined): Promise<string | null> {
    try {
        const { readTextFile } = await import('@tauri-apps/plugin-fs');
        for (const candidate of await getLocalNoteCandidates(notePath)) {
            try {
                return await calculateSnapshotHash(await readTextFile(candidate));
            } catch {
                // Try the next possible local path.
            }
        }
        const parsed = parseTeamNoteId(notePath);
        if (parsed.fileId) {
            const teamVaultId = parsed.teamVaultId || useSessionStore.getState().teamVaultId;
            if (teamVaultId) {
                return await calculateSnapshotHash((await syncService.getVaultFileById(teamVaultId, parsed.fileId)).content);
            }
        }
    } catch {
        // ignored
    }
    return null;
}

async function getLocalNoteModifiedAt(notePath: string | null | undefined): Promise<number | null> {
    try {
        const { stat } = await import('@tauri-apps/plugin-fs');
        for (const candidate of await getLocalNoteCandidates(notePath)) {
            try {
                const info = await stat(candidate);
                const mtime = info.mtime instanceof Date
                    ? info.mtime.getTime()
                    : info.mtime ? new Date(info.mtime as any).getTime() : null;
                if (mtime) return mtime;
            } catch {
                // Try the next possible local path.
            }
        }
    } catch {
        // ignored
    }
    return null;
}

export async function keepSnapshotsVisibleFromLocalState(
    snapshots: SnapshotInfo[],
    notePath: string | null | undefined,
): Promise<SnapshotInfo[]> {
    const localHash = await getLocalNoteContentHash(notePath);
    if (!localHash) return [];

    const currentIndex = snapshots.findIndex((s) => s.content_hash === localHash);
    if (currentIndex === 0) return snapshots;
    if (currentIndex > 0) return snapshots.slice(currentIndex);

    const localMtime = await getLocalNoteModifiedAt(notePath);
    if (!localMtime) return [];

    return snapshots.filter((s) => new Date(s.created_at).getTime() <= localMtime + 1000);
}

// ============================================================
// Service
// ============================================================

export interface AssetRef {
    asset_id: string;
    relative_path: string;
    kind: string;
    group_id: null;
}

export function extractAssetRefs(content: string): AssetRef[] {
    const assets: AssetRef[] = [];
    const seen = new Set<string>();
    // 兼容可能带有 title 属性的老图链接
    const regex = /!\[[^\]]*\]\(((?:\.slash[/\\])?assets[/\\][^)"]+)(?: "[^"]*")?\)/g;
    let match;
    while ((match = regex.exec(content)) !== null) {
        const rawPath = match[1];
        const filename = rawPath.split(/[\/\\]/).pop();
        if (!filename) continue;
        
        const decoded = decodeURIComponent(filename);
        if (seen.has(decoded)) continue;
        seen.add(decoded);
        
        const ext = decoded.split('.').pop()?.toLowerCase() || 'bin';
        let kind = 'file';
        if (['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg'].includes(ext)) kind = 'image';
        else if (['mp4', 'webm', 'mov', 'mkv'].includes(ext)) kind = 'video';
        else if (['mp3', 'wav', 'ogg', 'm4a'].includes(ext)) kind = 'audio';

        assets.push({
            asset_id: decoded,
            relative_path: `assets/${decoded}`,
            kind,
            group_id: null
        });
    }
    return assets;
}

class SnapshotServiceImpl {
    private getHeaders(): { Authorization: string; 'Content-Type': string } | null {
        const config = syncService.getConfig();
        if (!config) return null;
        return {
            Authorization: `Bearer ${config.accessToken}`,
            'Content-Type': 'application/json',
        };
    }

    private getBaseUrl(): string | null {
        const config = syncService.getConfig();
        return config?.serverUrl || null;
    }

    /** 获取指定文件的版本快照列表（含 can_revert 权限标志） */
    async listSnapshots(
        vaultId: string,
        filePath: string,
        limit = 50,
        fileId?: string | null,
    ): Promise<SnapshotListResult> {
        const base = this.getBaseUrl();
        const headers = this.getHeaders();
        if (!base || !headers) throw new Error('Sync not configured');

        const params = new URLSearchParams({
            vault_id: vaultId,
            file_path: filePath,
            limit: String(limit),
        });
        if (fileId) params.set('file_id', fileId);

        const resp = await vaultFetch(`${base}/api/v2/snapshot/list?${params}`, { headers });
        if (!resp.ok) throw new Error(`Failed to list snapshots: ${resp.status}`);

        const data = await resp.json();
        return { snapshots: data.snapshots ?? [], can_revert: data.can_revert ?? false };
    }


    /** 获取快照内容 */
    async getSnapshotContent(snapshotId: string): Promise<SnapshotContent> {
        const base = this.getBaseUrl();
        const headers = this.getHeaders();
        if (!base || !headers) throw new Error('Sync not configured');

        const resp = await vaultFetch(`${base}/api/v2/snapshot/${snapshotId}/content`, { headers });
        if (!resp.ok) throw new Error(`Failed to get snapshot: ${resp.status}`);

        return resp.json();
    }

    /** 回退到指定快照 (附加该快照的资产闭包图谱) */
    async revertToSnapshot(snapshotId: string, assets?: AssetRef[]): Promise<RevertResult> {
        const base = this.getBaseUrl();
        const headers = this.getHeaders();
        if (!base || !headers) throw new Error('Sync not configured');

        const resp = await vaultFetch(`${base}/api/v2/snapshot/${snapshotId}/revert`, {
            method: 'POST',
            headers,
            body: JSON.stringify({ assets }),
        });
        if (!resp.ok) throw new Error(`Failed to revert: ${resp.status}`);

        return resp.json();
    }

    /** 删除指定快照（仅限个人空间） */
    async deleteSnapshot(snapshotId: string): Promise<RevertResult> {
        const base = this.getBaseUrl();
        const headers = this.getHeaders();
        if (!base || !headers) throw new Error('Sync not configured');

        const resp = await vaultFetch(`${base}/api/v2/snapshot/${snapshotId}`, {
            method: 'DELETE',
            headers,
        });
        if (!resp.ok) throw new Error(`Failed to delete: ${resp.status}`);

        return resp.json();
    }
}

export const snapshotService = new SnapshotServiceImpl();
