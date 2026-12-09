//! Read the destination recorded at migration commit. Legacy bindings are evidence only.
use crate::{state::DbStateWrapper, vault_open};
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    pub server_url: String,
    pub vault_id: String,
    pub user_id: String,
    pub username: String,
    pub team_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "service", rename_all = "camelCase")]
enum Service {
    PersonalCloud,
    OrganizationSetup,
    CloudSetup,
    Switching,
    SlashServer(Organization),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    local_vault_id: String,
    #[serde(flatten)]
    service: Service,
}

pub fn destination(root: &Path) -> Result<Option<Organization>, String> {
    vault_open::writable(root)?;
    let path = root.join(".slash/sync-service.json");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(info) if info.is_file() => {}
        _ => return Err("Invalid sync destination".into()),
    }
    let binding: Binding =
        serde_json::from_reader(fs::File::open(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if binding.local_vault_id != vault_open::session_key(root)? {
        return Err("Sync destination belongs to another vault".into());
    }
    match binding.service {
        Service::PersonalCloud
        | Service::OrganizationSetup
        | Service::CloudSetup
        | Service::Switching => Ok(None),
        Service::SlashServer(org) => {
            let url = reqwest::Url::parse(&org.server_url).map_err(|e| e.to_string())?;
            if !matches!(url.scheme(), "https" | "http")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || org.server_url.ends_with('/')
                || [&org.vault_id, &org.user_id, &org.username]
                    .iter()
                    .any(|v| v.is_empty())
            {
                return Err("Invalid organization destination".into());
            }
            Ok(Some(org))
        }
    }
}

pub fn organization(
    root: &Path,
    server: Option<&str>,
    vault: Option<&str>,
) -> Result<Organization, String> {
    let org = destination(root)?.ok_or("Slash Server is unavailable for this vault")?;
    if server.is_some_and(|s| s.trim_end_matches('/') != org.server_url)
        || vault.is_some_and(|v| v != org.vault_id)
    {
        return Err("Organization destination mismatch".into());
    }
    Ok(org)
}

pub fn authorize(
    db: &DbStateWrapper,
    server: Option<&str>,
    vault: Option<&str>,
) -> Result<Organization, String> {
    organization(&vault_open::active_root(db)?, server, vault)
}

#[tauri::command]
pub fn vault_sync_destination(path: String) -> Result<Option<Organization>, String> {
    destination(Path::new(&path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::sync::path_mapping::TeamPathMappingsFile;
    use serde_json::json;

    #[test]
    fn destination_is_pinned_to_directory_account_and_team() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let key = vault_open::session_key(root).unwrap();
        let file = root.join(".slash/sync-service.json");
        assert!(organization(root, None, None).is_err());
        fs::write(
            &file,
            json!({"service":"personalCloud","localVaultId":key}).to_string(),
        )
        .unwrap();
        assert!(organization(root, None, None).is_err());
        let mut binding = json!({"service":"slashServer","localVaultId":key,"serverUrl":"https://fixture.invalid","userId":"u","vaultId":"team","username":"alice","teamName":"Design"});
        fs::write(&file, binding.to_string()).unwrap();
        assert!(organization(root, Some("https://fixture.invalid"), Some("team")).is_ok());
        assert!(organization(root, Some("https://different.invalid"), None).is_err());
        assert!(organization(root, None, Some("other")).is_err());
        binding["localVaultId"] = json!("foreign");
        fs::write(&file, binding.to_string()).unwrap();
        assert!(destination(root).is_err());
    }

    #[test]
    fn c_era_identity_never_activates_mixed_sources_or_rewrites_evidence() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        vault_open::session_key(root).unwrap();
        let file = root.join(".slash/team_path_mappings.json");
        for raw in [
            r#"{"vault_id":"team","mappings":{"personal":"shared"}}"#,
            r#"{"teams":{"team":{"personal":"shared"}}}"#,
        ] {
            fs::write(&file, raw).unwrap();
            let modified = fs::metadata(&file).unwrap().modified().unwrap();
            assert!(vault_open::migration_pending(root).unwrap());
            assert!(organization(root, None, None).is_err());
            assert_eq!(
                TeamPathMappingsFile::read(&file).unwrap().teams["team"]["personal"],
                "shared"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), raw);
            assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), modified);
        }
    }
}

