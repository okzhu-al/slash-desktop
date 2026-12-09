import {
    syncCard,
    syncTitle,
    syncLabelClass,
    syncInputClass,
    syncPrimary,
    syncSecondary,
} from '@/features/settings/sync/components/formStyles';
import { useState, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { flushPersonalEdit } from '@/core/vault/migration';
import { useFileSystemStore } from '@/core/fs/store';

type Binding = {
    connection: { account: string; folder: string; generation: string } | null;
    paused: boolean;
    switchingDirectory: boolean;
    pending: Preview | null;
    conflicts: string[];
    lastError?: string;
};
type Preview = {
    nestedVaults: string[];
    priorChanges: string[];
    account: string;
    folder: string;
    ticket: string;
    known: boolean;
    items: Record<string, string>;
};
type Outcome = { changed: number; conflicts: string[] };
const labels: Record<string, string> = {
    upload: '上传',
    download: '下载',
    conflict: '保留冲突',
    equal: '相同',
    deleteLocal: '本地回收',
    deleteRemote: '远端删除',
};
function command<T>(path: string, op: string, args: Record<string, string> = {}) {
    return invoke<T>('personal_cloud', { path, request: { op, ...args } });
}
export function startPersonalCloud(root: string) {
    let stopped = false,
        working = false;
    const sync = async () => {
        if (stopped || working || !navigator.onLine || useFileSystemStore.getState().root?.path !== root)
            return;
        working = true;
        try {
            const s = await command<Binding>(root, 'status');
            if (stopped || !s.connection || s.paused) return;
            await flushPersonalEdit(root);
            if (!stopped) await command(root, 'sync', { ticket: s.connection.generation });
        } catch {
            /* The native binding records failures for the settings page. */
        } finally {
            working = false;
        }
    };
    const unsubscribe = useFileSystemStore.subscribe((state, previous) => {
        if (state.root?.path === root && previous.root?.path !== root) void sync();
    });
    void sync();
    const timer = window.setInterval(sync, 300000);
    window.addEventListener('online', sync);
    return () => {
        stopped = true;
        unsubscribe();
        clearInterval(timer);
        window.removeEventListener('online', sync);
    };
}
export function PersonalCloudSettings({ path }: { path: string }) {
    const [status, setStatus] = useState<Binding | null>(null);
    const [account, setAccount] = useState(''),
        [folder, setFolder] = useState(''),
        [password, setPassword] = useState('');
    const [editAccount, setEditAccount] = useState(false);
    const [preview, setPreview] = useState<Preview | null>(null),
        [busy, setBusy] = useState(false),
        [message, setMessage] = useState(''),
        [approved, approve] = useState(false);
    const refresh = () =>
        command<Binding>(path, 'status').then((s) => {
            setStatus(s);
            setPreview(s.pending);
        });
    useEffect(() => {
        void refresh().catch((e) => setMessage(String(e)));
    }, [path]);
    async function perform(op: string) {
        setBusy(true);
        setMessage('');
        try {
            await flushPersonalEdit(path);
            if (op === 'preview') {
                setPreview(null);
                approve(false);
                setPreview(await command<Preview>(path, op, { account, password, folder }));
                setPassword('');
            } else if (op === 'sync' || op === 'confirm') {
                const data = await command<Outcome>(path, op, {
                    ticket: op === 'confirm' ? preview!.ticket : status!.connection!.generation,
                });
                setPreview(null);
                setEditAccount(false);
                setMessage(
                    data.conflicts.length
                        ? '需核对的冲突（远端正文副本位于本库 .slash/recovery/cloud-conflicts）：' +
                              data.conflicts.join('、')
                        : '同步完成，变更 ' + data.changed + ' 项',
                );
            } else {
                await command(path, op);
                setEditAccount(false);
                setPassword('');
                approve(false);
                setPreview(null);
            }
        } catch (e) {
            setMessage(String(e));
        } finally {
            await refresh().catch((e) => setMessage(String(e)));
            setBusy(false);
        }
    }
    const configuring = !status?.connection || editAccount || status.switchingDirectory;
    return (
        <section className={syncCard}>
            <h3 className={syncTitle}>个人云盘 · 坚果云</h3>
            {status?.connection && (
                <p>
                    {status.connection.account} · {status.connection.folder} ·{' '}
                    {status.paused ? '已暂停' : '已连接'}
                </p>
            )}
            {Boolean(status?.conflicts.length) && <p>上次同步待核对：{status?.conflicts.join('、')}</p>}
            {status?.lastError && <p role="alert">{status.lastError}</p>}
            <fieldset disabled={busy} className="space-y-2">
                {status?.connection && !configuring && (
                    <div className="flex flex-wrap items-center gap-2">
                        <button
                            className={syncSecondary}
                            onClick={() => void perform('sync')}
                            disabled={status.paused}
                        >
                            立即同步
                        </button>
                        <button className={syncSecondary} onClick={() => setEditAccount(true)}>
                            更换云盘账号或目录
                        </button>
                    </div>
                )}
                {configuring && !preview && (
                    <>
                        <label className={syncLabelClass}>
                            坚果云账号
                            <input
                                className={syncInputClass()}
                                autoCapitalize="none"
                                autoCorrect="off"
                                spellCheck={false}
                                value={account}
                                onChange={(e) => setAccount(e.target.value)}
                            />
                        </label>
                        <label className={syncLabelClass}>
                            第三方应用密码
                            <input
                                className={syncInputClass()}
                                type="password"
                                placeholder="在坚果云的安全选项中生成的应用密码"
                                autoComplete="off"
                                value={password}
                                onChange={(e) => setPassword(e.target.value)}
                            />
                        </label>
                        <label className={syncLabelClass}>
                            已创建的云端目录
                            <input
                                className={syncInputClass()}
                                placeholder="例如 Slash/Jasper"
                                value={folder}
                                onChange={(e) => setFolder(e.target.value)}
                            />
                        </label>
                    </>
                )}
                {preview && (
                    <div>
                        <p>
                            {preview.known ? '连接已有 Slash 云端库' : '在此目录建立 Slash 云端库'} ·{' '}
                            {preview.account} / {preview.folder}
                        </p>
                        {status?.connection && (
                            <p>
                                旧连接有 {preview.priorChanges.length}{' '}
                                项本地变更。旧云端离线期间的变化尚未核实。
                                {preview.priorChanges.join('、')}
                            </p>
                        )}
                        {preview.nestedVaults.length > 0 && (
                            <p className="text-sm">以下子目录属于独立的 Slash 库，将跳过同步：{preview.nestedVaults.join('、')}</p>
                        )}
                        <ul className="max-h-52 overflow-auto">
                            {Object.entries(preview.items).map(([p, a]) => (
                                <li key={p}>
                                    {labels[a]}　{p}
                                </li>
                            ))}
                        </ul>
                        <label className={syncLabelClass}>
                            <input
                                type="checkbox"
                                checked={approved}
                                onChange={(e) => approve(e.target.checked)}
                            />{' '}
                            我已核对这些文件均属于此个人库
                        </label>
                    </div>
                )}
                {configuring && (
                    <div className="flex flex-wrap items-center gap-2 pt-1">
                        {preview ? (
                            <button
                                className={syncPrimary}
                                disabled={!approved}
                                onClick={() => void perform('confirm')}
                            >
                                确认目录并同步
                            </button>
                        ) : (
                            <button
                                className={syncPrimary}
                                disabled={!account || !password || !folder}
                                onClick={() => void perform('preview')}
                            >
                                {status?.connection ? '暂停旧连接并预览' : '预览云端目录'}
                            </button>
                        )}
                        {status?.connection && status.switchingDirectory && (
                            <button
                                type="button"
                                className={syncSecondary}
                                onClick={() => void perform('cancel')}
                            >
                                取消更换，保留原连接
                            </button>
                        )}
                        {preview && !status?.connection && (
                            <button
                                type="button"
                                className={syncSecondary}
                                onClick={() => void perform('cancel')}
                            >
                                重新选择目录
                            </button>
                        )}
                    </div>
                )}
            </fieldset>
            {busy && <p role="status">正在处理…</p>}
            {message && <p role="status">{message}</p>}
        </section>
    );
}
