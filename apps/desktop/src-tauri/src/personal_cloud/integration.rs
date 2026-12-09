use super::*;
use std::{
    cell::RefCell,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};
thread_local! {
pub(super) static ENDPOINT: RefCell<Option<reqwest::Url>>=const{RefCell::new(None)};
static SECRETS:RefCell<BTreeMap<String,String>>=const{RefCell::new(BTreeMap::new())};
}
pub(super) struct Secret(String);
pub(super) fn credential(c: &Connection) -> Result<Secret> {
    Ok(Secret(c.generation.clone()))
}
impl Secret {
    pub(super) fn set_password(&self, p: &str) -> Result<()> {
        SECRETS.with(|s| s.borrow_mut().insert(self.0.clone(), p.into()));
        Ok(())
    }
    pub(super) fn get_password(&self) -> Result<String> {
        SECRETS.with(|s| {
            s.borrow()
                .get(&self.0)
                .cloned()
                .ok_or_else(|| anyhow!("missing credential"))
        })
    }
    pub(super) fn delete_credential(&self) -> Result<()> {
        SECRETS.with(|s| s.borrow_mut().remove(&self.0));
        Ok(())
    }
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn req(op: &str, user: &str, ticket: &str) -> Request {
    Request {
        op: op.into(),
        account: user.into(),
        password: "fixture".into(),
        folder: "Vault".into(),
        ticket: ticket.into(),
    }
}
async fn connect(root: &Path, user: &str) -> Result<String> {
    let preview = run(root, req("preview", user, "")).await?;
    let ticket = preview["ticket"].as_str().unwrap().to_owned();
    run(root, req("confirm", "", &ticket)).await?;
    Ok(ticket)
}
#[tokio::test]
async fn two_devices_and_account_switch() -> Result<()> {
    exercise_devices(false).await
}
#[tokio::test]
async fn two_devices_without_conditional_put_or_delete() -> Result<()> {
    exercise_devices(true).await
}
async fn exercise_devices(weak: bool) -> Result<()> {
    let env = tempfile::tempdir()?;
    let dir = env.path();
    for user in ["alice", "bob"] {
        fs::create_dir_all(dir.join(user).join("Vault"))?;
    }
    if weak {
        fs::write(dir.join("weak"), "")?;
    }
    let remote = dir.join("alice/Vault");
    fs::write(remote.join("note.md"), "initial")?;
    let mut child = Command::new("python3")
        .args([
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../docs/qa/phase1-f/dav-fixture.py"
            ),
            dir.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut port = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut port)?;
    let _server = Server(child);
    ENDPOINT.with(|s| {
        s.replace(Some(
            format!("http://127.0.0.1:{}/dav/", port.trim())
                .parse()
                .unwrap(),
        ))
    });
    let one = dir.join("device1");
    let two = dir.join("device2");
    for root in [&one, &two] {
        fs::create_dir_all(root.join(".slash"))?;
    }
    let mut wrong = req("preview", "alice", "");
    wrong.password = "invalid".into();
    assert!(run(&one, wrong).await.unwrap_err().to_string().contains("账号认证失败"));
    fs::write(dir.join("deny-folder"), "")?;
    assert!(run(&one, req("preview", "alice", "")).await.unwrap_err().to_string().contains("账号认证通过"));
    fs::remove_file(dir.join("deny-folder"))?;
    assert!(!load(&one)?.paused);
    fs::write(remote.join(".hidden"), "")?;
    let why = run(&one, req("preview", "alice", "")).await.unwrap_err().to_string();
    assert!(why.contains(".hidden") && why.contains("隐藏"));
    assert_eq!(summary(&load(&one)?)["switchingDirectory"], false);
    fs::remove_file(remote.join(".hidden"))?;

    let nested = "slash-f-51993ec0-91cd-4784-8a1d-7920f459b1fb";
    let sub = remote.join(nested);
    fs::create_dir(&sub)?;
    fs::write(sub.join(MARKER), r#"{"format":1,"id":"51993ec0-91cd-4784-8a1d-7920f459b1fb"}"#)?;
    fs::write(sub.join("private.md"), "independent")?;
    fs::write(sub.join(".private"), "hidden in child vault")?;
    fs::write(dir.join("nested-marker-last"), "")?;
    fs::create_dir(one.join(nested))?;
    assert!(run(&one, req("preview", "alice", "")).await.unwrap_err().to_string().contains("路径重叠"));
    fs::remove_dir(one.join(nested))?;
    let first = run(&one, req("preview", "alice", "")).await?;
    assert_eq!(first["nestedVaults"], json!([nested]));
    assert!(first["items"].as_object().unwrap().keys().all(|p| !p.starts_with(nested)));
    assert_eq!(first["items"]["note.md"], "download");
    assert!(!one.join("note.md").exists() && !remote.join(MARKER).exists());
    let a = first["ticket"].as_str().unwrap();
    run(&one, req("confirm", "", a)).await?;
    // A failed folder change can be cancelled without losing the original binding.
    let mut change = req("preview", "alice", "");
    change.folder = "missing-directory".into();
    assert!(run(&one, change).await.is_err());
    assert_eq!(summary(&load(&one)?)["switchingDirectory"], true);
    assert!(run(&one, req("sync", "", a)).await.is_err());
    run(&one, req("cancel", "", "")).await?;
    let restored = load(&one)?;
    assert!(!restored.paused);
    assert_eq!(restored.connection.as_ref().unwrap().generation, a);
    assert_eq!(summary(&restored)["switchingDirectory"], false);
    run(&one, req("sync", "", a)).await?;
    let b = connect(&two, "alice").await?;
    assert!(!one.join(nested).exists() && !two.join(nested).exists());
    assert_eq!(fs::read(sub.join("private.md"))?, b"independent");
    assert!(!fs::read_to_string(dir.join("trace"))?.contains("private.md"));
    fs::write(one.join("note.md"), "device one")?;
    fs::write(two.join("note.md"), "device two")?;
    run(&one, req("sync", "", a)).await?;
    let conflicts = run(&two, req("sync", "", &b)).await?;
    assert_eq!(conflicts["conflicts"][0], "note.md");
    assert_eq!(fs::read(two.join("note.md"))?, b"device two");
    if weak {
        assert_eq!(
            fs::read(remote.join(conflict_name("note.md", &dav::hash(b"device one"))))?,
            b"device one"
        );
        assert_eq!(
            fs::read(remote.join(conflict_name("note.md", &dav::hash(b"device two"))))?,
            b"device two"
        );
    } else {
        assert_eq!(
            fs::read(
                two.join(".slash/recovery/cloud-conflicts")
                    .join(&b)
                    .join(dav::hash(b"device one"))
                    .join("note.md")
            )?,
            b"device one"
        );
    }
    fs::write(dir.join("bob/Vault/note.md"), "another account")?;
    fs::remove_file(one.join("note.md"))?;
    let p = run(&one, req("preview", "bob", "")).await?;
    assert!(run(&one, req("sync", "", a)).await.is_err());
    run(&one, req("confirm", "", p["ticket"].as_str().unwrap())).await?;
    let trace = fs::read(dir.join("trace"))?;
    assert!(run(&one, req("sync", "", a)).await.is_err());
    assert_eq!(trace, fs::read(dir.join("trace"))?);
    assert_eq!(
        fs::read(remote.join("note.md"))?,
        if weak {
            &b"initial"[..]
        } else {
            &b"device one"[..]
        }
    );
    assert_eq!(fs::read(one.join("note.md"))?, b"another account");
    for i in 0..751 {
        fs::create_dir(remote.join(format!("empty-{i}")))?;
    }
    let d = Dav::new("Vault", "alice", "fixture")?;
    assert_eq!(
        d.inventory().await?.tree.len(),
        if weak { 754 } else { 752 }
    );
    fs::write(dir.join("broken-page"), "")?;
    assert!(run(&two, req("sync", "", &b)).await.is_err());
    assert_eq!(
        fs::read(remote.join("note.md"))?,
        if weak {
            &b"initial"[..]
        } else {
            &b"device one"[..]
        }
    );
    fs::remove_file(dir.join("broken-page"))?;
    fs::write(dir.join("limit"), "")?;
    assert!(run(&two, req("sync", "", &b)).await.is_err());
    let lines = fs::read(dir.join("trace"))?;
    assert!(run(&two, req("sync", "", &b)).await.is_err());
    assert_eq!(lines, fs::read(dir.join("trace"))?);
    fs::remove_file(dir.join("limit"))?;
    let current = load(&one)?.connection.unwrap().generation;
    fs::write(dir.join("revoke"), "")?;
    assert!(run(&one, req("sync", "", &current)).await.is_err());
    assert!(load(&one)?.paused);
    fs::write(one.join("local.md"), "offline after revocation")?;
    let lines = fs::read(dir.join("trace"))?;
    assert!(run(&one, req("sync", "", &current)).await.is_err());
    assert_eq!(lines, fs::read(dir.join("trace"))?);
    Ok(())
}

/// Called exclusively by real-accounts.py, with credentials passed over a local pipe.
#[tokio::test]
#[ignore = "requires user-operated Jianguoyun credentials"]
async fn real_account_acceptance() -> Result<()> {
    use anyhow::Context;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let credentials: Vec<(String, String, String)> = serde_json::from_str(&line)?;
    ensure!(
        credentials.len() == 1
            || (credentials.len() == 2
                && credentials[0].0.to_lowercase() != credentials[1].0.to_lowercase()),
        "请输入一个测试账号，换号验收需两个不同的账号"
    );
    let suffix = format!("slash-f-{}", uuid::Uuid::new_v4());
    let mut remotes = vec![];
    for (user, secret, parent) in &credentials {
        let parent_dav = Dav::new(parent, user, secret)?;
        parent_dav.acceptance_preflight().await?;
        parent_dav
            .mkdir(&suffix)
            .await
            .context("创建测试子目录 (MKCOL)")?;
        println!("已创建专用测试子目录：{suffix}");
        let folder = format!("{parent}/{suffix}");
        let d = Dav::new(&folder, user, secret)?;
        d.put("note.md", b"initial".to_vec(), None, true)
            .await
            .context("写入验收笔记 (PUT)")?;
        remotes.push((folder, d));
    }
    let dir = tempfile::tempdir()?;
    let one = dir.path().join("one");
    let two = dir.path().join("two");
    for path in [&one, &two] {
        fs::create_dir_all(path.join(".slash"))?;
    }
    let preview = |n: usize| Request {
        op: "preview".into(),
        account: credentials[n].0.clone(),
        password: credentials[n].1.clone(),
        folder: remotes[n].0.clone(),
        ticket: String::new(),
    };
    let p = run(&one, preview(0)).await?;
    assert_eq!(p["items"]["note.md"], "download");
    assert!(!one.join("note.md").exists() && remotes[0].1.inventory().await?.marker.is_none());
    let first = p["ticket"].as_str().unwrap();
    run(&one, req("confirm", "", first)).await?;
    let p2 = run(&two, preview(0)).await?;
    let second = p2["ticket"].as_str().unwrap();
    run(&two, req("confirm", "", second)).await?;
    fs::write(one.join("note.md"), b"mac-one")?;
    fs::write(two.join("note.md"), b"mac-two")?;
    fs::create_dir_all(one.join("assets"))?;
    fs::write(one.join("assets/test.bin"), [0, 1, 2, 255])?;
    run(&one, req("sync", "", first)).await?;
    let result = run(&two, req("sync", "", second)).await?;
    assert_eq!(result["conflicts"][0], "note.md");
    assert_eq!(fs::read(two.join("note.md"))?, b"mac-two");
    let first_version = remotes[0].1.read("note.md").await?;
    if first_version == b"initial" {
        for body in [b"mac-one", b"mac-two"] {
            assert_eq!(
                remotes[0]
                    .1
                    .read(&conflict_name("note.md", &dav::hash(body)))
                    .await?,
                body
            );
        }
        assert_eq!(
            fs::read(two.join(conflict_name("note.md", &dav::hash(b"mac-one"))))?,
            b"mac-one"
        );
        println!("保稿方式：保留云端原件并分别发布两份编辑副本");
    } else {
        assert_eq!(first_version, b"mac-one");
        assert_eq!(
            fs::read(
                two.join(".slash/recovery/cloud-conflicts")
                    .join(second)
                    .join(dav::hash(b"mac-one"))
                    .join("note.md")
            )?,
            b"mac-one"
        );
    }
    assert_eq!(fs::read(two.join("assets/test.bin"))?, [0, 1, 2, 255]);
    assert_eq!(remotes[0].1.read("note.md").await?, first_version);
    println!("PASS 真实非空目录只读预览、两端离线冲突保稿及附件同步");
    if credentials.len() == 1 {
        println!("待验：切换账号后旧任务被拒");
        return Ok(());
    }
    fs::remove_file(one.join("note.md"))?;
    let next = run(&one, preview(1)).await?;
    run(&one, req("confirm", "", next["ticket"].as_str().unwrap())).await?;
    ensure!(
        run(&one, req("sync", "", first)).await.is_err(),
        "旧代次未被拒绝"
    );
    assert_eq!(remotes[0].1.read("note.md").await?, first_version);
    assert_eq!(remotes[1].1.read("note.md").await?, b"initial");
    println!("PASS 真实非空目录只读预览、两端正文及附件、离线冲突保稿、换账号后旧任务被拒");
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated H migration fixture"]
async fn migrated_personal_vault() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var("SLASH_H_PERSONAL")?);
    let dir = std::path::PathBuf::from(std::env::var("SLASH_H_DAV")?);
    ensure!(root.join(".slash/split-origin.json").is_file(), "expected H fixture");
    let remote = dir.join("alice/Vault");
    fs::create_dir_all(&remote)?;
    fs::write(remote.join("old-team.md"), "mixed backup")?;
    let mut child = Command::new("python3").args([
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/qa/phase1-f/dav-fixture.py"),
        dir.to_str().unwrap(),
    ]).stdout(Stdio::piped()).spawn()?;
    let mut port = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut port)?;
    let _server = Server(child);
    ENDPOINT.with(|s| s.replace(Some(format!("http://127.0.0.1:{}/dav/", port.trim()).parse().unwrap())));
    assert!(connect(&root, "alice").await.is_err());
    assert!(!root.join("old-team.md").exists() && !remote.join(MARKER).exists());
    fs::remove_file(remote.join("old-team.md"))?;
    let generation = connect(&root, "alice").await?;
    run(&root, req("sync", "", &generation)).await?;
    assert_eq!(local_tree(&root)?,local_tree(&remote)?);
    assert!(remote.join("00_Inbox/私人.md").is_file());
    Ok(())
}

#[test]
fn recycled_attachments_and_system_metadata_stay_local() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::create_dir(root.join(".trash"))?;
    fs::create_dir(root.join("assets"))?;
    for path in [".trash/orphan.md", "assets/.DS_Store", "assets/THUMBS.db", "assets/Desktop.ini", "assets/keep.png"] {
        fs::write(root.join(path), b"content")?;
    }
    assert_eq!(local_tree(root)?.keys().cloned().collect::<Vec<_>>(), ["assets", "assets/keep.png"]);
    Ok(())
}
