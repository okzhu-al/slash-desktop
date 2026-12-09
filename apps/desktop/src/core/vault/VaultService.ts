import { normalizePath } from '@/shared/utils/pathUtils';
import { invoke } from '@tauri-apps/api/core';
import { message, open } from '@tauri-apps/plugin-dialog';
import { exists, mkdir, writeTextFile } from '@tauri-apps/plugin-fs';
import i18n from '@/core/i18n/config';
import aboutSlashGuide from '../../../../../docs/user/desktop/README.md?raw';
import aiGuide from '../../../../../docs/user/desktop/ai-guide.md?raw';
import inputGuide from '../../../../../docs/user/desktop/input-guide.md?raw';
import teamGuide from '../../../../../docs/user/desktop/team-guide.md?raw';
import aboutSlashGuideEn from '../../../../../docs/user/desktop/en/README.md?raw';
import aiGuideEn from '../../../../../docs/user/desktop/en/ai-guide.md?raw';
import inputGuideEn from '../../../../../docs/user/desktop/en/input-guide.md?raw';
import teamGuideEn from '../../../../../docs/user/desktop/en/team-guide.md?raw';

const STORAGE_KEY_VAULTS = 'slash-vaults-history';
const CONFIG_DIR_NAME = '.slash';

const DESKTOP_USER_GUIDE_PATHS = {
    aboutSlash: '00_Inbox/About Slash.md',
    inputGuide: '03_Resources/Slash Input Guide.md',
    aiGuide: '03_Resources/Slash AI Guide.md',
    teamGuide: '03_Resources/Slash Team Guide.md',
} as const;

const DESKTOP_USER_GUIDES_BY_LANGUAGE = {
    zh: [
        {
            seedKey: 'about-slash',
            path: DESKTOP_USER_GUIDE_PATHS.aboutSlash,
            content: aboutSlashGuide,
        },
        {
            seedKey: 'input-guide',
            path: DESKTOP_USER_GUIDE_PATHS.inputGuide,
            content: inputGuide,
        },
        {
            seedKey: 'ai-guide',
            path: DESKTOP_USER_GUIDE_PATHS.aiGuide,
            content: aiGuide,
        },
        {
            seedKey: 'team-guide',
            path: DESKTOP_USER_GUIDE_PATHS.teamGuide,
            content: teamGuide,
        },
    ],
    en: [
        {
            seedKey: 'about-slash',
            path: DESKTOP_USER_GUIDE_PATHS.aboutSlash,
            content: aboutSlashGuideEn,
        },
        {
            seedKey: 'input-guide',
            path: DESKTOP_USER_GUIDE_PATHS.inputGuide,
            content: inputGuideEn,
        },
        {
            seedKey: 'ai-guide',
            path: DESKTOP_USER_GUIDE_PATHS.aiGuide,
            content: aiGuideEn,
        },
        {
            seedKey: 'team-guide',
            path: DESKTOP_USER_GUIDE_PATHS.teamGuide,
            content: teamGuideEn,
        },
    ],
} as const;

type SeedLanguage = keyof typeof DESKTOP_USER_GUIDES_BY_LANGUAGE;

function getDesktopGuideSeedLanguage(): SeedLanguage {
    const language = i18n.resolvedLanguage || i18n.language || localStorage.getItem('i18nextLng') || navigator.language || 'en';
    return language.toLowerCase().startsWith('zh') ? 'zh' : 'en';
}

// 0.1 used a lossy slug. A stored endpoint is a read-only migration hint;
// never import tokens, PINs or queue ownership through this lookup.
function legacyServerHint(path: string): string | null {
    const slug = (root: string) => normalizePath(root).replace(/\/$/, '').split('/').slice(-2)
        .join('_').replace(/[^a-zA-Z0-9_]/g, '');
    const key = slug(path);
    const address = localStorage.getItem(`slash_sync_${key}_server_url`);
    if (!address) return null;
    const history: VaultInfo[] = JSON.parse(localStorage.getItem(STORAGE_KEY_VAULTS) || '[]');
    if (!Array.isArray(history) || history.some(vault => typeof vault?.path !== 'string' ||
        (vault.path !== path && slug(vault.path) === key))) {
        return i18n.t('vault.ambiguous_legacy_address');
    }
    return i18n.t('vault.legacy_address') + ' ' + address;
}

