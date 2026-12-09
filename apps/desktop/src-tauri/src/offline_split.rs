//! Offline upgrade of a legacy mixed vault. The unchanged source is archived on the same volume.
pub mod personal_cleanup;
use crate::vault_open::directory_key;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const PREFIX: &str = ".slash-upgrade-";
type Map<T> = BTreeMap<String, T>;
fn name(p: &Path) -> Result<&str> {
    p.file_name()
        .and_then(|n| n.to_str())
        .context("Invalid vault name")
}
fn batch(root: &Path) -> Result<PathBuf> {
    Ok(root.parent().context("Invalid vault root")?.join(format!(
        "{PREFIX}{:x}",
        Sha256::digest(name(root)?.as_bytes())
    )))
}
fn json_file(path: &Path) -> Result<Value> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Invalid metadata {}",
        path.display()
    );
    serde_json::from_reader(fs::File::open(path)?).with_context(|| path.display().to_string())
}
fn persist(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().unwrap();
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    sync_dir(parent)
}
fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    let _ = path;
    Ok(())
}
fn publish(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let a = CString::new(from.as_os_str().as_bytes())?;
        let b = CString::new(to.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                wide(from).as_ptr(),
                wide(to).as_ptr(),
                windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    bail!("Unsupported platform");
    sync_dir(to.parent().unwrap())?;
    sync_dir(from.parent().unwrap())
}
fn portable(s: &str) -> bool {
    slash_sync_proto::valid_organization_component(s) && !s.starts_with(PREFIX)
}
fn relative(v: &Value) -> Result<String> {
    let s = v
        .as_str()
        .context("Invalid mapped path")?
        .replace('\\', "/");
    ensure!(s.split('/').all(portable), "Invalid mapping: {s}");
    Ok(s)
}
#[derive(Clone, Serialize, Deserialize)]
struct Item {
    path: String,
    hash: Option<String>,
    targets: Vec<(String, String)>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Plan {
    source: PathBuf,
    physical: String,
    bindings: Map<Value>,
    items: Vec<Item>,
    fingerprint: String,
}
#[derive(Serialize, Deserialize)]
struct Journal {
    plan: Plan,
    id: String,
    stage: Option<PathBuf>,
    identities: Map<String>,
    staged_hashes: Map<String>,
    finished: bool,
}
fn digest(p: &Path) -> Result<String> {
    let mut file = fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
fn snapshot(root: &Path) -> Result<Map<Option<String>>> {
    let mut entries = Map::new();
    for e in walkdir::WalkDir::new(root).min_depth(1) {
        let e = e?;
        let t = e.file_type();
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                fs::symlink_metadata(e.path())?.file_attributes() & 0x400 == 0,
                "NTFS reparse point: {}",
                e.path().display()
            );
        }
        ensure!(
            t.is_file() || t.is_dir(),
            "Unsupported entry {}",
            e.path().display()
        );
        let k = e
            .path()
            .strip_prefix(root)?
            .to_str()
            .context("Invalid filename")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        entries.insert(
            k,
            if t.is_file() {
                Some(digest(e.path())?)
            } else {
                None
            },
        );
    }
    Ok(entries)
}
fn object(v: &Value) -> Result<&serde_json::Map<String, Value>> {
    v.as_object().context("Invalid metadata object")
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing {k}"))
}
fn recycled(path: &str) -> bool {
    path == ".trash" || path.starts_with(".trash/")
}

fn plan(root: &Path) -> Result<Plan> {
    ensure!(
        fs::symlink_metadata(root)?.is_dir() && !archive_path(root),
        "Invalid legacy vault directory"
    );
    let snap = snapshot(root)?;
    let fingerprint = source_hash(root, &snap)?;
    let meta = root.join(".slash");
    let binding = json_file(&meta.join("vault_binding.json"))
        .context("无法读取旧团队绑定 vault_binding.json")?;
    let mut teams = Map::new();
    let mut bindings = Map::new();
    let personal = name(root)?.to_string();
    for b in binding["bindings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(&binding))
    {
        if b["mode"] == "personal" {
            continue;
        }
        ensure!(b["mode"] == "team", "Invalid binding mode");
        let key = text(b, "teamVaultId")?;
        uuid::Uuid::parse_str(key)?;
        let title = format!("{}-{}", text(b, "teamVaultName")?, text(b, "username")?);
        ensure!(
            portable(&title)
                && !title.eq_ignore_ascii_case(&personal)
                && !bindings
                    .keys()
                    .any(|s: &String| s.eq_ignore_ascii_case(&title)),
            "Invalid or duplicate team vault name"
        );
        let address = text(b, "serverUrl")?.trim_end_matches('/');
        let parsed = reqwest::Url::parse(address)?;
        ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none(),
            "Invalid legacy server address"
        );
        text(b, "userId")?;
        teams.insert(key.to_string(), title.clone());
        bindings.insert(title,json!({"serverUrl":address,"userId":b["userId"],"teamVaultId":key,"teamVaultName":b["teamVaultName"],"username":b["username"]}));
    }
    ensure!(!bindings.is_empty(), "Missing team binding");
    let mut rules = Vec::new();
    let mut file_ids: Map<Vec<(String, String, bool)>> = Map::new();
    for (file, field) in [
        ("team_directory_mappings.json", "directories"),
        ("team_file_mappings.json", "files"),
        ("team_path_mappings.json", "paths"),
    ] {
        let p = meta.join(file);
        if !p.try_exists()? {
            continue;
        }
        let result = (|| -> Result<()> {
            let data = json_file(&p)?;
            let groups = if field == "paths" && data.get("teams").is_none() {
                json!({text(&data,"vault_id")?:data["mappings"]})
            } else {
                data["teams"].clone()
            };
            for (team, group) in object(&groups)? {
                let title = teams.get(team).context("Missing matching team binding")?;
                for (key, r) in object(if field == "paths" {
                    group
                } else {
                    &group[field]
                })? {
                    let (local, remote, active) = if field == "paths" {
                        (relative(&json!(key))?, relative(r)?, true)
                    } else {
                        (
                            relative(&r["local_path"])?,
                            relative(&r["remote_path"])?,
                            text(r, "status")? == "active",
                        )
                    };
                    if field == "files" {
                        ensure!(text(r, "file_id")? == key, "Inconsistent file mapping");
                        file_ids.entry(key.to_owned()).or_default().push((
                            title.clone(),
                            remote.clone(),
                            active,
                        ));
                    }
                    rules.push((local, remote, title.clone(), field == "files", active));
                }
            }
            Ok(())
        })();
        result.with_context(|| format!("无法读取 {file}"))?;
    }
    let mut items = Vec::new();
    let mut assets: Map<BTreeSet<String>> = Map::new();
    for (p, h) in &snap {
        if p == ".slash" || (p.starts_with(".slash/") && !p.starts_with(".slash/assets/")) {
            continue;
        }
        if h.is_some()
            && crate::commands::assets::system_metadata(p.rsplit('/').next().unwrap_or(p))
        {
            continue;
        }
        if recycled(p) {
            items.push(Item {
                path: p.clone(),
                hash: h.clone(),
                targets: vec![(personal.clone(), p.clone())],
            });
            continue;
        }
        if p.split('/').any(|c| c.starts_with('.')) && !p.starts_with(".slash/assets/") {
            items.push(Item {
                path: p.clone(),
                hash: h.clone(),
                targets: vec![],
            });
            continue;
        }
        let mut matches: Vec<_> = rules
            .iter()
            .filter(|(local, _, _, exact, _)| {
                p == local || !exact && p.strip_prefix(local).is_some_and(|s| s.starts_with('/'))
            })
            .collect();
        matches.sort_by_key(|(local, _, _, exact, _)| (local.len(), *exact));
        let mut targets = vec![(personal.clone(), p.clone())];
        if let Some((local, remote, title, exact, active)) = matches.last().copied() {
            if !active {
                targets.clear()
            } else if matches
                .iter()
                .filter(|r| r.0.len() == local.len() && r.3 == *exact)
                .all(|r| r.2 == *title && r.1 == *remote && r.4)
            {
                targets = vec![(title.clone(), format!("{remote}{}", &p[local.len()..]))];
            }
        }
        if h.is_some() && p.to_lowercase().ends_with(".md") {
            let body = fs::read_to_string(root.join(p))?;
            if let Some(mapped) =
                crate::commands::sync::helpers::extract_slash_id_str(body.as_bytes())
                    .and_then(|id| file_ids.get(&id))
            {
                if mapped.iter().any(|(_, _, active)| !*active) {
                    targets.clear();
                } else if mapped.len() == 1 {
                    let (team, dest, _) = &mapped[0];
                    if matches.is_empty() || targets.first().is_some_and(|(t, _)| t == team) {
                        targets = vec![(team.clone(), dest.clone())];
                    } else {
                        targets = vec![(personal.clone(), p.clone())];
                    }
                } else {
                    targets = vec![(personal.clone(), p.clone())];
                }
            }
            for a in crate::commands::assets::extract_asset_refs_public(&body) {
                let a = a.replace('\\', "/");
                let a = a.trim_start_matches("../").trim_start_matches("./");
                if (a.starts_with("assets/") || a.starts_with(".slash/assets/"))
                    && snap.contains_key(a)
                {
                    assets
                        .entry(a.into())
                        .or_default()
                        .extend(targets.iter().map(|x| x.0.clone()));
                }
            }
            // Legacy notes also link ordinary attachments with Markdown links.
            for reference in crate::commands::sync::helpers::extract_asset_refs(body.as_bytes())
                .unwrap_or_default()
            {
                for candidate in [
                    reference.relative_path.clone(),
                    format!(".slash/{}", reference.relative_path),
                ] {
                    if snap.contains_key(&candidate) {
                        assets
                            .entry(candidate)
                            .or_default()
                            .extend(targets.iter().map(|x| x.0.clone()));
                    }
                }
            }
        }
        items.push(Item {
            path: p.clone(),
            hash: h.clone(),
            targets,
        });
    }
    for item in &mut items {
        if recycled(&item.path) {
            continue;
        }
        if let Some(owners) = assets.get(&item.path) {
            item.targets = owners
                .iter()
                .map(|n| (n.clone(), item.path.clone()))
                .collect();
        }
    }
    Ok(Plan {
        source: root.into(),
        physical: directory_key(root)?,
        bindings,
        items,
        fingerprint,
    })
}
fn roots(p: &Plan) -> Result<Vec<String>> {
    let mut names = vec![name(&p.source)?.to_owned()];
    names.extend(p.bindings.keys().cloned());
    ensure!(names.iter().all(|n| portable(n)), "Invalid destination");
    Ok(names)
}
fn stage(j: &Journal, dir: &Path) -> Result<Map<String>> {
    let p = &j.plan;
    let mut identities = Map::new();
    let names = roots(p)?;
    #[cfg(target_os = "macos")]
    let free = {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let c = CString::new(dir.as_os_str().as_bytes())?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(c.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let stat = unsafe { stat.assume_init() };
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
    };
    #[cfg(windows)]
    let free = {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<_> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0;
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        available
    };
    #[cfg(any(target_os = "macos", windows))]
    {
        let mut bytes = 0u64;
        for i in &p.items {
            if i.hash.is_some() {
                bytes = bytes.saturating_add(
                    fs::metadata(p.source.join(&i.path))?
                        .len()
                        .saturating_mul(i.targets.len() as u64),
                );
            }
        }
        ensure!(free >= bytes, "本地空间不足，至少需要 {bytes} 字节");
    }

    let state = p.source.join(".slash/unified_sync_state.json");
    let old = if state.try_exists()? {
        json_file(&state)?
    } else {
        json!({})
    };
    for n in &names {
        let dest = dir.join(n);
        let meta = dest.join(".slash");
        fs::create_dir_all(&meta)?;
        let physical = directory_key(&dest)?;
        let uuid = uuid::Uuid::new_v4();
        identities.insert(n.clone(), physical.clone());
        let key = format!("{uuid}-{physical}");
        let record = if let Some(b) = p.bindings.get(n) {
            json!({"service":"slashServer","localVaultId":key,"userId":b["userId"],"vaultId":b["teamVaultId"],"teamName":b["teamVaultName"],"username":b["username"],"serverUrl":b["serverUrl"]})
        } else {
            persist(&meta.join("split-origin.json"), &json!({"batch":j.id}))?;
            json!({"service":"personalCloud","localVaultId":key})
        };
        let mut id = fs::File::create_new(meta.join("local-vault-id"))?;
        write!(id, "{uuid}|{physical}")?;
        id.sync_all()?;
        persist(&meta.join("sync-service.json"), &record)?;
        persist(
            &meta.join("split-vaults.json"),
            &json!({"batch":j.id,"siblings":names,"names":{},"offlineSource":name(&p.source)?}),
        )?;
        persist(
            &meta.join("migration.json"),
            &json!({"batch":j.id,"offlineSource":name(&p.source)?}),
        )?;
        let mut assets = Map::new();
        let mut baseline = Map::new();
        for it in &p.items {
            for (_, rel) in it.targets.iter().filter(|x| &x.0 == n) {
                ensure!(
                    !Path::new(rel).is_absolute()
                        && rel
                            .split('/')
                            .all(|s| s != ".." && s != "." && !s.is_empty())
                        && (!rel.starts_with(".slash/") || rel.starts_with(".slash/assets/")),
                    "Invalid destination {rel}"
                );
                let out = dest.join(rel);
                if let Some(hash) = &it.hash {
                    fs::create_dir_all(out.parent().unwrap())?;
                    let mut output = fs::File::create_new(&out)
                        .with_context(|| format!("目标文件冲突：{rel}"))?;
                    let mut input = fs::File::open(p.source.join(&it.path))?;
                    std::io::copy(&mut input, &mut output)?;
                    output.sync_all()?;
                    ensure!(digest(&out)? == *hash, "源文件发生变化：{}", it.path);
                    if p.bindings.contains_key(n) {
                        if rel.starts_with("assets/") || rel.starts_with(".slash/assets/") {
                            assets.insert(rel.clone(), hash);
                        }
                        let row = &old[&it.path];
                        if row["team_hash"].is_string() && row["local_snapshot"].is_string() {
                            if let Some(id) =
                                row["file_id"].as_str().map(String::from).or_else(|| {
                                    fs::read(&out).ok().and_then(|b| {
                                        crate::commands::sync::helpers::extract_slash_id_str(&b)
                                    })
                                })
                            {
                                baseline.insert(rel.clone(),json!({"team_hash":row["team_hash"],"local_snapshot":row["local_snapshot"],"file_id":id}));
                            }
                        }
                    }
                } else {
                    fs::create_dir_all(out)?;
                }
            }
        }
        if !assets.is_empty() {
            persist(&meta.join("split-assets.json"), &assets)?;
        }
        if !baseline.is_empty() {
            persist(&meta.join("org-sync-state.json"), &baseline)?;
        }
    }
    #[cfg(unix)]
    for entry in walkdir::WalkDir::new(dir).contents_first(true) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            sync_dir(entry.path())?;
        }
    }
    Ok(identities)
}
fn read_journal(dir: &Path, root: &Path) -> Result<Journal> {
    ensure!(
        fs::symlink_metadata(dir)?.is_dir(),
        "Invalid batch directory"
    );
    let j: Journal = serde_json::from_value(json_file(&dir.join("journal.json"))?)?;
    ensure!(
        j.plan.source == root && batch(root)? == dir,
        "Migration identity mismatch"
    );
    uuid::Uuid::parse_str(&j.id)?;
    roots(&j.plan)?;
    if let Some(stage) = &j.stage {
        ensure!(
            stage.parent() == Some(dir) && name(stage)?.starts_with("stage-"),
            "Invalid stage"
        );
    }
    Ok(j)
}
fn tree_hash(root: &Path) -> Result<String> {
    let mut files = snapshot(root)?;
    // Registration clears this transient fence one destination at a time.
    files.remove(".slash/migration.json");
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&files)?)))
}
fn source_hash(root: &Path, snap: &Map<Option<String>>) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(directory_key(root)?, snap))?)
    ))
}
fn check_source(p: &Plan, root: &Path) -> Result<()> {
    ensure!(
        directory_key(root)? == p.physical && source_hash(root, &snapshot(root)?)? == p.fingerprint,
        "旧仓库已变化，请重新核对"
    );
    Ok(())
}
fn advance(root: &Path, approved: &str) -> Result<Vec<PathBuf>> {
    advance_with(root, approved, |_| Ok(()))
}
fn advance_with(
    root: &Path,
    approved: &str,
    checkpoint: impl Fn(&str) -> Result<()>,
) -> Result<Vec<PathBuf>> {
    ensure!(
        root.is_absolute()
            && !archive_path(root)
            && !root
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
        "Invalid migration source"
    );
    let dir = batch(root)?;
    let journal = dir.join("journal.json");
    if !dir.try_exists()? {
        let scratch = tempfile::Builder::new()
            .prefix(PREFIX)
            .tempdir_in(root.parent().unwrap())?;
        ensure!(
            crate::vault_open::is_legacy_split(root)?,
            "不是待迁移的旧仓库"
        );
        let p = plan(root)?;
        ensure!(p.fingerprint == approved, "清单已变化，请重新打开仓库核对");
        for n in p.bindings.keys() {
            ensure!(!root.with_file_name(n).try_exists()?, "目标仓库已存在：{n}");
        }
        persist(
            &scratch.path().join("journal.json"),
            &Journal {
                plan: p,
                id: uuid::Uuid::new_v4().to_string(),
                stage: None,
                identities: Map::new(),
                staged_hashes: Map::new(),
                finished: false,
            },
        )?;
        publish(scratch.path(), &dir)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    lock.try_lock().context("另一个迁移正在运行")?;
    let mut j = read_journal(&dir, root)?;
    if !dir.join("original").try_exists()?
        && approved != j.plan.fingerprint
        && directory_key(root)? == j.plan.physical
    {
        let next = plan(root)?;
        ensure!(next.fingerprint == approved, "源数据已变化，请重新核对");
        j.plan = next;
        j.stage = None;
        j.identities.clear();
        j.staged_hashes.clear();
        persist(&journal, &j)?;
    }
    let destinations = roots(&j.plan)?
        .into_iter()
        .map(|n| root.with_file_name(n))
        .collect::<Vec<_>>();
    ensure!(j.plan.fingerprint == approved, "Migration batch changed");
    if j.finished {
        return Ok(destinations);
    }
    let backup = dir.join("original");
    if j.stage.is_none() {
        check_source(&j.plan, root)?;
        let tmp = tempfile::Builder::new().prefix("stage-").tempdir_in(&dir)?;
        j.identities = stage(&j, tmp.path())?;
        for dst in &destinations {
            let n = name(dst)?;
            j.staged_hashes
                .insert(n.into(), tree_hash(&tmp.path().join(n))?);
        }
        j.stage = Some(tmp.keep());
        persist(&journal, &j)?;
    }
    for dst in &destinations {
        let n = name(dst)?;
        let staged = j.stage.as_ref().unwrap().join(n);
        let location = if staged.try_exists()? {
            staged.as_path()
        } else {
            dst.as_path()
        };
        ensure!(
            j.identities.get(n) == Some(&directory_key(location)?)
                && j.staged_hashes.get(n) == Some(&tree_hash(location)?),
            "暂存或目标仓库发生变化：{n}"
        );
    }
    if !backup.try_exists()? {
        for dst in &destinations[1..] {
            ensure!(!dst.try_exists()?, "目标仓库已存在：{}", dst.display());
        }
        check_source(&j.plan, root)?;
        publish(root, &backup)?;
        checkpoint("archived")?;
    }
    check_source(&j.plan, &backup)?;
    for dst in &destinations {
        let n = name(dst)?;
        let staged = j.stage.as_ref().unwrap().join(n);
        if staged.try_exists()? {
            ensure!(
                j.identities.get(n) == Some(&directory_key(&staged)?),
                "Stage identity changed"
            );
            publish(&staged, dst)?;
            checkpoint("published")?;
        }
        ensure!(
            j.identities.get(n) == Some(&directory_key(dst)?),
            "目标目录身份不匹配"
        );
    }
    j.finished = true;
    persist(&journal, &j)?;
    Ok(destinations)
}
fn archive_path(root: &Path) -> bool {
    root.ancestors().any(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREFIX))
    })
}
fn sibling_source(root: &Path) -> Result<Option<PathBuf>> {
    let receipt = root.join(".slash/split-vaults.json");
    if !receipt.try_exists()? {
        return Ok(None);
    }
    let value = json_file(&receipt)?;
    let Some(n) = value["offlineSource"].as_str() else {
        return Ok(None);
    };
    ensure!(portable(n), "Invalid source name in receipt");
    let source = root.with_file_name(n);
    Ok((source != root).then_some(source))
}
pub fn reserved(root: &Path) -> std::io::Result<bool> {
    if archive_path(root) {
        return Ok(true);
    }
    if root.parent().is_none() || root.file_name().is_none() {
        return Ok(false);
    }
    let dir = batch(root).map_err(std::io::Error::other)?;
    if dir.try_exists()? {
        let receipt = dir.join("registered");
        if !receipt.try_exists()? {
            return Ok(true);
        }
        let record = json_file(&receipt).map_err(std::io::Error::other)?;
        if record["identities"]
            .get(name(root).map_err(std::io::Error::other)?)
            .and_then(Value::as_str)
            != Some(directory_key(root)?.as_str())
        {
            return Err(std::io::Error::other("当前仓库与已完成的迁移批次不一致"));
        }
    }
    if let Some(source) = sibling_source(root).map_err(std::io::Error::other)? {
        let origin = batch(&source).map_err(std::io::Error::other)?;
        if origin.try_exists()? && !origin.join("registered").try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}
#[tauri::command]
pub fn offline_split_registered(path: String, fingerprint: String) -> Result<(), String> {
    (|| -> Result<()> {
        let root = Path::new(&path);
        let dir = batch(root)?;
        let j = read_journal(&dir, root)?;
        ensure!(
            j.finished && j.plan.fingerprint == fingerprint,
            "Migration incomplete"
        );
        let file = fs::OpenOptions::new().write(true).open(dir.join("lock"))?;
        file.try_lock().context("另一个迁移正在运行")?;
        if dir.join("registered").try_exists()? {
            return Ok(());
        }
        for (n, id) in &j.identities {
            ensure!(
                j.staged_hashes.get(n) == Some(&tree_hash(&root.with_file_name(n))?),
                "登记前目标内容发生变化：{n}"
            );
            ensure!(
                &directory_key(&root.with_file_name(n))? == id,
                "Destination changed"
            );
        }
        for n in roots(&j.plan)? {
            let marker = root.with_file_name(n).join(".slash/migration.json");
            if marker.try_exists()? {
                ensure!(
                    json_file(&marker)?["batch"] == j.id,
                    "Migration marker changed"
                );
                fs::remove_file(&marker)?;
                sync_dir(marker.parent().unwrap())?;
            }
        }
        persist(
            &dir.join("registered"),
            &json!({"batch":j.id,"identities":j.identities}),
        )?;
        Ok(())
    })()
    .map_err(|e| format!("{e:#}"))
}
fn inspect(root: &Path) -> Result<Option<Value>> {
    ensure!(
        root.is_absolute()
            && !root
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
        "Invalid vault path"
    );
    if root.ancestors().any(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREFIX))
    }) {
        bail!("这是迁移备份。请从库列表打开已拆分的仓库。")
    }
    let dir = batch(root)?;
    if !dir.try_exists()? {
        if let Some(source) = sibling_source(root)? {
            if batch(&source)?.try_exists()? && !batch(&source)?.join("registered").try_exists()? {
                let j = read_journal(&batch(&source)?, &source)?;
                ensure!(
                    j.identities.get(name(root)?) == Some(&directory_key(root)?),
                    "Split identity mismatch"
                );
                return inspect(&source);
            }
        }
    }
    let (p, resume) = if dir.try_exists()? {
        let j = read_journal(&dir, root)?;
        if j.finished
            && dir.join("registered").try_exists()?
            && !root.join(".slash/migration.json").try_exists()?
        {
            ensure!(
                j.identities.get(name(root)?) == Some(&directory_key(root)?),
                "仓库身份与已完成的迁移记录不一致"
            );
            return Ok(None);
        }
        if !dir.join("original").try_exists()? {
            ensure!(directory_key(root)? == j.plan.physical, "源目录身份已变化");
            let current = plan(root)?;
            if current.fingerprint != j.plan.fingerprint {
                (current, false)
            } else {
                (j.plan, true)
            }
        } else {
            (j.plan, true)
        }
    } else {
        if !crate::vault_open::is_legacy_split(root)? {
            return Ok(None);
        }
        (plan(root)?, false)
    };
    let original = dir.join("original");
    let accounts = personal_cleanup::accounts(if original.is_dir() { &original } else { root }, &p);
    let mut groups = Map::new();
    for n in roots(&p)? {
        groups.insert(n, Vec::new());
    }
    let mut archived = Vec::new();
    let mut recycled_files = 0;
    for it in &p.items {
        if recycled(&it.path) && !it.targets.is_empty() {
            recycled_files += usize::from(it.hash.is_some());
            continue;
        }
        if it.targets.is_empty() {
            archived.push(&it.path);
        }
        for (n, _) in &it.targets {
            groups
                .get_mut(n)
                .context("Unknown destination")?
                .push(&it.path);
        }
    }
    Ok(Some(
        json!({"source":root,"groups":groups,"cleanupAccounts":accounts,"archived":archived,"recycledFiles":recycled_files,"personal":name(root)?,"fingerprint":p.fingerprint,"resume":resume}),
    ))
}
#[tauri::command]
pub async fn offline_split_preview(path: String) -> Result<Option<Value>, String> {
    tokio::task::spawn_blocking(move || inspect(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}
#[tauri::command]
pub async fn offline_split_apply(
    path: String,
    fingerprint: String,
) -> Result<Vec<PathBuf>, String> {
    let _gate = crate::vault_open::WORK.write().await;
    tokio::task::spawn_blocking(move || advance(Path::new(&path), &fingerprint))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn legacy() -> Result<(tempfile::TempDir, PathBuf)> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Old");
        let m = root.join(".slash");
        fs::create_dir_all(&m)?;
        fs::create_dir_all(root.join("Shared/empty"))?;
        fs::create_dir_all(root.join("assets"))?;
        fs::write(root.join("assets/image.png"), b"image")?;
        fs::write(root.join("private.md"), b"personal")?;
        fs::write(
            root.join("Shared/offline.md"),
            b"[asset](/assets/image.png)",
        )?;
        fs::write(m.join("old-queue"), "pending")?;
        let id = uuid::Uuid::new_v4().to_string();
        persist(
            &m.join("vault_binding.json"),
            &json!({"bindings":[{"mode":"team","serverUrl":"http://127.0.0.1:1","userId":"alice-id","teamVaultId":id,"username":"alice","teamVaultName":"Design"}]}),
        )?;
        persist(
            &m.join("team_path_mappings.json"),
            &json!({"teams":{id:{"Shared":"Team"}}}),
        )?;
        Ok((temp, root))
    }
    #[tokio::test]
    #[ignore = "run via docs/qa/phase1-i/personal-cleanup.py with a disposable PostgreSQL server"]
    async fn offline_then_online_personal_cleanup() -> Result<()> {
        use personal_cleanup::*;
        let (_tmp, root) = legacy()?;
        let fixture = PathBuf::from(std::env::var("SLASH_CLEANUP_FIXTURE")?);
        let config = json_file(&fixture.join("fixture.json"))?;
        let address = text(&config, "address")?.to_owned();
        let binding_path = root.join(".slash/vault_binding.json");
        let mut binding = json_file(&binding_path)?;
        binding["bindings"][0]["teamVaultId"] = config["team"].clone();
        binding["bindings"][0]["serverUrl"] = config["address"].clone();
        binding["bindings"][0]["userId"] = config["owner"].clone();
        persist(&binding_path, &binding)?;
        persist(
            &root.join(".slash/team_path_mappings.json"),
            &json!({"teams":{text(&config,"team")?:{"Shared":"Team"}}}),
        )?;
        fs::write(root.join(".slash/sync_vault_id"), text(&config, "vault")?)?;
        fs::write(root.join("different.md"), b"local")?;
        fs::write(root.join("edited.md"), b"before")?;
        assert!(!legacy_cleanup_available(address.clone()).await);
        let preview = inspect(&root)?.unwrap();
        assert_eq!(preview["cleanupAccounts"].as_array().unwrap().len(), 1);
        let hash = text(&preview, "fingerprint")?;
        let dest = advance(&root, hash)?;
        assert!(legacy_cleanup_accounts(root.to_string_lossy().into())
            .unwrap()
            .is_empty());
        offline_split_registered(root.to_string_lossy().into(), hash.into()).unwrap();
        assert!(legacy_cleanup_accounts(dest[1].to_string_lossy().into())
            .unwrap()
            .is_empty());
        let account = legacy_cleanup_accounts(root.to_string_lossy().into())
            .unwrap()
            .pop()
            .unwrap();
        fs::write(root.join("edited.md"), b"after migration")?;
        fs::write(fixture.join("start-server"), b"ready")?;
        for _ in 0..100 {
            if legacy_cleanup_available(address.clone()).await {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(legacy_cleanup_available(address).await);
        let password = text(&config, "password")?.to_owned();
        assert!(legacy_cleanup_apply(
            root.to_string_lossy().into(),
            account.clone(),
            "wrong".into()
        )
        .await
        .is_err());
        for _ in 0..2 {
            let result = legacy_cleanup_apply(
                root.to_string_lossy().into(),
                account.clone(),
                password.clone(),
            )
            .await
            .map_err(anyhow::Error::msg)?;
            assert_eq!(result["removed"], 1);
            assert_eq!(result["retained"], 2);
        }
        assert_eq!(fs::read(root.join("private.md"))?, b"personal");
        assert!(dest[1].join("Team/offline.md").is_file());
        Ok(())
    }
    #[test]
    fn personal_trash_survives_split_and_manual_cleanup() -> Result<()> {
        let (_temp, root) = legacy()?;
        fs::create_dir_all(root.join(".trash/sub"))?;
        let image = ".trash/sub/removed.png";
        fs::write(root.join(image), b"removed")?;
        let metadata = [
            "Shared/.DS_Store",
            "Shared/THUMBS.DB",
            ".trash/sub/Desktop.INI",
        ];
        for path in metadata {
            fs::write(root.join(path), b"metadata")?;
        }
        let preview = inspect(&root)?.unwrap();
        assert_eq!(preview["recycledFiles"], 1);
        for path in metadata {
            assert!(!preview.to_string().contains(path));
        }
        let dest = advance(&root, preview["fingerprint"].as_str().unwrap())?;
        assert_eq!(fs::read(root.join(image))?, b"removed");
        assert!(!dest[1].join(".trash").exists());
        assert!(!dest[1].join("Team/THUMBS.DB").exists());
        let backup = batch(&root)?.join("original");
        let (count, bytes) = crate::commands::assets::empty_local_trash(&root)?;
        assert_eq!((count, bytes), (1, 7));
        assert!(!root.join(image).exists());
        assert_eq!(fs::read(backup.join(image))?, b"removed");
        for path in metadata {
            assert!(backup.join(path).is_file());
        }
        Ok(())
    }
    #[test]
    fn recover_at_each_publish_boundary() -> Result<()> {
        for pause in ["archived", "published", "registration"] {
            let (_temp, root) = legacy()?;
            let preview = inspect(&root)?.unwrap();
            let hash = preview["fingerprint"].as_str().unwrap();
            if pause != "registration" {
                assert!(advance_with(&root, hash, |step| {
                    ensure!(step != pause, "interrupted");
                    Ok(())
                })
                .is_err());
                assert_eq!(inspect(&root)?.unwrap()["resume"], true);
            }
            let dest = advance(&root, hash)?;
            assert_eq!(dest.len(), 2);
            let id = directory_key(&root)?;
            assert!(reserved(&root)?);
            assert_eq!(advance(&root, hash)?, dest);
            assert_eq!(directory_key(&root)?, id);
            offline_split_registered(root.to_str().unwrap().into(), hash.into()).unwrap();
            for vault in &dest {
                assert!(!crate::vault_open::migration_pending(vault)?);
                assert!(inspect(vault)?.is_none());
                assert!(!vault.join(".slash/old-queue").exists());
            }
            let backup = batch(&root)?.join("original");
            assert!(inspect(&backup).is_err());
            assert!(crate::vault_open::migration_pending(&backup)?);
            assert!(backup.join(".slash/old-queue").exists());
            assert!(root.join("private.md").is_file());
            assert!(!root.join("Shared/offline.md").exists());
            assert!(!root.join("assets/image.png").exists());
            assert!(dest[1].join("Team/empty").is_dir());
            assert!(dest[1].join("Team/offline.md").is_file());
            assert!(dest[1].join("assets/image.png").is_file());
        }
        Ok(())
    }
    #[test]
    fn process_exit_before_registration() -> Result<()> {
        const CHILD: &str = "SLASH_QA_OFFLINE_SPLIT_CHILD";
        if let Some(path) = std::env::var_os(CHILD) {
            let root = PathBuf::from(path);
            let p = plan(&root)?;
            advance(&root, &p.fingerprint)?;
            std::process::exit(42);
        }
        let (_tmp, root) = legacy()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "offline_split::tests::process_exit_before_registration",
            ])
            .env(CHILD, &root)
            .status()?;
        assert_eq!(status.code(), Some(42));
        let preview = inspect(&root)?.unwrap();
        assert_eq!(preview["resume"], true);
        let hash = preview["fingerprint"].as_str().unwrap();
        let dest = advance(&root, hash)?;
        assert_eq!(
            inspect(&dest[1])?.unwrap()["source"],
            root.to_str().unwrap()
        );
        offline_split_registered(root.to_str().unwrap().into(), hash.into()).unwrap();
        assert!(dest.iter().all(|p| inspect(p).unwrap().is_none()));
        Ok(())
    }
    #[test]
    fn stale_plan_and_occupied_target_are_read_only() -> Result<()> {
        let (_temp, root) = legacy()?;
        let p = plan(&root)?;
        fs::write(root.join("private.md"), "edited")?;
        assert!(advance(&root, &p.fingerprint).is_err());
        let p = plan(&root)?;
        fs::create_dir(root.with_file_name("Design-alice"))?;
        assert!(advance(&root, &p.fingerprint).is_err());
        assert!(!batch(&root)?.exists());
        fs::write(root.join(".slash/team_file_mappings.json"), "broken")?;
        assert!(inspect(&root)
            .unwrap_err()
            .to_string()
            .contains("team_file_mappings"));
        Ok(())
    }
}
