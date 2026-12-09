import { Cloud, UserPlus, Users } from 'lucide-react';
import { ServerWelcome } from './components/ServerWelcome';
import { BackButton } from './components/BackButton';
import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { organizationDestination, type OrganizationDestination } from '@/core/vault/serverRequests';
import { syncService } from '@/services/SyncService';
import { completeOrganizationLogin } from '@/features/team/organizationLogin';
import { useFileSystemStore } from '@/core/fs/store';
import { syncTitle, syncInputClass, syncLabelClass, syncPrimary } from './components/formStyles';

export function OrganizationSetup({
    path,
    done,
    back,
}: {
    path: string;
    back: () => void;
    done: (error?: string) => void;
}) {
    const [server, setServer] = useState(''),
        [username, setUsername] = useState(''),
        [password, setPassword] = useState('');
    const [action, setAction] = useState<'create' | 'join' | 'connect' | null>(null);
    const [name, setName] = useState(''),
        [display, setDisplay] = useState(''),
        [code, setCode] = useState('');
    const [invite, setInvite] = useState('');
    const [teams, setTeams] = useState<{ id: string; name: string }[]>([]),
        [teamId, setTeamId] = useState('');
    const [busy, setBusy] = useState(false),
        [error, setError] = useState('');
    async function connect() {
        setBusy(true);
        setError('');
        try {
            const result = await invoke<{
                teams: typeof teams;
                session: [OrganizationDestination, string, string] | null;
            }>('connect_organization_folder', {
                path,
                serverUrl: server,
                username: username.trim(),
                password,
                inviteCode: action === 'join' ? invite.trim() : null,
                creation:
                    action === 'create'
                        ? { name: name.trim(), display_name: display.trim(), access_code: code.trim() }
                        : null,
                teamId: teamId || null,
            });
            if (useFileSystemStore.getState().root?.path !== path) return;
            if (!result.session) {
                setTeams(result.teams);
                setTeamId(result.teams[0].id);
                return;
            }
            const [org, accessToken, refreshToken] = result.session;
            const key = await invoke<string>('vault_session_key', { path });
            if (useFileSystemStore.getState().root?.path !== path) return;
            syncService.setActiveVault(key, org, path);
            await completeOrganizationLogin(path, org, accessToken, refreshToken);
            done();
        } catch (e) {
            setError(String(e));
            if (organizationDestination(path)) done(String(e));
        } finally {
            setBusy(false);
        }
    }
    const actions = { create: '创建团队', join: '加入已有团队', connect: '连接已有团队' } as const;
    if (!action)
        return (
            <section className="space-y-6">
                <BackButton
                    to="menu"
                    label="返回同步方式"
                    onNavigate={back}
                    onClearError={() => setError('')}
                />
                <ServerWelcome
                    title="Slash Server"
                    description="创建团队空间，或使用邀请码、已有团队账号连接。"
                />
                <div className="grid grid-cols-3 gap-3">
                    {(Object.keys(actions) as (keyof typeof actions)[]).map((k) => {
                        const Icon = { create: UserPlus, join: Users, connect: Cloud }[k];
                        return (
                            <button
                                type="button"
                                key={k}
                                onClick={() => setAction(k)}
                                className="glass-panel group flex flex-col items-center justify-center gap-2.5 rounded-xl px-2 py-5 transition-all hover:-translate-y-1 hover:border-[#002FA7]/60"
                            >
                                <span
                                    className={`flex h-10 w-10 items-center justify-center rounded-full border shadow-sm ${k === 'create' ? 'border-[#006540]/30 bg-[#006540]/10 text-[#006540] dark:text-emerald-400' : 'border-[#002FA7]/30 bg-[#002FA7]/10 text-[#002FA7] dark:text-blue-400'}`}
                                >
                                    <Icon size={18} />
                                </span>
                                <span className="text-center text-[12px] font-bold tracking-wide text-[#545454] dark:text-[#C8C8C8]">
                                    {actions[k]}
                                </span>
                            </button>
                        );
                    })}
                </div>
            </section>
        );
    return (
        <div className="space-y-3">
            <BackButton
                disabled={busy}
                to="server"
                label="返回 Slash Server"
                onNavigate={() => {
                    setAction(null);
                    setTeams([]);
                    setTeamId('');
                }}
                onClearError={() => setError('')}
            />
            <form
                className="rounded-xl border border-zinc-200 bg-white p-4 shadow-sm space-y-3 dark:border-zinc-700/60 dark:bg-zinc-800/30"
                onSubmit={(e) => {
                    e.preventDefault();
                    void connect();
                }}
            >
                <h3 className={syncTitle}>{actions[action]}</h3>
                <fieldset disabled={busy} className="space-y-3">
                    <label className={syncLabelClass}>
                        服务器地址
                        <input
                            className={syncInputClass()}
                            type="url"
                            required
                            value={server}
                            onChange={(e) => {
                                setServer(e.target.value);
                                setTeams([]);
                                setTeamId('');
                            }}
                            placeholder="https://slash.example.com"
                        />
                    </label>
                    <label className={syncLabelClass}>
                        团队账号
                        <input
                            className={syncInputClass()}
                            required
                            autoComplete="username"
                            value={username}
                            onChange={(e) => {
                                setUsername(e.target.value);
                                setTeams([]);
                                setTeamId('');
                            }}
                        />
                    </label>
                    <label className={syncLabelClass}>
                        密码
                        <input
                            className={syncInputClass()}
                            type="password"
                            required
                            autoComplete="current-password"
                            value={password}
                            onChange={(e) => setPassword(e.target.value)}
                        />
                    </label>
                    {action === 'create' && (
                        <>
                            <label className={syncLabelClass}>
                                团队名称
                                <input
                                    required
                                    className={syncInputClass()}
                                    value={name}
                                    onChange={(e) => setName(e.target.value)}
                                />
                            </label>
                            <label className={syncLabelClass}>
                                显示名称
                                <input
                                    required
                                    className={syncInputClass()}
                                    value={display}
                                    onChange={(e) => setDisplay(e.target.value)}
                                />
                            </label>
                            <label className={syncLabelClass}>
                                服务器配对码
                                <input
                                    required
                                    className={syncInputClass()}
                                    value={code}
                                    onChange={(e) => setCode(e.target.value)}
                                />
                            </label>
                        </>
                    )}
                    {action === 'join' && (
                        <>
                            <label className={syncLabelClass}>
                                管理员提供的邀请码
                                <input
                                    className={syncInputClass()}
                                    autoComplete="off"
                                    required
                                    value={invite}
                                    onChange={(e) => {
                                        setInvite(e.target.value);
                                        setTeams([]);
                                        setTeamId('');
                                    }}
                                />
                            </label>
                        </>
                    )}
                    {teams.length > 0 && (
                        <label className={syncLabelClass}>
                            选择团队
                            <select
                                className={syncInputClass()}
                                value={teamId}
                                onChange={(e) => setTeamId(e.target.value)}
                            >
                                {teams.map((t) => (
                                    <option key={t.id} value={t.id}>
                                        {t.name}
                                    </option>
                                ))}
                            </select>
                        </label>
                    )}
                    <button className={syncPrimary} type="submit">
                        {busy ? '正在处理…' : actions[action]}
                    </button>
                </fieldset>
                {error && (
                    <p role="alert" className="text-sm text-red-600">
                        {error}
                    </p>
                )}
            </form>
        </div>
    );
}