fn binding(root: &Path) -> Result<serde_json::Value, String> {
    let path = root.join(".slash/sync-service.json");
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(serde_json::Value::Null);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if value["localVaultId"].as_str() != Some(vault_open::session_key(root)?.as_str()) {
        return Err("仓库身份不匹配".into());
    }
    Ok(value)
}

fn mode(root: &Path, value: &serde_json::Value) -> Result<String, String> {
    Ok(match value["service"].as_str() {
        None if value.is_null() && root.join(".slash/organization-setup").exists() => {
            "organizationSetup"
        }
        None if value.is_null() => "unbound",
        Some("personalCloud")
            if value["provider"].is_null()
                && value["connection"].is_null()
                && value["pending"].is_null() =>
        {
            "cloudSetup"
        }
        Some(
            s
            @ ("organizationSetup" | "cloudSetup" | "personalCloud" | "slashServer" | "switching"),
        ) => s,
        _ => return Err("未知的同步方式".into()),
    }
    .into())
}

fn write_binding(root: &Path, value: &serde_json::Value) -> Result<(), String> {
    write_json(&root.join(".slash/sync-service.json"), value)
}

fn write_json(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    let parent = path.parent().ok_or("无效的设置目录")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut tmp, value).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn vault_sync_mode(path: String) -> Result<String, String> {
    let root = Path::new(&path);
    vault_open::writable(root)?;
    mode(root, &binding(root)?)
}

