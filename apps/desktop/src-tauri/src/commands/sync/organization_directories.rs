//! Materialize the server's authorized directory identities, including empty ones.
use slash_sync_proto::OrganizationDirectory;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn local(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.contains(['\\', ':'])
        || relative
            .split('/')
            .any(|p| !slash_sync_proto::valid_organization_component(p))
    {
        return Err("Invalid organization directory".into());
    }
    super::helpers::validate_path_in_vault(&root.join(relative), root)
}

// A separately granted child can survive revocation of its parent. Preserve
// that subtree and archive all other siblings, including pending local notes.
fn archive_revoked(
    root: &Path,
    relative: &str,
    recovery: &Path,
    kept: &[&str],
) -> Result<(), String> {
    if kept.contains(&relative) {
        return Ok(());
    }
    let src = local(root, relative)?;
    let prefix = format!("{relative}/");
    if kept.iter().any(|path| path.starts_with(&prefix)) {
        for entry in fs::read_dir(&src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "Invalid local filename")?;
            archive_revoked(root, &format!("{prefix}{name}"), recovery, kept)?;
        }
        return Ok(());
    }
    let dst = recovery.join(relative);
    super::helpers::validate_path_in_vault(&dst, root)?;
    fs::create_dir_all(dst.parent().unwrap())
        .and_then(|_| fs::rename(src, dst))
        .map_err(|e| e.to_string())
}

pub fn reconcile(root: &Path, dirs: &[OrganizationDirectory]) -> Result<bool, String> {
    let index = root.join(".slash/org-directory-identities.json");
    let previous: BTreeMap<String, String> = match fs::File::open(&index) {
        Ok(f) => {
            serde_json::from_reader(f).map_err(|e| format!("Directory identity index: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut next = BTreeMap::new();
    for dir in dirs {
        uuid::Uuid::parse_str(&dir.directory_id).map_err(|e| e.to_string())?;
        local(root, &dir.directory_path)?;
        next.insert(dir.directory_id.clone(), dir.directory_path.clone());
    }
    let mut changed = previous != next;
    let mut old: Vec<_> = previous.iter().collect();
    old.sort_by_key(|(_, p)| p.len());
    for (id, path) in old {
        let src = local(root, path)?;
        if next.get(id) == Some(path) || !src.exists() {
            continue;
        }
        if let Some(new) = next.get(id) {
            let dst = local(root, new)?;
            if dst.exists() {
                return Err(format!(
                    "Directory move conflicts with local content: {new}"
                ));
            }
            fs::create_dir_all(dst.parent().unwrap())
                .and_then(|_| fs::rename(&src, &dst))
                .map_err(|e| e.to_string())?;
        } else {
            let recovery = root
                .join(".slash/recovery")
                .join(uuid::Uuid::new_v4().to_string());
            let kept = next
                .values()
                .filter(|p| *p != path)
                .map(String::as_str)
                .collect::<Vec<_>>();
            archive_revoked(root, path, &recovery, &kept)?;
        }
    }
    for path in next.values() {
        let dst = local(root, path)?;
        if !dst.is_dir() {
            fs::create_dir_all(dst).map_err(|e| e.to_string())?;
            changed = true;
        }
    }
    if changed {
        let mut tmp =
            tempfile::NamedTempFile::new_in(index.parent().unwrap()).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut tmp, &next).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(index).map_err(|e| e.to_string())?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_revocation_protects_independently_granted_child() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join(".slash")).unwrap();
        let dir = |path: &str| OrganizationDirectory {
            directory_id: uuid::Uuid::new_v4().to_string(),
            directory_path: path.to_string(),
        };
        let parent = dir("projects/A");
        let child = dir("projects/A/branch/B");
        reconcile(root, &[parent, child.clone()]).unwrap();
        fs::write(root.join("projects/A/branch/draft.md"), "unsent").unwrap();
        fs::write(root.join("projects/A/branch/B/keep.md"), "granted").unwrap();
        reconcile(root, &[child]).unwrap();
        assert!(!root.join("projects/A/branch/draft.md").exists());
        assert!(root.join("projects/A/branch/B/keep.md").exists());
        let recovery = fs::read_dir(root.join(".slash/recovery"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            fs::read_to_string(recovery.join("projects/A/branch/draft.md")).unwrap(),
            "unsent"
        );
    }
}
