import { useFileSystemStore } from '@/core/fs/store';
import { organizationDestination } from '@/core/vault/serverRequests';

export async function isTeamNoteAsync(root: string | undefined | null, notePath: string) {
    return !!root && !!notePath && !!organizationDestination(root);
}

export function useIsTeamNote(notePath?: string | null) {
    const root = useFileSystemStore(state => state.root?.path);
    return !!root && !!notePath && !!organizationDestination(root);
}
