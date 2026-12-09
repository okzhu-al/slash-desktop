import { organizationDestination } from '@/core/vault/serverRequests';
import { useMemo, useState, useEffect } from 'react';
import { DocStatus } from '@/features/editor/components/DocStatusBar';
import { useSessionStore } from '@/stores/useSessionStore';
import { useFileSystemStore } from '@/core/fs/store';
import { useCollabLock, CollabLockState } from '@/features/editor/hooks/useCollabLock';
import { autoSyncManager } from '@/services/AutoSyncManager';

interface CollaborationState {
    isTeam: boolean;
    localUser: string;
    teamRole: string;
    noteDocStatus: DocStatus;
    noteEditorName: string;
    isNoteEditor: boolean;
    isVaultOwner: boolean;
    effectiveReadOnly: boolean;
    readOnlyReason: string | null;
    collabLockState: CollabLockState;
    collabLockedByName: string | null;
    /** 是否处于协作离线状态（用于封锁评论/批注/回复） */
    isCollabOffline: boolean;
    /** 团队同步是否离线（用于禁止切换 solo/collab 模式） */
    isTeamOffline: boolean;
    reportActivity: (mode?: 'request' | 'renew') => void;
}

function normalizeIdentity(value: unknown): string {
    return typeof value === 'string' ? value.trim().toLowerCase() : '';
}

/**
 * Encapsulates the logic for computing collaboration limits, 
 * read-only states, and solo/team document status.
 */
