import { exists } from '@tauri-apps/plugin-fs';
import { getRelativePath, isChildPath, normalizePath } from '@/shared/utils/pathUtils';
import { organizationDestination } from '@/core/vault/serverRequests';
import { syncService } from '@/services/SyncService';
import { teamService } from '@/services/TeamService';

function session(root: string) {
    const destination = organizationDestination(root);
    const config = syncService.getConfig();
    if (!destination || !config) throw Error('Slash Server is not connected');
    return {destination, config};
}

export async function createOrganizationDirectory(root: string, parent: string, name: string, id: string) {
    const {destination, config} = session(root);
    if (!name.trim() || /[\\/:]/.test(name) || ['.', '..', '.slash'].includes(name.toLowerCase())) throw Error('Invalid directory name');
    const atRoot = normalizePath(parent) === normalizePath(root);
    if (!atRoot && !isChildPath(parent, root)) throw Error('Parent is outside the current vault');
    const path = [atRoot ? '' : getRelativePath(parent, root), name].filter(Boolean).join('/');
    if (await exists(parent + '/' + name)) {
        const existing = await organizationDirectory(root, path);
        if (existing.id !== id) throw Error('Directory already exists');
        return;
    }
    await teamService.createDirectory(config.serverUrl, config.accessToken, destination.vaultId, path, id);
    if (organizationDestination(root) !== destination) throw Error('Vault changed');
    // The normal sync handler materializes the acknowledged directory by UUID.
    await syncService.syncTeamVault(root);
    if (!await exists(parent + '/' + name)) throw Error('Directory has not been received yet');
}

export async function organizationDirectory(root: string, path: string) {
    const {destination, config} = session(root);
    const scope = await teamService.getMyScope(config.serverUrl, config.accessToken, destination.vaultId);
    if (organizationDestination(root) !== destination || scope.vault_id !== destination.vaultId) throw Error('Vault changed');
    const directory = scope.registered_dirs?.find(dir => dir.directory_path === path);
    if (!directory) throw Error('Directory is outside the current scope');
    return {config, id:directory.directory_id};
}

export async function renameOrganizationItem(root: string, path: string, newPath: string, folder: boolean) {
    const {destination, config} = session(root);
    const oldRel = getRelativePath(path, root);
    const nextRel = getRelativePath(newPath, root);
    if (await exists(newPath)) throw Error('Destination already exists');
    if (folder) {
        const {id} = await organizationDirectory(root, oldRel);
        await teamService.renameDirectory(config.serverUrl,config.accessToken,destination.vaultId,oldRel,nextRel,id);
    } else {
        // File identity and editor permission are validated by the same move route.
        const {metadataService} = await import('@/core/metadata/MetadataService');
        const {readTextFile} = await import('@tauri-apps/plugin-fs');
        // Establish identity for a note still waiting for its first upload.
        await syncService.syncTeamVault(root);
        if (organizationDestination(root) !== destination) throw Error('Vault changed');
        const {metadata} = metadataService.parse(path, await readTextFile(path));
        if (!metadata.slash_id) throw Error('File identity has not been registered');
        const parts = nextRel.split('/');
        const name = parts.pop()!;
        await teamService.moveFile(config.serverUrl,config.accessToken,destination.vaultId,oldRel,parts.join('/'),String(metadata.slash_id),null,name);
    }
    if (organizationDestination(root) !== destination) throw Error('Vault changed');
}
