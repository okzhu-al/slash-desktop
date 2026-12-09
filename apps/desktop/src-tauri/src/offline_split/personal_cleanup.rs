//! Use the completed split journal as the allowlist, including for older completed splits.
use super::*;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Account {
    address: String,
    username: String,
    owner: uuid::Uuid,
    vault: uuid::Uuid,
}

pub(super) fn accounts(original: &Path, plan: &Plan) -> Vec<Account> {
    let Ok(id) = fs::read_to_string(original.join(".slash/sync_vault_id")) else {
        return vec![];
    };
    let Ok(vault) = uuid::Uuid::parse_str(id.trim()) else {
        return vec![];
    };
    plan.bindings
        .values()
        .filter_map(|b| {
            if b["teamVaultId"].as_str()? == vault.to_string() {
                return None;
            }
            Some(Account {
                address: b["serverUrl"].as_str()?.into(),
                username: b["username"].as_str()?.into(),
                owner: uuid::Uuid::parse_str(b["userId"].as_str()?).ok()?,
                vault,
            })
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn completed(root: &Path) -> Result<Option<(Journal, Vec<Account>)>> {
    let dir = batch(root)?;
    if !dir.join("registered").try_exists()? {
        return Ok(None);
    }
    let j = read_journal(&dir, root)?;
    ensure!(
        j.finished && j.identities.get(name(root)?) == Some(&directory_key(root)?),
        "个人库身份已变化"
    );
    let accounts = accounts(&dir.join("original"), &j.plan);
    Ok(Some((j, accounts)))
}

#[tauri::command]
pub fn legacy_cleanup_accounts(path: String) -> Result<Vec<Account>, String> {
    completed(Path::new(&path))
        .map(|res| res.map(|x| x.1).unwrap_or_default())
        .map_err(|e| e.to_string())
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?)
}

#[tauri::command]
pub async fn legacy_cleanup_available(address: String) -> bool {
    async {
        let info: Value = client()?
            .get(format!("{address}/api/v2/server/info"))
            .timeout(Duration::from_secs(4))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok::<_, anyhow::Error>(info["personal_note_cleanup"] == true)
    }
    .await
    .unwrap_or(false)
}

#[derive(Clone, Serialize, Deserialize)]
struct Note {
    path: String,
    hash: String,
    clock: Option<i64>,
}

fn matches_local(root: &Path, note: &Note) -> bool {
    if !note
        .path
        .split('/')
        .all(|s| !s.starts_with('.') && slash_sync_proto::valid_organization_component(s))
    {
        return false;
    }
    let path = root.join(&note.path);
    path.canonicalize().is_ok_and(|canonical| canonical == path)
        && fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
        && digest(&path).is_ok_and(|h| h == note.hash)
}

#[derive(Deserialize)]
struct Outcome {
    matches: Vec<Note>,
    retained: usize,
    removed: usize,
}

async fn request(
    client: &reqwest::Client,
    a: &Account,
    password: &str,
    notes: &[Note],
    apply: bool,
) -> Result<Outcome> {
    let response = client.post(format!("{}/api/v2/server/personal-note-cleanup", a.address))
        .json(&json!({"owner":a.owner,"vault":a.vault,"password":password,"notes":notes,"apply":apply}))
        .send().await?;
    ensure!(
        response.status().is_success(),
        "个人库清理失败 HTTP {}，请核对原账号密码及 Server 版本",
        response.status().as_u16()
    );
    Ok(response.json().await?)
}

async fn run(root: &Path, account: Account, password: String) -> Result<Value> {
    let (j, allowed) = completed(root)?.context("本地分库尚未完成")?;
    ensure!(allowed.contains(&account), "原个人库账号不匹配");
    let canonical = root.canonicalize()?;
    let personal = name(root)?;
    let mut removed = 0;
    let mut local_skipped = 0;
    let mut server_skipped = 0;
    let client = client()?;
    let mut notes = Vec::new();
    for item in &j.plan.items {
        let Some(hash) = &item.hash else { continue };
        if !item.path.to_ascii_lowercase().ends_with(".md")
            || !item
                .targets
                .iter()
                .any(|(n, p)| n == personal && p == &item.path)
        {
            continue;
        }
        let note = Note {
            path: item.path.clone(),
            hash: hash.clone(),
            clock: None,
        };
        if matches_local(&canonical, &note) {
            notes.push(note);
        } else {
            local_skipped += 1;
        }
    }
    for chunk in notes.chunks(128) {
        let preview = request(&client, &account, &password, chunk, false).await?;
        server_skipped += preview.retained;
        let mut verified = Vec::new();
        for note in preview.matches {
            if chunk
                .iter()
                .any(|candidate| candidate.path == note.path && candidate.hash == note.hash)
                && note.clock.is_some()
                && matches_local(&canonical, &note)
            {
                verified.push(note);
            } else {
                local_skipped += 1;
            }
        }
        if !verified.is_empty() {
            let result = request(&client, &account, &password, &verified, true).await?;
            removed += result.removed;
            server_skipped += result.retained;
        }
    }
    Ok(json!({"removed":removed,"retained": local_skipped + server_skipped, "localSkipped":local_skipped, "serverSkipped":server_skipped}))
}

#[tauri::command]
pub async fn legacy_cleanup_apply(
    path: String,
    account: Account,
    password: String,
) -> Result<Value, String> {
    let _guard = crate::vault_open::WORK.read().await;
    run(Path::new(&path), account, password)
        .await
        .map_err(|e| format!("{e:#}"))
}
