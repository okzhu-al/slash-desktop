use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

/// A migration journal reserves the source until the migration commits or rolls back.
/// Its presence must block normal startup even after a partially written journal.
#[derive(Debug, PartialEq, Eq)]
enum OpenState { Ready, IdentityCheck, LegacyReview, TeamSplit, Reserved }

fn open_state(root: &Path) -> io::Result<OpenState> {
    use OpenState::*;
    if !root.is_absolute() || !fs::metadata(root)?.is_dir() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "Invalid vault directory"));
    }
    let config = root.join(".slash");
    match fs::symlink_metadata(&config) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Ready),
        Err(e) => return Err(e),
        Ok(info) if !info.is_dir() => return Err(io::Error::other("Invalid vault metadata directory")),
        _ => {}
    }
    let names: std::collections::HashSet<_> = fs::read_dir(&config)?
        .map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<_>>()?;
    if names.contains("migration-intent.json") || names.contains("migration.json") {return Ok(Reserved);}
    if names.contains("local-vault-id") {
        let file = config.join("local-vault-id");
        if !fs::symlink_metadata(&file)?.is_file() {return Ok(IdentityCheck);}
        let raw = fs::read_to_string(file)?;
        let Some((uuid, recorded, _)) = checked_identity(root, &raw, &directory_key(root)?)? else { return Ok(IdentityCheck); };
        if let Some(service) = read_metadata(root, "sync-service.json").map_err(io::Error::other)? {
            return Ok(if service["localVaultId"].as_str() == Some(&format!("{uuid}-{recorded}")) {Ready} else {IdentityCheck});
        }
    } else if names.contains("sync-service.json") {return Ok(IdentityCheck);}
    if names.iter().any(|n| n.starts_with("team_sync_") && n.ends_with(".json") ||
        matches!(n.as_str(),"team_directory_mappings.json" | "team_path_mappings.json" | "team_file_mappings.json")) {
        return Ok(TeamSplit);
    }
    if let Some(info) = read_metadata(root, "vault_binding.json").map_err(io::Error::other)? {
        let rows = info["bindings"].as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&info));
        if rows.iter().any(|b| b["mode"] == "team") {return Ok(TeamSplit);}
        if !rows.is_empty() && rows.iter().all(|b| b["mode"] == "personal") {
            let state = read_metadata(root, "unified_sync_state.json").map_err(io::Error::other)?;
            if state.as_ref().is_none_or(|v| v.as_object().is_some_and(|files| files.values().all(|f| f.is_object() && f["team_hash"].as_str().unwrap_or("").is_empty()))) {
                return Ok(Ready);
            }
        }
        return Ok(LegacyReview);
    }
    if names.contains("sync_state.json") || names.contains("unified_sync_state.json") || names.contains("sync_vault_id") {return Ok(LegacyReview);}
    Ok(Ready)
}

pub fn is_legacy_split(root: &Path) -> io::Result<bool> { Ok(open_state(root)? == OpenState::TeamSplit) }

pub fn migration_pending(root: &Path) -> io::Result<bool> {
    Ok(crate::offline_split::reserved(root)? || open_state(root)? != OpenState::Ready)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    identity_check: bool,
    legacy_review: bool,
    teams: Option<Vec<TeamMove>>,
    bindings: Vec<String>,
    draft_path: Option<String>,
    draft_body: Option<String>,
}