export async function allowNormalVaultOpen(path: string): Promise<boolean> {
    try {
        if (!await invoke<boolean>('vault_migration_pending', { path })) return true;
        const offline = await invoke<import('./OfflineSplitDialog').SplitPreview | null>('offline_split_preview', {path});
        if (offline) {
            const { reviewOfflineSplit } = await import('./OfflineSplitDialog');
            await reviewOfflineSplit(offline.source, offline, async () => {
                localStorage.setItem('slash-offline-split-pending', offline.source);
                const args = {path: offline.source, fingerprint: offline.fingerprint};
                const paths = await invoke<string[]>('offline_split_apply', args);
                vaultService.registerSplitSiblings(paths, {});
                await invoke('offline_split_registered', args);
                localStorage.setItem('slash-last-vault', offline.source);
                localStorage.removeItem('slash-offline-split-pending');
            });
            return false;
        }
        const preview = await invoke<{
            identityCheck: boolean; legacyReview: boolean; teams: {name: string; files: string[]; shared: string[]}[] | null; bindings: string[]; draftPath: string | null; draftBody: string | null;
        }>('inspect_paused_vault', { path });
        const lines = [i18n.t(preview.identityCheck ? 'vault.identity_check' : preview.legacyReview ? 'vault.legacy_review' : 'vault.migration_pending'), path];
        if (!preview.identityCheck && !preview.legacyReview) {
            lines.push(i18n.t('vault.split_sync'));
            if (preview.teams === null) lines.push(i18n.t('vault.split_unverified'));
            else if (!preview.teams.length) lines.push(i18n.t('vault.split_empty'));
            else for (const team of preview.teams) {
                lines.push(i18n.t('vault.split_target', { name: team.name }),
                    team.files.length ? team.files.join('\n') : i18n.t('vault.split_empty'));
                if (team.shared.length) lines.push(i18n.t('vault.split_shared'), team.shared.join('\n'));
            }
            if (!preview.bindings.length) {
                const hint = legacyServerHint(path);
                if (hint) lines.push(hint);
            } else lines.push(...preview.bindings);
        }
        if (preview.draftPath) {
            lines.push(i18n.t('vault.recoverable_edit'), preview.draftPath, preview.draftBody?.slice(0, 500) ?? '',
                path + '/.slash/migration-intent.json');
        }
        await message(lines.join('\n\n'), { kind: 'info' });
    } catch (error) {
        await message(i18n.t('vault.inspect_failed') + String(error), { kind: 'error' });
    }
    return false;
}

export interface VaultInfo {
    path: string;
    name: string;
    lastUsed: number;
}

export interface VaultService {
    getVaults(): VaultInfo[];
    getLastOpenedVault(): string | null;
    selectVaultDirectory(): Promise<string | null>;
    openVault(): Promise<string | null>;
    createVault(): Promise<string | null>;
    initializeVault(path: string): Promise<void>;
    addVault(path: string): void;
    removeVault(path: string): void;
    cleanupDeletedVaults(): Promise<VaultInfo[]>;
}

class TauriVaultService implements VaultService {

    getVaults(): VaultInfo[] {
        const stored = localStorage.getItem(STORAGE_KEY_VAULTS);
        if (!stored) return [];
        try {
            const vaults: VaultInfo[] = JSON.parse(stored);

            // Case-sensitive APFS and NTFS directories can contain distinct names.
            // Keep the most recently used one
            const seen = new Map<string, VaultInfo>();
            for (const vault of vaults) {
                const key = vault.path;
                const existing = seen.get(key);
                if (!existing || vault.lastUsed > existing.lastUsed) {
                    seen.set(key, vault);
                }
            }

            const deduped = Array.from(seen.values());

            // If we removed duplicates, save the cleaned list
            if (deduped.length < vaults.length) {
                this.saveVaults(deduped);
            }

            return deduped;
        } catch (e) {
            console.error("Failed to parse vaults history", e);
            return [];
        }
    }

    registerSplitSiblings(paths: string[], names: Record<string, string>) {
        const vaults = this.getVaults();
        for (const path of paths) {
            const folder = path.split(/[/\\]/).pop() || path;
            const name = Object.prototype.hasOwnProperty.call(names, folder) ? names[folder] : folder;
            const current = vaults.find(v => v.path === path);
            if (current) current.name = name;
            else vaults.push({path, name, lastUsed: 0});
        }
        this.saveVaults(vaults);
    }

    displayName(path: string) {
        return this.getVaults().find(v => v.path === path)?.name || path.split(/[/\\]/).pop() || path;
    }

    private saveVaults(vaults: VaultInfo[]) {
        localStorage.setItem(STORAGE_KEY_VAULTS, JSON.stringify(vaults));
    }