// A switching binding denies both transports until every previous baseline and job is retired.
#[tauri::command]
pub async fn choose_vault_service(
    db: tauri::State<'_, DbStateWrapper>,
    session: tauri::State<'_, crate::state::SessionStateWrapper>,
    path: String,
    expected: String,
    target: String,
) -> Result<String, String> {
    let _work = vault_open::WORK.write().await;
    let root = vault_open::active_root(&db)?;
    if root != Path::new(&path) {
        return Err("活动仓库已切换".into());
    }
    let previous = binding(&root)?;
    let current = mode(&root, &previous)?;
    if current != expected {
        return Err("同步方式已变化，请重新打开设置".into());
    }
    let id = vault_open::session_key(&root)?;
    let marker = if current == "switching" {
        previous
    } else {
        if !matches!(
            (current.as_str(), target.as_str()),
            ("unbound", "organizationSetup" | "cloudSetup")
                | ("organizationSetup" | "slashServer", "cloudSetup")
                | ("cloudSetup", "organizationSetup" | "personalCloud")
                | ("personalCloud", "organizationSetup")
        ) {
            return Err("无效的同步方式".into());
        }
        let generation = uuid::Uuid::new_v4().to_string();
        if !previous.is_null() {
            let archive = root.join(".slash/service-history").join(&generation);
            fs::create_dir_all(&archive).map_err(|e| e.to_string())?;
            write_json(&archive.join("binding.json"), &previous)?;
        }
        let marker = serde_json::json!({"localVaultId":id,"service":"switching","target":target,"generation":generation});
        write_binding(&root, &marker)?;
        marker
    };
    let next = marker["target"].as_str().ok_or("切换记录缺少目标")?;
    let generation =
        uuid::Uuid::parse_str(marker["generation"].as_str().ok_or("切换记录缺少版本")?)
            .map_err(|e| e.to_string())?;
    let meta = root.join(".slash");
    let archive = meta.join("service-history").join(generation.to_string());
    if archive
        .join("binding.json")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        let old = serde_json::from_slice(
            &fs::read(archive.join("binding.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        crate::personal_cloud::retire_credentials(&old);
    }
    for name in [
        "org-directory-identities.json",
        "org-file-index.json",
        "org-sync-state.json",
        "split-assets.json",
        "organization-setup",
    ] {
        let src = meta.join(name);
        if src.try_exists().map_err(|e| e.to_string())? {
            fs::create_dir_all(&archive).map_err(|e| e.to_string())?;
            fs::rename(src, archive.join(name)).map_err(|e| e.to_string())?;
        }
    }
    {
        let guard = db.0.connection.lock().map_err(|e| e.to_string())?;
        let conn = guard.as_ref().ok_or("仓库数据库未就绪")?;
        conn.execute("DELETE FROM transfer_queue", [])
            .map_err(|e| e.to_string())?;
    }
    *session.0.lock().map_err(|e| e.to_string())? = Default::default();
    let mut new = serde_json::json!({"localVaultId":id,"service":next});
    if next == "personalCloud" {
        new["provider"] = "jianguoyun".into();
    }
    write_binding(&root, &new)?;
    Ok(next.into())
}

fn check_setup(root: &Path) -> Result<(), String> {
    if mode(root, &binding(root)?)? != "organizationSetup" {
        return Err("请先选择 Slash Server 同步方式".into());
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
pub struct TeamChoice {
    id: String,
    name: String,
    space_type: String,
}

#[derive(Deserialize)]
struct SetupUser {
    id: String,
    username: String,
}
#[derive(Deserialize)]
pub struct CreateTeam {
    name: String,
    display_name: String,
    access_code: String,
}

#[derive(Deserialize)]
struct SetupLogin {
    joined_vault_id: Option<String>,
    user: SetupUser,
    access_token: String,
    refresh_token: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupResult {
    teams: Vec<TeamChoice>,
    session: Option<(Organization, String, String)>,
}

#[tauri::command]
pub async fn connect_organization_folder(
    db: tauri::State<'_, DbStateWrapper>,
    path: String,
    server_url: String,
    username: String,
    password: String,
    invite_code: Option<String>,
    team_id: Option<String>,
    creation: Option<CreateTeam>,
) -> Result<SetupResult, String> {
    let _work = crate::vault_open::WORK.write().await;
    let root = vault_open::active_root(&db)?;
    if root != Path::new(&path) {
        return Err("活动仓库已切换".into());
    }
    check_setup(&root)?;
    let base = server_url.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(base).map_err(|_| "请输入有效的服务器地址")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("请输入有效的服务器地址".into());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let login = if let Some(create) = creation {
        let response=client.post(format!("{base}/api/v2/team/create")).json(&serde_json::json!({"name":create.name,"display_name":create.display_name,"access_code":create.access_code,"username":username,"password":password})).send().await.map_err(|e|e.to_string())?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response
                .json::<serde_json::Value>()
                .await
                .unwrap_or_default();
            return Err(body["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| status.to_string()));
        }
        let result = response
            .json::<slash_sync_proto::TeamCreateResponse>()
            .await
            .map_err(|e| e.to_string())?;
        SetupLogin {
            user: SetupUser {
                id: result.user_id,
                username,
            },
            joined_vault_id: Some(result.vault_id),
            access_token: result.access_token,
            refresh_token: result.refresh_token,
        }
    } else {
        let response = client
        .post(format!("{base}/api/v2/auth/connect"))
        .json(
            &serde_json::json!({"username":username,"password":password,"invite_code":invite_code}),
        )
        .send()
        .await
        .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            let status = response.status();
            let details = response
                .json::<serde_json::Value>()
                .await
                .unwrap_or_default();
            return Err(details["error"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("登录失败 ({status})")));
        }
        response
            .json::<SetupLogin>()
            .await
            .map_err(|e| e.to_string())?
    };
    let teams: Vec<TeamChoice> = client
        .get(format!("{base}/api/v2/sync/vaults"))
        .bearer_auth(&login.access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let teams: Vec<_> = teams
        .into_iter()
        .filter(|t| t.space_type == "team")
        .collect();
    if teams.is_empty() {
        return Err("此账号尚未加入团队".into());
    }
    let selected = match login.joined_vault_id.or(team_id) {
        Some(id) => teams
            .iter()
            .find(|t| t.id == id)
            .ok_or("团队成员身份已变化")?,
        None if teams.len() == 1 => &teams[0],
        None => {
            return Ok(SetupResult {
                teams,
                session: None,
            })
        }
    };
    let org = Organization {
        generation: Some(uuid::Uuid::new_v4().to_string()),
        server_url: base.into(),
        vault_id: selected.id.clone(),
        team_name: selected.name.clone(),
        username: login.user.username,
        user_id: login.user.id,
    };
    if vault_open::active_root(&db)? != root {
        return Err("活动仓库已切换".into());
    }
    check_setup(&root)?;
    let mut binding = serde_json::to_value(&org).map_err(|e| e.to_string())?;
    binding["service"] = "slashServer".into();
    binding["localVaultId"] = vault_open::session_key(&root)?.into();
    write_binding(&root, &binding)?;
    Ok(SetupResult {
        teams,
        session: Some((org, login.access_token, login.refresh_token)),
    })
}