fn read_metadata(root: &Path, name: &str) -> Result<Option<serde_json::Value>, String> {
    let file = root.join(".slash").join(name);
    match fs::symlink_metadata(&file) {
        Ok(info) if info.is_file() => {
            let reader = fs::File::open(file).map_err(|e| e.to_string())?;
            serde_json::from_reader(reader)
                .map(Some)
                .map_err(|e| format!("{name}: {e}"))
        }
        Ok(_) => Err(format!("Invalid metadata file: {name}")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Expose only siblings with a reciprocal receipt from the same committed batch.
#[derive(serde::Serialize)]
pub struct SplitVaults {
    batch: String,
    siblings: Vec<String>,
    names: std::collections::BTreeMap<String, String>,
    ready: bool,
}

#[tauri::command]
pub fn split_vault_siblings(path: String) -> Result<Option<SplitVaults>, String> {
    let root = Path::new(&path);
    let Some(receipt) = read_metadata(root, "split-vaults.json")? else { return Ok(None); };
    let parent = root.parent().ok_or("Invalid split root")?;
    let batch = receipt["batch"].as_str().ok_or("Missing split batch")?;
    let siblings = receipt["siblings"].as_array().ok_or("Missing split roots")?;
    let mut result = Vec::new();
    for name in siblings {
        let name = name.as_str().ok_or("Invalid split root")?;
        if !slash_sync_proto::valid_organization_component(name) || name.contains('/') { continue; }
        let sibling = parent.join(name);
        if sibling == root || !fs::symlink_metadata(&sibling).is_ok_and(|s| s.is_dir())
            || !fs::symlink_metadata(sibling.join(".slash")).is_ok_and(|s| s.is_dir()) { continue; }
        if let Some(other) = read_metadata(&sibling, "split-vaults.json")? {
            if other["batch"].as_str() == Some(batch) && other == receipt {
                result.push(sibling.to_string_lossy().into_owned());
            }
        }
    }
    let ready = result.len() + 1 == siblings.len() && !result.is_empty()
        && result.iter().all(|p| matches!(migration_pending(Path::new(p)), Ok(false)));
    let names = serde_json::from_value(receipt["names"].clone()).unwrap_or_default();
    Ok(Some(SplitVaults { batch: batch.to_owned(), siblings: result, names, ready }))
}

#[derive(serde::Serialize)]
struct TeamMove {
    name: String,
    files: Vec<String>,
    shared: Vec<String>,
}

// Only H's accepted report for this exact source and batch can supply display names and files.
fn team_moves(root: &Path) -> Option<Vec<TeamMove>> {
    use sha2::{Digest, Sha256};
    let parent = root.parent()?;
    let batch = parent.parent()?;
    if parent.file_name()? != "vaults" || !batch.file_name()?.to_str()?.starts_with("slash-H-") {
        return None;
    }
    let read = |name: &str| {
        let path = batch.join(name);
        fs::symlink_metadata(&path).ok()?.is_file().then(|| fs::read(path).ok()).flatten()
    };
    let journal: serde_json::Value = serde_json::from_slice(&read("journal.json")?).ok()?;
    let bytes = read("preview.json")?;
    if journal["batch"].as_str()? != batch.file_name()?.to_str()? ||
        journal["previewSha256"].as_str()? != format!("{:x}", Sha256::digest(&bytes)) {
        return None;
    }
    let plan: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let roots = plan["targetRoots"].as_object()?;
    if plan["source"].as_str()? != root.to_str()? || roots.get("personal")?.as_str()? != root.to_str()? ||
        journal["roots"] != plan["targetRoots"] || !plan["issues"].as_array()?.is_empty() {
        return None;
    }
    let mut teams = Vec::new();
    for (id, target) in roots.iter().filter(|(id, _)| id.as_str() != "personal") {
        let target = Path::new(target.as_str()?);
        if target.parent()? != parent { return None; }
        let mut team = TeamMove {name:target.file_name()?.to_str()?.into(), files:Vec::new(), shared:Vec::new()};
        for row in plan["entries"].as_array()? {
            if row["kind"] != "file" || row["destinations"].get(id).is_none() {continue;}
            let path = row["path"].as_str()?.to_owned();
            match row["disposition"].as_str()? {
                "team" | "team-conflict" => team.files.push(path),
                "shared" => team.shared.push(path),
                _ => {}
            }
        }
        teams.push(team);
    }
    Some(teams)
}

pub fn inspect(root: &Path) -> Result<Inspection, String> {
    if !migration_pending(root).map_err(|e| e.to_string())? {
        return Err("Vault is not paused".into());
    }
    let teams = team_moves(root);
    let state = open_state(root).map_err(|e| e.to_string())?;
    let identity_check = state == OpenState::IdentityCheck;
    let legacy_review = state == OpenState::LegacyReview;
    let mut bindings = Vec::new();
    if let Some(info) = read_metadata(root, "vault_binding.json")? {
        let rows = info
            .get("bindings")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(&info));
        for row in rows {
            let fields: Vec<_> = ["mode", "teamVaultName", "username", "serverUrl"]
                .iter()
                .filter_map(|key| row.get(*key)?.as_str())
                .collect();
            if !fields.is_empty() {
                bindings.push(fields.join(" · "));
            }
        }
    }
    let intent = read_metadata(root, "migration-intent.json")?;
    let draft = intent.as_ref().and_then(|v| v.get("draft"));
    Ok(Inspection {
        identity_check,
        legacy_review,
        teams,
        bindings,
        draft_path: draft
            .and_then(|v| v.get("path")?.as_str())
            .map(String::from),
        draft_body: draft
            .and_then(|v| v.get("body")?.as_str())
            .map(String::from),
    })
}

/// Workers hold a shared lease through their final queue update. Opening a different
/// database or reserving the active source waits for every such lease to drain.
pub static WORK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

static QUIESCING: std::sync::Mutex<Option<(std::path::PathBuf, String)>> =
    std::sync::Mutex::new(None);

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingEdit {
    path: std::path::PathBuf,
    file_id: Option<String>,
    body: String,
    frontmatter: String,
}

pub fn begin_quiesce(root: &Path, draft: Option<PendingEdit>) -> Result<(), String> {
    writable(root)?;
    let mut active = QUIESCING.lock().unwrap();
    if active.is_some() {
        return Err("Another vault is entering migration".into());
    }
    if let Some(edit) = &draft {
        let file = edit.path.canonicalize().map_err(|e| e.to_string())?;
        if !file.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
            return Err("Edited note belongs to another vault".into());
        }
    }
    let directory_id = directory_key(root).map_err(|e| e.to_string())?;
    let dir = root.join(".slash");
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    serde_json::to_writer(
        tmp.as_file_mut(),
        &serde_json::json!({
            "version": 1, "state": "draining", "directoryId": directory_id, "draft": draft,
        }),
    )
    .map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist_noclobber(dir.join("migration-intent.json"))
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    fs::File::open(&dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    *active = Some((root.to_path_buf(), directory_id));
    Ok(())
}

pub fn finish_quiesce(root: &Path, commit: bool) -> Result<(), String> {
    let mut active = QUIESCING.lock().unwrap();
    let id = directory_key(root).map_err(|e| e.to_string())?;
    if !active
        .as_ref()
        .is_some_and(|(path, key)| path == root && key == &id)
    {
        return Err("Vault migration session changed".into());
    }
    if commit {
        reserve(root)?;
    }
    let dir = root.join(".slash");
    let intent = dir.join("migration-intent.json");
    if !commit
        && read_metadata(root, "migration-intent.json")?
            .and_then(|record| record.get("draft").cloned())
            .is_some_and(|draft| !draft.is_null())
    {
        // Saving the original note failed. Keep the captured edit even if the
        // user quits before fixing permissions and retrying.
        fs::rename(
            intent,
            dir.join(format!("migration-draft-{}.json", uuid::Uuid::new_v4())),
        )
        .map_err(|e| e.to_string())?;
    } else {
        fs::remove_file(intent).map_err(|e| e.to_string())?;
    }
    *active = None;
    Ok(())
}

pub fn writable(root: &Path) -> Result<(), String> {
    if QUIESCING
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(path, _)| path == root)
    {
        return Err("Vault is entering migration".into());
    }
    match migration_pending(root) {
        Ok(false) => Ok(()),
        Ok(true) => Err("Vault is paused for migration".into()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn active_root(db: &crate::state::DbStateWrapper) -> Result<std::path::PathBuf, String> {
    let root =
        db.0.vault_path
            .lock()
            .unwrap()
            .clone()
            .ok_or("No active vault")?;
    writable(&root)?;
    let id = directory_key(&root).map_err(|e| e.to_string())?;
    if db.1.lock().unwrap().as_ref() != Some(&id) {
        return Err("Active vault directory was replaced".into());
    }
    Ok(root)
}

pub fn reserve(root: &Path) -> Result<(), String> {
    use std::io::Write;
    let dir = root.join(".slash");
    let mut journal = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join("migration.json"))
        .map_err(|e| e.to_string())?;
    journal
        .write_all(b"{\"version\":1,\"state\":\"paused\"}\n")
        .and_then(|_| journal.sync_all())
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn directory_key(path: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok(format!("{:x}-{:x}", meta.dev(), meta.ino()))
}

#[cfg(target_os = "macos")]
pub fn directory_key(path: &Path) -> io::Result<String> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let dir = fs::File::open(path)?;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // Darwin returns a native u32 byte count followed by the requested 16-byte volume UUID.
    let mut reply = [0u8; 20];
    let result = unsafe {
        libc::fgetattrlist(
            dir.as_raw_fd(),
            (&mut attrs as *mut libc::attrlist).cast(),
            reply.as_mut_ptr().cast(),
            reply.len(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let volume = uuid::Uuid::from_slice(&reply[4..]).map_err(io::Error::other)?;
    if u32::from_ne_bytes(reply[..4].try_into().unwrap()) != 20 || volume.is_nil() {
        return Err(io::Error::other(
            "Volume does not provide a persistent UUID",
        ));
    }
    Ok(format!("vol-{volume}-{:x}", dir.metadata()?.ino()))
}

/// The middle field is the immutable session namespace, including for upgraded bindings.
/// A third field pins old macOS identities to a persistent volume after a verified open.
fn checked_identity<'a>(
    _root: &Path,
    raw: &'a str,
    current: &str,
) -> io::Result<Option<(&'a str, &'a str, bool)>> {
    let mut fields = raw.trim().split('|');
    let (Some(id), Some(key)) = (fields.next(), fields.next()) else {
        return Ok(None);
    };
    if uuid::Uuid::parse_str(id).is_err() {
        return Ok(None);
    }
    let stable = fields.next();
    if fields.next().is_some() {
        return Ok(None);
    }
    if stable.unwrap_or(key) == current {
        return Ok(Some((id, key, false)));
    }
    #[cfg(target_os = "macos")]
    if stable.is_none() && !key.starts_with("vol-") {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(_root)?;
        if key == format!("{:x}-{:x}", meta.dev(), meta.ino()) {
            return Ok(Some((id, key, true)));
        }
    }
    Ok(None)
}

#[cfg(windows)]
pub fn directory_key(path: &Path) -> io::Result<String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // The directory handle stays open until the initialized structure is read.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    Ok(format!(
        "{:x}-{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

pub fn session_key(path: &Path) -> Result<String, String> {
    use std::io::Write;
    writable(path)?;
    let physical = directory_key(path).map_err(|e| e.to_string())?;
    let config = path.join(".slash");
    fs::create_dir_all(&config).map_err(|e| e.to_string())?;
    let identity = config.join("local-vault-id");
    if !identity.try_exists().map_err(|e| e.to_string())? {
        let mut tmp = tempfile::NamedTempFile::new_in(&config).map_err(|e| e.to_string())?;
        write!(tmp, "{}|{physical}", uuid::Uuid::new_v4())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        if let Err(e) = tmp.persist_noclobber(&identity) {
            if e.error.kind() != ErrorKind::AlreadyExists {
                return Err(e.error.to_string());
            }
        }
    }
    let raw = fs::read_to_string(&identity).map_err(|e| e.to_string())?;
    let (id, key, upgrade) = checked_identity(path, &raw, &physical)
        .map_err(|e| e.to_string())?
        .ok_or("Vault directory identity changed")?;
    if upgrade {
        let mut tmp = tempfile::NamedTempFile::new_in(&config).map_err(|e| e.to_string())?;
        write!(tmp, "{id}|{key}|{physical}")
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        tmp.persist(&identity).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        fs::File::open(&config)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| e.to_string())?;
    }
    Ok(format!("{id}-{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_copy_and_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("甲/资料");
        let second = dir.path().join("乙/资料");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(second.join(".slash")).unwrap();
        let key = session_key(&first).unwrap();
        assert_ne!(key, session_key(&second).unwrap());
        fs::copy(
            first.join(".slash/local-vault-id"),
            second.join(".slash/local-vault-id"),
        )
        .unwrap();
        assert!(session_key(&second).is_err());
        let renamed = dir.path().join("改名后");
        fs::rename(first, &renamed).unwrap();
        assert_eq!(key, session_key(&renamed).unwrap());
    }

    #[test]
    fn scope_split_to_legacy_team_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("01_Projects")).unwrap();
        assert_eq!(open_state(root).unwrap(), OpenState::Ready);
        let key = session_key(root).unwrap();
        let config = root.join(".slash");
        let binding = config.join("vault_binding.json");
        fs::write(&binding, r#"{"bindings":[{"mode":"personal"}]}"#).unwrap();
        assert_eq!(open_state(root).unwrap(), OpenState::Ready);
        fs::write(&binding, r#"{"bindings":[{"mode":"team"}]}"#).unwrap();
        assert_eq!(open_state(root).unwrap(), OpenState::TeamSplit);
        fs::remove_file(binding).unwrap();
        let dynamic = config.join("team_sync_18518290-57f3-417e-a43d-22242752620e.json");
        fs::write(&dynamic, "{}").unwrap();
        assert_eq!(open_state(root).unwrap(), OpenState::TeamSplit);
        for service in ["slashServer", "personalCloud"] {
            fs::write(config.join("sync-service.json"), serde_json::json!({"service":service,"localVaultId":key}).to_string()).unwrap();
            assert_eq!(open_state(root).unwrap(), OpenState::Ready);
        }
        reserve(root).unwrap();
        assert_eq!(open_state(root).unwrap(), OpenState::Reserved);
    }

    #[test]
    fn identity_mismatch_does_not_list_top_level_folders_as_team_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        session_key(root).unwrap();
        fs::create_dir(root.join("00_Inbox")).unwrap();
        fs::write(root.join(".slash/local-vault-id"), "old|different").unwrap();
        let notice = inspect(root).unwrap();
        assert!(notice.identity_check);
        assert!(notice.teams.is_none());
    }

    #[test]
    fn display_only_manifest_files_for_each_team() {
        use serde_json::json;
        use sha2::{Digest, Sha256};
        let temp = tempfile::tempdir().unwrap();
        let batch = temp.path().join("slash-H-notice");
        let vaults = batch.join("vaults");
        let root = vaults.join("Personal");
        fs::create_dir_all(root.join(".slash")).unwrap();
        reserve(&root).unwrap();
        let roots = json!({"personal":root,"team":vaults.join("Design-alice")});
        let plan = json!({"source":root,"issues":[],"targetRoots":roots,"entries":[
            {"kind":"directory","destinations":{"team":"folder"},"path":"01_Projects","disposition":"team"},
            {"kind":"file","destinations":{"personal":"private"},"path":"private","disposition":"personal"},
            {"kind":"file","destinations":{"team":"note.md"},"path":"folder/note.md","disposition":"team"},
            {"kind":"file","destinations":{"team":"assets/a","personal":"assets/a"},"path":"assets/a","disposition":"shared"}]});
        let bytes = serde_json::to_vec(&plan).unwrap();
        fs::write(batch.join("preview.json"), &bytes).unwrap();
        fs::write(batch.join("journal.json"),json!({"batch":"slash-H-notice","roots":roots,"previewSha256":format!("{:x}",Sha256::digest(&bytes))}).to_string()).unwrap();
        let teams = inspect(&root).unwrap().teams.unwrap();
        assert_eq!(teams[0].name,"Design-alice");
        assert_eq!(teams[0].files,["folder/note.md"]);
        assert_eq!(teams[0].shared,["assets/a"]);
        fs::write(batch.join("preview.json"), "{}").unwrap();
        assert!(inspect(&root).unwrap().teams.is_none());
    }

    #[test]
    fn unmarked_legacy_source_stays_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".slash");
        fs::create_dir(&config).unwrap();
        fs::write(config.join("team_directory_mappings.json"), b"{}").unwrap();
        assert!(session_key(dir.path()).is_err());
        assert_eq!(fs::read_dir(config).unwrap().count(), 1);
    }

    #[test]
    fn replaced_root_cannot_commit_or_cancel_another_sources_intent() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let moved = dir.path().join("moved");
        fs::create_dir(&source).unwrap();
        session_key(&source).unwrap();
        begin_quiesce(&source, None).unwrap();
        fs::rename(&source, &moved).unwrap();
        fs::create_dir_all(source.join(".slash")).unwrap();
        assert!(finish_quiesce(&source, true).is_err());
        assert!(finish_quiesce(&source, false).is_err());
        assert_eq!(fs::read_dir(source.join(".slash")).unwrap().count(), 0);
        fs::remove_dir_all(&source).unwrap();
        fs::rename(moved, &source).unwrap();
        finish_quiesce(&source, false).unwrap();
        assert!(!migration_pending(&source).unwrap());
    }

    #[tokio::test]
    async fn pause_waits_for_work_before_blocking_later_readers() {
        let dir = tempfile::tempdir().unwrap();
        session_key(dir.path()).unwrap();
        let worker = WORK.read().await;
        let pause = WORK.write();
        tokio::pin!(pause);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut pause)
                .await
                .is_err()
        );
        let next = WORK.read();
        tokio::pin!(next);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut next)
                .await
                .is_err()
        );
        drop(worker);
        let exclusive = pause.await;
        reserve(dir.path()).unwrap();
        drop(exclusive);
        let _worker = next.await;
        assert!(writable(dir.path()).is_err());
        fs::write(dir.path().join(".slash/migration.json"), b"{").unwrap();
        assert!(session_key(dir.path()).is_err());
    }
}
