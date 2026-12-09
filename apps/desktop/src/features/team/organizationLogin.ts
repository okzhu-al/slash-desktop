import { invoke } from '@tauri-apps/api/core';
import { organizationDestination, type OrganizationDestination } from '@/core/vault/serverRequests';
import { syncService } from '@/services/SyncService';
import { teamService } from '@/services/TeamService';
import { useSessionStore } from '@/stores/useSessionStore';

export async function completeOrganizationLogin(
    path: string,
    org: OrganizationDestination,
    accessToken: string,
    refreshToken: string,
    displayName = org.username,
) {
    if (organizationDestination(path) !== org) return;
    const { serverUrl, userId, vaultId } = org;
    await invoke('secure_store_tokens', { serverUrl, userId, accessToken, refreshToken });
    if (organizationDestination(path) !== org) return;
    const session = useSessionStore.getState();
    session.setTeamInfo({
        teamVaultId: vaultId,
        teamVaultName: org.teamName,
        teamBoundVaultPath: path,
        teamUsername: org.username,
    });
    session.setUserInfo({ userId, userType: 'team', displayName });
    syncService.saveConfig({ serverUrl, userId, vaultId, accessToken });
    const members = await teamService.listMembers(serverUrl, accessToken, vaultId).catch(() => null);
    const me = members?.members.find((member) => member.user_id === userId);
    if (me && organizationDestination(path) === org) {
        session.setTeamInfo({ teamVaultId: vaultId, teamRole: me.global_role.toLowerCase() });
    }
}
