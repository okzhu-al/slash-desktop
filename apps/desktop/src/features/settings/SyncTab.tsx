import { RefreshCw, Server, Cloud, Check } from 'lucide-react';
import { PersonalCloudSettings } from '@/features/personal-cloud/PersonalCloudSettings';
import { BackButton } from './sync/components/BackButton';
import { ConnectionBanner } from './sync/components/ConnectionBanner';
import { OrganizationSetup } from './sync/OrganizationSetup';
import {
    syncCard,
    syncTitle,
    syncInputClass,
    syncPrimary,
    syncSecondary,
    syncLabelClass,
} from './sync/components/formStyles';
import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { organizationDestination, vaultFetch } from '@/core/vault/serverRequests';
import { completeOrganizationLogin } from '@/features/team/organizationLogin';
import { syncService } from '@/services/SyncService';
import { flushPersonalEdit } from '@/core/vault/migration';
import { drainVaultRequests, setVaultRequestsActive } from '@/core/vault/serverRequests';
import { autoSyncManager } from '@/services/AutoSyncManager';

interface SyncTabProps {
    vaultPath?: string;
}

export function SyncTab({ vaultPath }: SyncTabProps) {
    return <DestinationSettings key={vaultPath} vaultPath={vaultPath} />;
}

function DestinationSettings({ vaultPath }: SyncTabProps) {
    const { t } = useTranslation();
    const destination = organizationDestination(vaultPath);
    const [password, setPassword] = useState('');
    const [busy, setBusy] = useState(false);
    const [message, setMessage] = useState('');
    const [mode, setMode] = useState<string | null>(null);
    const [changing, setChanging] = useState(false);
    const [providers, setProviders] = useState(false);
    const [pending, setPending] = useState<string | null>(null);
    useEffect(() => {
        let current = true;
        if (vaultPath)
            void invoke<string>('vault_sync_mode', { path: vaultPath })
                .then((v) => {
                    if (current) setMode(v);
                })
                .catch((e) => {
                    if (current) setMessage(String(e));
                });
        return () => {
            current = false;
        };
    }, [vaultPath]);
    function reopen() {
        sessionStorage.setItem('slash-reopen-sync-settings', vaultPath!);
        window.location.reload();
    }
    async function choose(target: string) {
        if (!vaultPath || !mode || busy) return;
        setBusy(true);
        setMessage('');
        const wasRunning = autoSyncManager.getVaultPath() === vaultPath;
        try {
            await flushPersonalEdit(vaultPath);
            autoSyncManager.stop();
            await drainVaultRequests();
            await invoke('choose_vault_service', { path: vaultPath, expected: mode, target });
            reopen();
        } catch (e) {
            setMessage(String(e));
            const actual = await invoke<string>('vault_sync_mode', { path: vaultPath }).catch(() => null);
            if (actual) setMode(actual);
            if (actual === mode && mode !== 'switching') {
                setVaultRequestsActive(true);
                if (wasRunning) await autoSyncManager.start(vaultPath);
            }
        } finally {
            setBusy(false);
        }
    }
    if (!vaultPath || !mode) return <p role="status">{message || '正在读取仓库设置…'}</p>;
    function showMenu() {
        setChanging(true);
        setProviders(false);
        setPending(null);
        setMessage('');
    }
    const back = (
        <BackButton
            to="menu"
            label="返回同步方式"
            disabled={busy}
            onNavigate={showMenu}
            onClearError={() => setMessage('')}
        />
    );
    const alert = message && (
        <p role="alert" className="text-sm text-red-600">
            {message}
        </p>
    );
    if (mode === 'switching')
        return (
            <section className={syncCard}>
                <h3 className={syncTitle}>同步方式切换尚未完成</h3>
                <button className={syncPrimary} disabled={busy} onClick={() => void choose('resume')}>
                    继续切换
                </button>
                {alert}
            </section>
        );
    if (mode === 'unbound' || changing)
        return (
            <section>
                <h3 className="mb-3 flex items-center gap-2 text-base font-medium text-zinc-900 dark:text-zinc-100">
                    <RefreshCw size={16} aria-hidden className="text-[#545454] dark:text-[#C8C8C8]" />
                    为当前仓库选择同步方式
                </h3>
                <div className="space-y-2">
                    {[
                        {
                            label: 'Slash Server',
                            target: 'organizationSetup',
                            icon: Server,
                            selected: mode === 'organizationSetup' || mode === 'slashServer',
                        },
                        {
                            label: '个人云盘',
                            target: 'cloudSetup',
                            icon: Cloud,
                            selected: mode === 'cloudSetup' || mode === 'personalCloud',
                        },
                    ].map(({ label, target, icon: Icon, selected }) => (
                        <button
                            key={target}
                            type="button"
                            disabled={busy}
                            aria-pressed={selected}
                            onClick={() => {
                                if (selected) {
                                    setChanging(false);
                                    setProviders(mode === 'personalCloud');
                                    setPending(null);
                                } else if (mode === 'slashServer' || mode === 'personalCloud')
                                    setPending(target);
                                else void choose(target);
                            }}
                            className={`flex w-full items-center gap-3 rounded-lg border p-3 text-left text-sm font-medium transition-all ${selected ? 'bg-[#002FA7]/10 dark:bg-[#002FA7]/20 border-[#002FA7]/30 dark:border-blue-500/35' : 'bg-white dark:bg-zinc-900 border-[#C8C8C8] dark:border-[#C8C8C8]/30 hover:border-[#002FA7]/40 dark:hover:border-blue-400/45'}`}
                        >
                            <span
                                className={`flex h-8 w-8 items-center justify-center rounded-lg ${selected ? 'bg-[#002FA7] text-white shadow-sm' : 'bg-zinc-100 dark:bg-zinc-800 text-[#545454] dark:text-[#C8C8C8]'}`}
                            >
                                <Icon size={16} />
                            </span>
                            {label}
                            {selected && (
                                <Check
                                    size={16}
                                    aria-label="当前方式"
                                    className="ml-auto text-[#002FA7] dark:text-blue-400"
                                />
                            )}
                        </button>
                    ))}
                </div>
                {pending && (
                    <div className="mt-3 space-y-2">
                        <p className="text-sm text-[#545454] dark:text-[#C8C8C8]">
                            切换到{pending === 'cloudSetup' ? '个人云盘' : ' Slash Server'}
                            后，原服务停止同步。本地文件保留，旧任务不会转到新服务。
                        </p>
                        <button
                            type="button"
                            disabled={busy}
                            className={syncPrimary}
                            onClick={() => void choose(pending)}
                        >
                            确认切换
                        </button>
                        <button
                            type="button"
                            disabled={busy}
                            className={syncSecondary}
                            onClick={() => setPending(null)}
                        >
                            取消
                        </button>
                    </div>
                )}
                {alert}
            </section>
        );
    if (mode === 'organizationSetup')
        return (
            <div className="space-y-4">
                <OrganizationSetup
                    back={showMenu}
                    path={vaultPath}
                    done={(error) => {
                        if (error) {
                            setMode('slashServer');
                            setMessage(error);
                        } else reopen();
                    }}
                />
                {alert}
            </div>
        );
    if (mode === 'cloudSetup' || providers)
        return (
            <section className="space-y-3">
                {back}
                <h3 className={syncTitle}>选择云盘服务商</h3>
                <button
                    disabled={busy}
                    className={syncPrimary}
                    onClick={() =>
                        mode === 'personalCloud' ? setProviders(false) : void choose('personalCloud')
                    }
                >
                    坚果云
                </button>{' '}
                {alert}
            </section>
        );
    if (mode === 'personalCloud')
        return (
            <div className="space-y-4">
                <BackButton
                    to="providers"
                    label="返回云盘服务商"
                    onNavigate={() => setProviders(true)}
                    onClearError={() => setMessage('')}
                />
                <PersonalCloudSettings path={vaultPath} />
                {alert}
            </div>
        );
    if (!destination) return <p role="status">正在读取组织连接…</p>;
    const reconnect = async () => {
        setBusy(true);
        setMessage('');
        try {
            const { serverUrl, username, userId, vaultId } = destination;
            const response = await vaultFetch(serverUrl + '/api/v2/auth/connect', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ username, password }),
            });
            const data = await response.json();
            if (!response.ok) throw Error(data.error || response.statusText);
            if (userId !== data.user?.id || !data.access_token || !data.refresh_token)
                throw Error(t('sync.not_member_error'));
            const scopes = await vaultFetch(serverUrl + '/api/v2/sync/vaults', {
                headers: { Authorization: 'Bearer ' + data.access_token },
            });
            if (
                !scopes.ok ||
                !(await scopes.json()).some(
                    (v: { id: string; space_type: string }) =>
                        v.id === vaultId && v.space_type === 'team',
                )
            )
                throw Error(t('sync.not_member_error'));
            await completeOrganizationLogin(
                vaultPath,
                destination,
                data.access_token,
                data.refresh_token,
                data.user.display_name || username,
            );
            setPassword('');
        } catch (error) {
            setMessage(String(error));
        } finally {
            setBusy(false);
        }
    };
    return (
        <form
            className={syncCard}
            onSubmit={(event) => {
                event.preventDefault();
                void reconnect();
            }}
        >
            {back}
            <h3 className={syncTitle}>Slash Server · {destination.teamName}</h3>
            <div className="text-sm text-zinc-600 dark:text-zinc-400">
                {!syncService.getConfig() && <p>{destination.serverUrl}</p>}
                <p>{destination.username}</p>
            </div>
            {syncService.getConfig() && (
                <>
                    <ConnectionBanner />
                    <div className="flex flex-wrap gap-2">
                        <button
                            className={syncSecondary}
                            type="button"
                            disabled={busy}
                            onClick={async () => {
                                setBusy(true);
                                try {
                                    await syncService.syncTeamVault(vaultPath);
                                } catch (error) {
                                    setMessage(String(error));
                                } finally {
                                    setBusy(false);
                                }
                            }}
                        >
                            {t('sync.sync_now')}
                        </button>
                    </div>
                </>
            )}
            {!syncService.getConfig() && (
                <>
                    <label className={syncLabelClass}>
                        {t('sync.password')}
                        <input
                            className={syncInputClass()}
                            aria-label={t('sync.password')}
                            type="password"
                            autoComplete="current-password"
                            value={password}
                            onChange={(e) => setPassword(e.target.value)}
                        />
                    </label>
                    <button className={syncPrimary} type="submit" disabled={!password || busy}>
                        {t('sync.reconnect_title')}
                    </button>
                </>
            )}
            {message && <p role="alert">{message}</p>}
        </form>
    );
}
