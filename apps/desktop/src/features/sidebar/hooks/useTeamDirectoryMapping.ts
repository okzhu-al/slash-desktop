import { useMemo } from 'react';
import { organizationDestination } from '@/core/vault/serverRequests';
import type { TeamTreeNode } from '@/services/SyncService';
import { normalizePath } from '@/shared/utils/pathUtils';

export function useTeamDirectoryMapping({rootDir, hasTeamVault, teamTree}: {
    rootDir?: string;
    hasTeamVault: boolean;
    teamTree: TeamTreeNode[];
}) {
    const destination = rootDir && hasTeamVault ? organizationDestination(rootDir) : null;
    return useMemo(() => {
        const teamDirectories = new Map<string, { vaultId: string; remotePath: string }>();
        const teamRoots = new Set<string>();
        if (rootDir && destination) {
            const root = normalizePath(rootDir).replace(/\/$/, '');
            teamDirectories.set(root, {vaultId: destination.vaultId, remotePath: ''});
            for (const node of teamTree) if (node.is_dir) teamRoots.add(root + '/' + node.path);
        }
        return {teamDirectories, teamRoots};
    }, [destination, rootDir, teamTree]);
}