export function useEditorCollaboration(
    initialMetadata: any, 
    activeReadOnlyProp: boolean = false,
    noteId?: string | null,
    isTeamNote: boolean = false,
    liveDocStatus: string = 'solo',
    fileId: string | null = null
): CollaborationState {
    // 🛡️ 使用 zustand hook 响应式订阅，确保 session 变化时触发重渲染
    const isTeam = !!useSessionStore(s => s.teamVaultId);
    const localUser = useSessionStore(s => s.displayName) ?? '';
    const localUsername = useSessionStore(s => s.teamUsername) ?? '';
    const localUserId = useSessionStore(s => s.userId) ?? '';
    const teamRole = useSessionStore(s => s.teamRole) ?? '';
    const root = useFileSystemStore(s => s.root?.path);
    const destination = root ? organizationDestination(root) : null;
    
    const noteDocStatus = liveDocStatus as DocStatus;
    
    // YAML frontmatter 的 editor 字段（创建笔记时写入创建者的 display name）
    const noteEditorName = (initialMetadata as any)?.editor ?? '';

    const bindingIdentity = {username: destination?.username, userId: destination?.userId};
    const [isTeamOffline, setIsTeamOffline] = useState(() => autoSyncManager.getStatus() === 'offline' || !navigator.onLine);

    const localIdentityNames = useMemo(() => new Set([
        normalizeIdentity(localUser),
        normalizeIdentity(localUsername),
        normalizeIdentity(bindingIdentity.username),
    ].filter(Boolean)), [bindingIdentity.username, localUser, localUsername]);

    const noteEditorNames = useMemo(() => new Set([
        normalizeIdentity((initialMetadata as any)?.editor),
        normalizeIdentity((initialMetadata as any)?.editor_name),
        normalizeIdentity((initialMetadata as any)?.editor_username),
    ].filter(Boolean)), [initialMetadata]);

    const localIdentityIds = useMemo(() => new Set([
        normalizeIdentity(localUserId),
        normalizeIdentity(bindingIdentity.userId),
    ].filter(Boolean)), [bindingIdentity.userId, localUserId]);

    const noteEditorIds = useMemo(() => new Set([
        normalizeIdentity((initialMetadata as any)?.editor_id),
        normalizeIdentity((initialMetadata as any)?.editorId),
    ].filter(Boolean)), [initialMetadata]);

    const isNoteEditor = isTeamNote && (
        [...localIdentityNames].some(name => noteEditorNames.has(name))
        || [...localIdentityIds].some(id => noteEditorIds.has(id))
    );
    const isVaultOwner = isTeam && teamRole?.toLowerCase() === 'admin';
    
    const resolvedVaultId = destination?.vaultId ?? null;

    useEffect(() => {
        const unsubscribe = autoSyncManager.onStatusChange((event) => {
            setIsTeamOffline(event.status === 'offline' || !navigator.onLine);
        });
        const handleOffline = () => setIsTeamOffline(true);
        const handleOnline = () => setIsTeamOffline(autoSyncManager.getStatus() === 'offline');
        window.addEventListener('offline', handleOffline);
        window.addEventListener('online', handleOnline);
        return () => {
            unsubscribe();
            window.removeEventListener('offline', handleOffline);
            window.removeEventListener('online', handleOnline);
        };
    }, []);

    useEffect(() => {
        if (!resolvedVaultId) return;

        let isMounted = true;
        (async () => {
            try {
                const { syncService } = await import('@/services/SyncService');
                const config = syncService.getConfig();
                if (!config || !config.serverUrl || !config.accessToken) return;

                const { teamService } = await import('@/services/TeamService');
                const result = await teamService.listMembers(config.serverUrl, config.accessToken, resolvedVaultId);
                if (isMounted) {
                    (window as any).__slashTeamMembers = result.members.map(m => ({
                        username: m.username,
                        display_name: m.display_name,
                    }));
                    console.log('[useEditorCollaboration] Automatically synced global team members for @mention:', (window as any).__slashTeamMembers.length);
                }
            } catch (e) {
                console.warn('[useEditorCollaboration] Failed to sync team members for @mention:', e);
            }
        })();

        return () => {
            isMounted = false;
            delete (window as any).__slashTeamMembers;
        };
    }, [resolvedVaultId]);

    // RULE 1: Enforce lock if the file is mapped to the Team space AND doc_status is solo AND not the editor
    const isCollabSoloStatusBlocked = isTeamNote && noteDocStatus === 'solo' && !isNoteEditor;

    // RULE 2: Dynamic Pessimistic Lock for Collab mode
    const { lockState, lockedByName, reportActivity } = useCollabLock(resolvedVaultId, fileId, noteDocStatus, isTeamNote);

    // Asynchronously verify if the original editor is no longer part of the team
    const [isOrphaned, setIsOrphaned] = useState(false);

    useEffect(() => {
        setIsOrphaned(false);
        if (!isCollabSoloStatusBlocked || !isTeam || !noteEditorName || !noteId) return;

        let isMounted = true;
        (async () => {
            try {
                const { teamService } = await import('@/services/TeamService');
                const { syncService } = await import('@/services/SyncService');
                const { getRelativePath } = await import('@/shared/utils/pathUtils');

                const config = syncService.getConfig();
                const checkVaultId = useSessionStore.getState().teamVaultId;
                const rootPath = useFileSystemStore.getState().root?.path;

                if (!config || !checkVaultId || !rootPath) return;

                const listRes = await teamService.listMembers(config.serverUrl, config.accessToken, checkVaultId);
                const editorStillInTeam = listRes.members.some(m => m.display_name === noteEditorName || m.username === noteEditorName);
                
                if (editorStillInTeam) return;

                // Editor has left. Check if the current user is Admin
                if (teamRole?.toLowerCase() === 'admin') {
                    if (isMounted) setIsOrphaned(true);
                    return;
                }

                const scope = await teamService.getMyScope(config.serverUrl, config.accessToken, checkVaultId);
                const relative = getRelativePath(noteId, rootPath);
                const boundary = scope.scope_dirs.filter(dir => relative.startsWith(dir.directory_path + '/'))
                    .sort((a, b) => b.directory_path.length - a.directory_path.length)[0];
                if (isMounted && boundary?.role === 'owner') setIsOrphaned(true);
            } catch (e) {
                console.error('[Inheritance Check] Failed to verify orphan status:', e);
            }
        })();

        return () => { isMounted = false; };
    }, [isCollabSoloStatusBlocked, isTeam, noteEditorName, noteId, teamRole]);

    // 离线状态：collab 模式下 lockState === 'offline'
    const isCollabOffline = isTeamNote && noteDocStatus === 'collab' && lockState === 'offline';

    // effectiveReadOnly：
    // - activeReadOnlyProp（外部传入的强制只读）
    // - Solo 模式下被封锁（非编辑者且非孤儿继承）
    // - Collab 模式下未拿到悲观锁前都只读；用户点击编辑区后才尝试抢锁
    const collabBlocked = isTeamNote && noteDocStatus === 'collab' && lockState !== 'acquired';
    const effectiveReadOnly = activeReadOnlyProp || (isCollabSoloStatusBlocked && !isOrphaned) || collabBlocked;

    const readOnlyReason = (() => {
        if (!effectiveReadOnly) return null;
        if (activeReadOnlyProp) return 'forced';
        if (isCollabSoloStatusBlocked && !isOrphaned) {
            return noteEditorName ? 'solo_not_editor' : 'solo_missing_editor';
        }
        if (isTeamNote && noteDocStatus === 'collab') {
            if (lockState === 'offline') return 'collab_offline';
            if (lockState === 'unavailable') return 'collab_unavailable';
            if (lockState === 'locked_by_other') return 'collab_locked_by_other';
            if (lockState === 'loading') return 'collab_lock_loading';
            return 'collab_lock_required';
        }
        return 'team_readonly';
    })();

    return useMemo(() => ({
        isTeam,
        localUser,
        teamRole,
        noteDocStatus,
        noteEditorName,
        isNoteEditor,
        isVaultOwner,
        effectiveReadOnly,
        readOnlyReason,
        collabLockState: lockState,
        collabLockedByName: lockedByName,
        isCollabOffline,
        isTeamOffline,
        reportActivity,
    }), [isTeam, localUser, teamRole, noteDocStatus, noteEditorName, isNoteEditor, isVaultOwner, effectiveReadOnly, readOnlyReason, lockState, lockedByName, isCollabOffline, isTeamOffline, reportActivity]);
}
