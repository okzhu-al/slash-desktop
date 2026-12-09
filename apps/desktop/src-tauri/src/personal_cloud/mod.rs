//! Personal cloud state is scoped to one physical vault and one connection generation.
mod dav;
mod plan;
use crate::{state::DbStateWrapper, vault_open, vault_service};
use anyhow::{anyhow, bail, ensure, Result};
use dav::{Dav, Inventory, MARKER};
use plan::{Action, Tree, DIR};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io::Write, path::Path};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    provider: String,
    account: String,
    folder: String,
    remote_id: String,
    generation: String,
    #[serde(default)]
    conditions: dav::Conditions,
}
#[derive(Clone, Serialize, Deserialize)]
struct Candidate {
    #[serde(default)]
    nested_vaults: std::collections::BTreeSet<String>,
    connection: Connection,
    local: Tree,
    remote: Tree,
    marker: Option<String>,
    #[serde(default)]
    prior_changes: Vec<String>,
    #[serde(default)]
    baseline: Tree,
}
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct State {
    #[serde(default)]
    connection: Option<Connection>,
    #[serde(default)]
    baseline: Tree,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    paused_before_preview: Option<bool>,
    #[serde(default)]
    last_error: Option<String>,
    #[serde(default)]
    retry_after: i64,
    #[serde(default)]
    conflicts: Vec<String>,
    #[serde(default)]
    versions: BTreeMap<String, (String, String)>,
    #[serde(default)]
    pending: Option<Candidate>,
}
#[cfg(not(test))]
fn credential(c: &Connection) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new("Slash Personal Cloud", &c.generation)?)
}
pub(crate) fn retire_credentials(value: &Value) {
    if value["service"] != "personalCloud" {
        return;
    }
    if let Ok(state) = serde_json::from_value::<State>(value.clone()) {
        for c in state
            .connection
            .into_iter()
            .chain(state.pending.map(|p| p.connection))
        {
            if let Ok(secret) = credential(&c) {
                let _ = secret.delete_credential();
            }
        }
    }
}
fn load(root: &Path) -> Result<State> {
    let p = root.join(".slash/sync-service.json");
    if !p.exists() {
        return Ok(State::default());
    }
    let v: Value = serde_json::from_slice(&fs::read(p)?)?;
    ensure!(
        v["service"] == "personalCloud"
            && v["localVaultId"] == vault_open::session_key(root).map_err(anyhow::Error::msg)?,
        "当前库不能连接个人云盘"
    );
    Ok(serde_json::from_value(v)?)
}
fn save(root: &Path, s: &State) -> Result<()> {
    let mut v = serde_json::to_value(s)?;
    v["service"] = json!("personalCloud");
    v["provider"] = json!("jianguoyun");
    v["localVaultId"] = json!(vault_open::session_key(root).map_err(anyhow::Error::msg)?);
    let mut f = tempfile::NamedTempFile::new_in(root.join(".slash"))?;
    serde_json::to_writer(&mut f, &v)?;
    f.as_file().sync_all()?;
    f.persist(root.join(".slash/sync-service.json"))?;
    Ok(())
}
fn eligible(p: &str) -> bool {
    p.to_lowercase().ends_with(".md") || p.starts_with("assets/")
}
fn local_tree(root: &Path) -> Result<Tree> {
    let mut tree = Tree::new();
    for e in walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.') && !(e.file_type().is_file() && crate::commands::assets::system_metadata(&name))
        })
    {
        let e = e?;
        let p = e
            .path()
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| anyhow!("路径编码不兼容"))?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(
            dav::valid(&p) && !e.file_type().is_symlink(),
            "不能同步链接或不兼容路径：{p}"
        );
        if e.file_type().is_dir() {
            tree.insert(p, DIR.into());
        } else if eligible(&p) {
            ensure!(e.file_type().is_file(), "不支持此文件类型：{p}");
            ensure!(
                e.metadata()?.len() <= 500 * 1024 * 1024,
                "附件超过坚果云默认上传上限：{p}"
            );
            tree.insert(p, dav::hash(&fs::read(e.path())?));
        }
    }
    Ok(tree)
}
fn check_nested_vaults(inv: &Inventory, local: &Tree, baseline: &Tree) -> Result<()> {
    for vault in &inv.nested_vaults {
        let path = vault.to_lowercase();
        for item in local.keys().chain(baseline.keys()) {
            let item = item.to_lowercase();
            ensure!(
                item != path
                    && !item
                        .strip_prefix(&path)
                        .is_some_and(|tail| tail.starts_with('/')),
                "云端子目录「{vault}」是独立的 Slash 库，与当前库中的路径重叠，请选择其他目录"
            );
        }
    }
    Ok(())
}
fn verify_trees(l: &Tree, r: &Tree) -> Result<()> {
    let mut names = BTreeMap::new();
    for (p, v) in l.iter().chain(r) {
        ensure!(
            v == DIR || eligible(p),
            "远端含未识别文件，请先单独核对：{p}"
        );
        if let Some(old) = names.insert(p.to_lowercase(), p) {
            ensure!(old == p, "目录中有大小写冲突：{p}");
        }
    }
    Ok(())
}
fn summary(s: &State) -> Value {
    json!({"connection":s.connection,"paused":s.paused,"switchingDirectory":s.connection.is_some() && (s.paused_before_preview.is_some() || s.pending.is_some()),"pending":s.pending.as_ref().map(preview_value),"lastError":s.last_error,"conflicts":s.conflicts})
}
fn preview_value(c: &Candidate) -> Value {
    json!({"nestedVaults":c.nested_vaults,"priorChanges":c.prior_changes,"account":c.connection.account,"folder":c.connection.folder,"ticket":c.connection.generation,"remoteId":c.connection.remote_id,"known":c.marker.is_some(),"items":plan::plan(&c.baseline,&c.local,&c.remote)})
}
fn client(c: &Connection) -> Result<Dav> {
    ensure!(c.provider == "jianguoyun", "未知服务商");
    Dav::new(&c.folder, &c.account, &credential(c)?.get_password()?)
}
fn check_generation(s: &State, id: &str) -> Result<Connection> {
    let c = s
        .connection
        .as_ref()
        .ok_or_else(|| anyhow!("个人云盘未连接"))?;
    ensure!(!s.paused && c.generation == id, "绑定已暂停或目的地已变化");
    Ok(c.clone())
}
fn safe_local(root: &Path, p: &str) -> Result<std::path::PathBuf> {
    ensure!(dav::valid(p), "无效相对路径");
    let target = root.join(p);
    for ancestor in target.ancestors().take_while(|a| *a != root) {
        match fs::symlink_metadata(ancestor) {
            Ok(m) => ensure!(!m.is_symlink(), "本地路径出现链接"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(target)
}
fn store_local(root: &Path, path: &str, bytes: &[u8]) -> Result<()> {
    let dst = safe_local(root, path)?;
    let parent = dst.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(dst)?;
    Ok(())
}
fn recovery_path(root: &Path, suffix: &Path) -> Result<std::path::PathBuf> {
    let dest = root.join(".slash/recovery").join(suffix);
    for ancestor in dest.ancestors().take_while(|p| *p != root) {
        if ancestor.try_exists()? {
            ensure!(
                !fs::symlink_metadata(ancestor)?.file_type().is_symlink(),
                "恢复目录含链接"
            );
        }
    }
    Ok(dest)
}
fn archive(root: &Path, path: &str, expected: &str) -> Result<()> {
    let src = safe_local(root, path)?;
    let dst = recovery_path(
        root,
        &Path::new(&uuid::Uuid::new_v4().to_string()).join(path),
    )?;
    fs::create_dir_all(dst.parent().unwrap())?;
    fs::rename(&src, &dst)?;
    if expected != DIR && dav::hash(&fs::read(&dst)?) != expected {
        bail!("文件在同步期间变化，内容已保存在 {}", dst.display());
    }
    Ok(())
}
fn conflict_name(path: &str, hash: &str) -> String {
    let p = Path::new(path);
    let suffix = p
        .extension()
        .and_then(|v| v.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();
    let stem = p.file_stem().unwrap().to_string_lossy();
    p.with_file_name(format!("{stem} (conflict {hash}){suffix}"))
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}
async fn synchronize(
    root: &Path,
    s: &mut State,
    c: &Connection,
    d: &Dav,
    inventory: Inventory,
) -> Result<Value> {
    ensure!(
        inventory.marker.as_ref() == Some(&c.remote_id),
        "远端库身份已变化，请重新预览"
    );
    let l = local_tree(root)?;
    check_nested_vaults(&inventory, &l, &s.baseline)?;
    verify_trees(&l, &inventory.tree)?;
    let mut actions: Vec<_> = plan::plan(&s.baseline, &l, &inventory.tree)
        .into_iter()
        .collect();
    actions.sort_by_key(|(p, a)| {
        let del = matches!(a, Action::DeleteLocal | Action::DeleteRemote);
        (del, if del { usize::MAX - p.len() } else { p.len() })
    });
    let mut conflicts = vec![];
    let mut count = 0;
    for (p, a) in actions {
        let (local, remote) = (l.get(&p), inventory.tree.get(&p));
        let target = safe_local(root, &p)?;
        let read_verified = || async {
            let data = d.read(&p).await?;
            ensure!(
                Some(&dav::hash(&data)) == remote,
                "远端内容已变化，请重新对账"
            );
            Ok::<_, anyhow::Error>(data)
        };
        if local.is_some()
            && remote.is_some()
            && (local == Some(&DIR.to_string())) != (remote == Some(&DIR.to_string()))
        {
            bail!("文件与目录重名：{p}");
        }
        let agreed = match a {
            Action::Equal => local,
            Action::Upload => {
                if local.map(String::as_str) == Some(DIR) {
                    d.mkdir(&p).await?;
                } else {
                    let bytes = fs::read(target)?;
                    ensure!(Some(&dav::hash(&bytes)) == local, "本地文件已变化");
                    if remote.is_none() {
                        d.create_file(&p, bytes, c.conditions.by_move).await?;
                    } else if c.conditions.replace
                        && inventory
                            .tags
                            .get(&p)
                            .is_some_and(|t| t.starts_with('"') && t.ends_with('"'))
                    {
                        d.put(&p, bytes, inventory.tags.get(&p), false).await?;
                    } else {
                        let copy = conflict_name(&p, local.unwrap());
                        if inventory.tree.get(&copy) != local {
                            d.create_file(&copy, bytes, c.conditions.by_move).await?;
                        }
                        conflicts.push(p.clone());
                        continue;
                    }
                }
                local
            }
            Action::Download => {
                if remote.map(String::as_str) == Some(DIR) {
                    fs::create_dir(&target)?;
                } else {
                    let bytes = read_verified().await?;
                    if let Some(old) = local {
                        archive(root, &p, old)?;
                    }
                    store_local(root, &p, &bytes)?;
                }
                remote
            }
            Action::DeleteLocal => {
                if let Some(old) = local {
                    if old == DIR {
                        fs::remove_dir(target)?;
                    } else {
                        archive(root, &p, old)?;
                    }
                }
                None
            }
            Action::DeleteRemote => {
                if !c.conditions.remove || remote.map(String::as_str) == Some(DIR) {
                    conflicts.push(p.clone());
                    continue;
                }
                ensure!(!target.try_exists()?, "本地文件在对账后恢复，重新预览");
                d.delete(&p, inventory.tags.get(&p)).await?;
                None
            }
            Action::Conflict => {
                if let Some(h) = remote {
                    if h != DIR {
                        let bytes = read_verified().await?;
                        let recovery = recovery_path(
                            root,
                            &Path::new("cloud-conflicts")
                                .join(&c.generation)
                                .join(h)
                                .join(&p),
                        )?;
                        fs::create_dir_all(recovery.parent().unwrap())?;
                        fs::write(recovery, bytes)?;
                    }
                }
                conflicts.push(p.clone());
                continue;
            }
        };
        if let (Some(tag), Some(value)) = (inventory.tags.get(&p), remote) {
            s.versions.insert(p.clone(), (tag.clone(), value.clone()));
        } else {
            s.versions.remove(&p);
        }
        if s.baseline.get(&p) != agreed {
            if let Some(hash) = agreed {
                s.baseline.insert(p, hash.clone());
            } else {
                s.baseline.remove(&p);
            }
            save(root, s)?;
        }
        if a != Action::Equal {
            count += 1;
        }
    }
    s.last_error = None;
    s.conflicts = conflicts.clone();
    save(root, s)?;
    Ok(json!({"changed":count,"conflicts":conflicts}))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    op: String,
    #[serde(default)]
    account: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    ticket: String,
}
async fn run(root: &Path, q: Request) -> Result<Value> {
    ensure!(
        vault_service::destination(root)
            .map_err(anyhow::Error::msg)?
            .is_none(),
        "组织库不能连接个人云盘"
    );
    ensure!(
        !root.join(".slash/organization-setup").try_exists()?,
        "此仓库用于连接 Slash Server"
    );
    let mut s = load(root)?;
    if !matches!(q.op.as_str(), "status" | "cancel" | "disconnect") {
        for evidence in [
            "vault_binding.json",
            "team_path_mappings.json",
            "team_file_mappings.json",
            "team_directory_mappings.json",
            "org-directory-identities.json",
            "org-file-index.json",
            "org-sync-state.json",
        ] {
            ensure!(
                !root.join(".slash").join(evidence).try_exists()?,
                "此库含旧同步或组织数据，请先完成迁移核对"
            );
        }
    }
    match q.op.as_str() {
        "status" => Ok(summary(&s)),
        "preview" => {
            let previous = s.pending.take();
            if s.connection.is_some() {
                s.paused_before_preview.get_or_insert(s.paused);
                s.paused = true;
            } else {
                s.paused = false;
            }
            save(root, &s)?;
            if let Some(old) = previous {
                let _ = credential(&old.connection)?.delete_credential();
            }
            let d = Dav::new(q.folder.trim_matches('/'), q.account.trim(), &q.password)?;
            let inv = d.inventory().await?;
            let l = local_tree(root)?;
            verify_trees(&l, &inv.tree)?;
            let c = Connection {
                conditions: Default::default(),
                provider: "jianguoyun".into(),
                account: q.account.trim().into(),
                folder: q.folder.trim_matches('/').into(),
                remote_id: inv
                    .marker
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                generation: uuid::Uuid::new_v4().to_string(),
            };
            let prior_changes = if s.connection.is_some() {
                plan::plan(&s.baseline, &l, &s.baseline)
                    .into_iter()
                    .filter_map(|(p, a)| (a != Action::Equal).then_some(p))
                    .collect()
            } else {
                Vec::new()
            };
            let baseline = if s.connection.as_ref().is_some_and(|o| {
                o.account == c.account && o.folder == c.folder && o.remote_id == c.remote_id
            }) {
                s.baseline.clone()
            } else {
                Tree::new()
            };
            check_nested_vaults(&inv, &l, &baseline)?;
            credential(&c)?.set_password(&q.password)?;
            let candidate = Candidate {
                nested_vaults: inv.nested_vaults,
                baseline,
                prior_changes,
                connection: c,
                local: l,
                remote: inv.tree,
                marker: inv.marker,
            };
            let response = preview_value(&candidate);
            let old = s.pending.replace(candidate);
            save(root, &s)?;
            if let Some(old) = old {
                let _ = credential(&old.connection)?.delete_credential();
            }
            Ok(response)
        }
        "confirm" => {
            let candidate = s.pending.as_ref().ok_or_else(|| anyhow!("请先预览"))?;
            let mut c = candidate.connection.clone();
            ensure!(c.generation == q.ticket, "预览已失效");
            let d = client(&c)?;
            let mut inv = d.inventory().await?;
            ensure!(
                local_tree(root)? == candidate.local
                    && inv.tree == candidate.remote
                    && inv.nested_vaults == candidate.nested_vaults,
                "预览后内容已变化，请重新预览"
            );
            if root.join(".slash/split-origin.json").try_exists()?
                && !s.connection.as_ref().is_some_and(|old| {
                    old.account == c.account
                        && old.folder == c.folder
                        && old.remote_id == c.remote_id
                })
            {
                ensure!(
                    !root.join(".slash/assets").try_exists()?,
                    "此库保留旧隐藏附件目录，请先核对并迁移附件引用，再启用个人云同步"
                );
                ensure!(
                    inv.tree
                        .iter()
                        .all(|(path, value)| candidate.local.get(path) == Some(value)),
                    "此云端目录含有未与拆分后个人库核对的内容，请选择空目录或已核对的副本"
                );
            }
            c.conditions = d.check_conditions().await?;
            if inv.marker.is_none() && candidate.marker.is_none() {
                d.create_file(
                    MARKER,
                    serde_json::to_vec(&json!({"format":1,"id":c.remote_id}))?,
                    c.conditions.by_move,
                )
                .await?;
                inv.marker = Some(c.remote_id.clone());
            }
            ensure!(inv.marker.as_ref() == Some(&c.remote_id), "远端库身份不符");
            let old = s.connection.replace(c.clone());
            if !old.as_ref().is_some_and(|o| {
                o.account == c.account && o.folder == c.folder && o.remote_id == c.remote_id
            }) {
                s.baseline.clear();
                s.versions.clear();
                s.conflicts.clear();
            }
            s.pending = None;
            s.paused_before_preview = None;
            s.paused = false;
            s.last_error = None;
            s.retry_after = 0;
            save(root, &s)?;
            if let Some(old) = old {
                let _ = credential(&old)?.delete_credential();
            }
            synchronize(root, &mut s, &c, &d, inv).await
        }
        "sync" => {
            let c = check_generation(&s, &q.ticket)?;
            ensure!(
                chrono::Utc::now().timestamp() >= s.retry_after,
                "坚果云限流退避中"
            );
            let d = client(&c)?;
            let result = async {
                let inv = d.inventory_cached(&s.versions).await?;
                synchronize(root, &mut s, &c, &d, inv).await
            }
            .await;
            if let Err(error) = &result {
                let message = error.to_string();
                if message.contains("HTTP 401")
                    || message.contains("HTTP 403")
                    || message.contains("远端库身份")
                {
                    s.paused = true;
                }
                if message.contains("HTTP 429") {
                    s.retry_after = chrono::Utc::now().timestamp() + 1800;
                }
                s.last_error = Some(message);
                save(root, &s)?;
            }
            result
        }
        "cancel" | "disconnect" => {
            let old = s.pending.take();
            let conn = if q.op == "disconnect" {
                s.baseline.clear();
                s.versions.clear();
                s.conflicts.clear();
                s.connection.take()
            } else {
                None
            };
            let previously_paused = s.paused_before_preview.take().unwrap_or(false);
            s.paused = q.op == "cancel" && previously_paused;
            if !s.paused {
                s.last_error = None;
                s.retry_after = 0;
            }
            save(root, &s)?;
            for c in old.map(|p| p.connection).into_iter().chain(conn) {
                let _ = credential(&c)?.delete_credential();
            }
            Ok(summary(&s))
        }
        _ => bail!("未知操作"),
    }
}
#[tauri::command]
pub async fn personal_cloud(
    db: tauri::State<'_, DbStateWrapper>,
    path: String,
    request: Request,
) -> Result<Value, String> {
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _serial = SERIAL.lock().await;
    let _work = vault_open::WORK.read().await;
    let root = vault_open::active_root(&db)?;
    if root != Path::new(&path) {
        return Err("当前 Vault 已切换".into());
    }
    if request.op != "status" && crate::vault_service::vault_sync_mode(path)? != "personalCloud" {
        return Err("请先选择个人云盘服务商".into());
    }
    run(&root, request).await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod integration;
#[cfg(test)]
use integration::credential;