    getLastOpenedVault(): string | null {
        const vaults = this.getVaults();
        if (vaults.length === 0) return null;
        // Sort by lastUsed desc
        return vaults.sort((a, b) => b.lastUsed - a.lastUsed)[0].path;
    }

    addVault(path: string) {
        let vaults = this.getVaults();
        // Remove the existing entry before updating its timestamp.
        vaults = vaults.filter(v => v.path !== path);

        // Add to top
        // We need to get basename. For now, simple string split.
        const name = this.displayName(path);

        vaults.push({
            path,
            name,
            lastUsed: Date.now()
        });

        this.saveVaults(vaults);
    }

    removeVault(path: string) {
        let vaults = this.getVaults();
        vaults = vaults.filter(v => v.path !== path);
        this.saveVaults(vaults);
    }

    async cleanupDeletedVaults(): Promise<VaultInfo[]> {
        const vaults = this.getVaults();
        const validVaults: VaultInfo[] = [];

        for (const vault of vaults) {
            try {
                const vaultExists = await invoke<boolean>('safe_dir_exists', { path: vault.path });
                if (vaultExists) {
                    validVaults.push(vault);
                } else {
                    console.log(`🗑️ [VaultService] Removing deleted vault: ${vault.name}`);
                }
            } catch (e) {
                // If we can't check, assume it exists to be safe
                validVaults.push(vault);
            }
        }

        // Only save if something changed
        if (validVaults.length !== vaults.length) {
            this.saveVaults(validVaults);
        }

        return validVaults;
    }

    async selectVaultDirectory(): Promise<string | null> {
        const selected = await open({
            directory: true,
            multiple: false,
            title: 'Open Slash Vault',
        });
        return typeof selected === 'string' ? selected : null;
    }

    async openVault(): Promise<string | null> {
        try {
            const selected = await this.selectVaultDirectory();
            if (selected) {
                if (!await allowNormalVaultOpen(selected)) return null;
                await this.initializeVault(selected);
                await this.seedDesktopUserGuides(selected);
                this.addVault(selected);
                return selected;
            }
            return null;
        } catch (error) {
            console.error('Failed to open vault dialog:', error);
            return null;
        }
    }

    async createVault(): Promise<string | null> {
        try {
            const selected = await open({
                directory: true,
                multiple: false,
                title: 'Select Folder for New Vault'
            });

            if (selected && typeof selected === 'string') {
                if (!await allowNormalVaultOpen(selected)) return null;
                await this.initializeVault(selected);
                this.addVault(selected);
                await this.seedDesktopUserGuides(selected);
                return selected;
            }
            return null;
        } catch (error) {
            console.error('Failed to create vault dialog:', error);
            return null;
        }
    }

    async initializeVault(path: string): Promise<void> {
        // Ensure .slash directory exists
        const { join } = await import('@tauri-apps/api/path');
        const configPath = await join(path, CONFIG_DIR_NAME);

        const configExists = await invoke<boolean>('safe_dir_exists', { path: configPath });
        if (!configExists) {
            try {
                await invoke<void>('safe_create_dir', { path: configPath });
            } catch (error) {
                console.error('Failed to create config directory:', error);
                throw new Error('Could not initialize vault configuration.');
            }
        }
    }

    private withSeedFrontmatter(seedKey: string, seedLanguage: SeedLanguage, content: string): string {
        const normalized = content.replace(/\r\n/g, '\n').trimStart();
        return [
            '---',
            'slash_seed: user-guide',
            `slash_seed_key: ${seedKey}`,
            `slash_seed_lang: ${seedLanguage}`,
            '---',
            '',
            normalized,
        ].join('\n');
    }

    private async seedDesktopUserGuides(vaultPath: string): Promise<void> {
        const { join, dirname } = await import('@tauri-apps/api/path');

        await invoke<string[]>('ensure_para_structure', { vaultPath });
        const seedLanguage = getDesktopGuideSeedLanguage();
        const guides = DESKTOP_USER_GUIDES_BY_LANGUAGE[seedLanguage];

        for (const guide of guides) {
            const targetPath = await join(vaultPath, guide.path);

            if (await exists(targetPath)) {
                continue;
            }

            const parentPath = await dirname(targetPath);
            await mkdir(parentPath, { recursive: true });
            await writeTextFile(targetPath, this.withSeedFrontmatter(guide.seedKey, seedLanguage, guide.content));
        }
    }
}

export const vaultService = new TauriVaultService();
