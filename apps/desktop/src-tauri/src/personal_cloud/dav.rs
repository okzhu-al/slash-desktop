use super::plan::{Tree, DIR};
use anyhow::{bail, ensure, Result};
use reqwest::{Client, Method, Response, StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

pub const MARKER: &str = ".slash-personal-vault.json";
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn valid(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|p| slash_sync_proto::valid_organization_component(p) && !p.starts_with('.'))
}
#[derive(Deserialize)]
struct Multi {
    #[serde(rename = "response", default)]
    rows: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    href: String,
    #[serde(default)]
    propstat: Vec<PropStat>,
}
#[derive(Deserialize)]
struct PropStat {
    status: String,
    prop: Prop,
}
#[derive(Deserialize)]
struct Prop {
    resourcetype: Option<Resource>,
    getetag: Option<String>,
}
#[derive(Deserialize)]
struct Resource {
    collection: Option<Empty>,
}
#[derive(Deserialize)]
struct Empty {}
pub struct Inventory {
    pub nested_vaults: std::collections::BTreeSet<String>,
    pub tree: Tree,
    pub tags: BTreeMap<String, String>,
    pub marker: Option<String>,
}
#[derive(Default, Clone, serde::Serialize, Deserialize)]
pub struct Conditions {
    pub by_move: bool,
    pub replace: bool,
    pub remove: bool,
}
pub struct Dav {
    client: Client,
    root: Url,
    user: String,
    secret: String,
}
impl Dav {
    pub fn new(folder: &str, user: &str, secret: &str) -> Result<Self> {
        ensure!(
            valid(folder) && !user.trim().is_empty() && !secret.is_empty(),
            "请输入测试账号、应用密码和有效的云端子目录"
        );
        let mut root = Url::parse("https://dav.jianguoyun.com/dav/")?;
        #[cfg(test)]
        super::integration::ENDPOINT.with(|endpoint| {
            if let Some(url) = endpoint.borrow().as_ref() {
                root = url.clone();
            }
        });
        root.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .extend(folder.split('/'))
            .push("");
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(90))
                .build()?,
            root,
            user: user.into(),
            secret: secret.into(),
        })
    }
    fn request(&self, method: &str, path: &str) -> Result<reqwest::RequestBuilder> {
        let mut url = self.root.clone();
        if !path.is_empty() {
            ensure!(path == MARKER || valid(path), "无效的远端路径");
            url.path_segments_mut()
                .unwrap()
                .pop_if_empty()
                .extend(path.split('/'));
        }
        Ok(self
            .client
            .request(Method::from_bytes(method.as_bytes())?, url)
            .basic_auth(&self.user, Some(&self.secret)))
    }
    #[cfg(test)]
    pub(super) async fn acceptance_preflight(&self) -> Result<()> {
        for (account_root, stage) in [(true, "WebDAV 账号认证"), (false, "测试父目录访问")]
        {
            let mut url = self.root.clone();
            if account_root {
                url.set_path("/dav/");
            }
            let response = self
                .client
                .request(Method::from_bytes(b"PROPFIND")?, url)
                .basic_auth(&self.user, Some(&self.secret))
                .header("Depth", "0")
                .header("Content-Type", "application/xml")
                .body(
                    r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#,
                )
                .send()
                .await?;
            ensure!(
                response.status() == StatusCode::MULTI_STATUS,
                "{stage} (PROPFIND) HTTP {}",
                response.status().as_u16()
            );
            let properties: Multi = quick_xml::de::from_str(&response.text().await?)?;
            ensure!(
                properties
                    .rows
                    .iter()
                    .any(|row| row.propstat.iter().any(|prop| prop
                        .status
                        .split_whitespace()
                        .nth(1)
                        == Some("200")
                        && prop
                            .prop
                            .resourcetype
                            .as_ref()
                            .is_some_and(|kind| kind.collection.is_some()))),
                "{stage} 未返回可访问的目录属性"
            );
        }
        Ok(())
    }
    async fn checked(r: Response) -> Result<Response> {
        if !r.status().is_success() {
            bail!(
                "坚果云 HTTP {}，请重新核对连接或远端版本",
                r.status().as_u16()
            );
        }
        Ok(r)
    }
    pub async fn read(&self, path: &str) -> Result<Vec<u8>> {
        Ok(Self::checked(self.request("GET", path)?.send().await?)
            .await?
            .bytes()
            .await?
            .to_vec())
    }
    pub async fn put(
        &self,
        path: &str,
        bytes: Vec<u8>,
        existing: Option<&String>,
        new: bool,
    ) -> Result<()> {
        let mut req = self.request("PUT", path)?;
        if new {
            req = req.header("If-None-Match", "*");
        } else {
            let tag = existing
                .filter(|t| t.starts_with('"') && t.ends_with('"'))
                .ok_or_else(|| anyhow::anyhow!("缺少强版本标识，已保留两端原件"))?;
            req = req.header("If-Match", tag);
        }
        Self::checked(req.body(bytes).send().await?).await?;
        Ok(())
    }
    async fn move_new(&self, source: &str, target: &str) -> Result<Response> {
        let destination = self.request("GET", target)?.build()?.url().clone();
        Ok(self
            .request("MOVE", source)?
            .header("Destination", destination.as_str())
            .header("Overwrite", "F")
            .send()
            .await?)
    }
    pub async fn create_file(&self, path: &str, bytes: Vec<u8>, by_move: bool) -> Result<()> {
        if !by_move {
            return self.put(path, bytes, None, true).await;
        }
        let tmp = format!("slash-dav-check-{}.tmp", uuid::Uuid::new_v4());
        self.put(&tmp, bytes, None, true).await?;
        let result = Self::checked(self.move_new(&tmp, path).await?).await;
        if result.is_err() {
            let _ = self.request("DELETE", &tmp)?.send().await;
        }
        result.map(|_| ())
    }
    pub async fn check_conditions(&self) -> Result<Conditions> {
        let tmp = format!("slash-dav-check-{}.tmp", uuid::Uuid::new_v4());
        let other = format!("slash-dav-check-{}.tmp", uuid::Uuid::new_v4());
        self.put(&tmp, b"original".to_vec(), None, true).await?;
        let result=async{
            let create=self.request("PUT",&tmp)?.header("If-None-Match","*").body("second").send().await?;
            ensure!(!matches!(create.status().as_u16(),401|429) && !create.status().is_server_error(),"条件新建探测 HTTP {}",create.status().as_u16());
            let by_move=create.status()!=StatusCode::PRECONDITION_FAILED;
            let baseline=self.read(&tmp).await?;
            if by_move{
                self.put(&other,b"move-test".to_vec(),None,true).await?;
                let refused=self.move_new(&other,&tmp).await?;
                ensure!(matches!(refused.status().as_u16(),409|412) && self.read(&tmp).await?==baseline,
                    "安全新建未通过：PUT If-None-Match HTTP {}，MOVE Overwrite:F HTTP {}。已保留用户文件",create.status().as_u16(),refused.status().as_u16());
                Self::checked(self.request("DELETE",&other)?.send().await?).await?;
                Self::checked(self.move_new(&tmp,&other).await?).await?;
                Self::checked(self.move_new(&other,&tmp).await?).await?;
                ensure!(self.read(&tmp).await?==baseline,"MOVE 新建测试内容不一致");
            }else{ensure!(baseline==b"original","条件新建返回 412 但改写了内容");}
            let update=self.request("PUT",&tmp)?.header("If-Match","\"invalid-version\"").body("replace-test").send().await?;
            ensure!(!matches!(update.status().as_u16(),401|429) && !update.status().is_server_error(),"条件更新探测 HTTP {}",update.status().as_u16());
            let replace=update.status()==StatusCode::PRECONDITION_FAILED && self.read(&tmp).await?==baseline;
            let delete=self.request("DELETE",&tmp)?.header("If-Match","\"invalid-version\"").send().await?;
            ensure!(!matches!(delete.status().as_u16(),401|429) && !delete.status().is_server_error(),"条件删除探测 HTTP {}",delete.status().as_u16());
            let remove=delete.status()==StatusCode::PRECONDITION_FAILED && self.request("GET",&tmp)?.send().await?.status().is_success();
            #[cfg(test)]
            println!("WebDAV 探测：条件新建 PUT {}，过期版本 PUT {}，过期版本 DELETE {}，使用 MOVE 新建 {by_move}",create.status().as_u16(),update.status().as_u16(),delete.status().as_u16());
            Ok(Conditions{by_move,replace,remove})
        }.await;
        for path in [&tmp, &other] {
            let r = self.request("DELETE", path)?.send().await?;
            ensure!(
                r.status().is_success() || r.status() == StatusCode::NOT_FOUND,
                "清理探测临时文件 HTTP {}",
                r.status().as_u16()
            );
        }
        result
    }
    pub async fn mkdir(&self, path: &str) -> Result<()> {
        Self::checked(self.request("MKCOL", path)?.send().await?).await?;
        Ok(())
    }
    pub async fn delete(&self, path: &str, tag: Option<&String>) -> Result<()> {
        let version = tag
            .filter(|t| t.starts_with('"') && t.ends_with('"'))
            .ok_or_else(|| anyhow::anyhow!("缺少强版本标识，暂停远端删除"))?;
        Self::checked(
            self.request("DELETE", path)?
                .header("If-Match", version)
                .send()
                .await?,
        )
        .await?;
        Ok(())
    }
    pub async fn inventory(&self) -> Result<Inventory> {
        self.inventory_cached(&BTreeMap::new()).await
    }
    pub async fn inventory_cached(
        &self,
        cache: &BTreeMap<String, (String, String)>,
    ) -> Result<Inventory> {
        let mut out = Inventory {
            nested_vaults: Default::default(),
            tree: Tree::new(),
            tags: BTreeMap::new(),
            marker: None,
        };
        let mut pending = VecDeque::from([String::new()]);
        'directories: while let Some(parent) = pending.pop_front() {
            // A marker on a later page protects every sibling, including earlier pages.
            let mut entries = Vec::new();
            let first = self.request("PROPFIND", &parent)?.build()?.url().clone();
            let mut page = Some(first.clone());
            let mut visited = std::collections::HashSet::new();
            let mut saw_parent = false;
            while let Some(url) = page.take() {
                ensure!(visited.insert(url.clone()), "分页游标重复，暂停同步");
                let res=self.client.request(Method::from_bytes(b"PROPFIND")?,url.clone()).basic_auth(&self.user,Some(&self.secret))
                   .header("Depth","1").header("Content-Type","application/xml")
                   .body(r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/></d:prop></d:propfind>"#).send().await?;
                if res.status() == StatusCode::UNAUTHORIZED {
                    // Check account-level authentication before blaming credentials for a directory denial.
                    let mut account_root = self.root.clone();
                    account_root.set_path("/dav/");
                    let check = self.client.request(Method::from_bytes(b"PROPFIND")?, account_root)
                        .basic_auth(&self.user, Some(&self.secret))
                        .header("Depth", "0")
                        .header("Content-Type", "application/xml")
                        .body(r#"<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#)
                        .send().await;
                    match check.as_ref().map(|response| response.status()) {
                        Ok(StatusCode::UNAUTHORIZED) => anyhow::bail!("坚果云 WebDAV 账号认证失败（HTTP 401）。请核对坚果云账号，并使用该账号为第三方应用生成的应用密码。"),
                        Ok(StatusCode::MULTI_STATUS) => anyhow::bail!("账号认证通过，但坚果云拒绝读取所选目录或其子目录（HTTP 401）。请核对目录相对路径和读取权限。"),
                        _ => anyhow::bail!("坚果云拒绝读取目录（HTTP 401），暂时无法确认账号认证状态。请稍后重试。"),
                    }
                }
                ensure!(
                    res.status() == StatusCode::MULTI_STATUS,
                    "目录读取失败 HTTP {}",
                    res.status().as_u16()
                );
                for header in res.headers().get_all("link") {
                    for link in header.to_str()?.split(',') {
                        let mut fields = link.split(';');
                        let target = fields.next().unwrap().trim();
                        if fields.any(|f| {
                            f.trim().trim_end_matches('"') == "rel=\"next" || f.trim() == "rel=next"
                        }) {
                            let target = target
                                .strip_prefix('<')
                                .and_then(|s| s.strip_suffix('>'))
                                .ok_or_else(|| anyhow::anyhow!("分页地址无效"))?;
                            let next = url.join(target)?;
                            ensure!(
                                next.origin() == first.origin()
                                    && next.path().trim_end_matches('/')
                                        == first.path().trim_end_matches('/')
                                    && next.username().is_empty()
                                    && next.password().is_none()
                                    && page.is_none(),
                                "分页地址超出目录"
                            );
                            page = Some(next);
                        }
                    }
                }
                let xml: Multi = quick_xml::de::from_str(&res.text().await?)?;
                ensure!(
                    !xml.rows.is_empty()
                        && (xml.rows.len() < 750 || page.is_some() || visited.len() > 1),
                    "目录可能被截断，暂停同步"
                );
                for row in xml.rows {
                    let url = self.root.join(&row.href)?;
                    ensure!(url.origin() == self.root.origin(), "远端返回无效目录地址");
                    let tail = url.path().trim_end_matches('/');
                    let base = self.root.path().trim_end_matches('/');
                    let rel = if tail == base {
                        String::new()
                    } else {
                        let raw = tail
                            .strip_prefix(&format!("{base}/"))
                            .ok_or_else(|| anyhow::anyhow!("目录超出选定范围"))?;
                        ensure!(!raw.to_ascii_lowercase().contains("%2f"), "目录名称无效");
                        urlencoding::decode(raw)?.into_owned()
                    };
                    let props = row
                        .propstat
                        .iter()
                        .filter(|s| s.status.split_whitespace().nth(1) == Some("200"))
                        .collect::<Vec<_>>();
                    let kind = props
                        .iter()
                        .find_map(|s| s.prop.resourcetype.as_ref())
                        .ok_or_else(|| anyhow::anyhow!("未取得完整的条目属性"))?;
                    if rel == parent {
                        ensure!(kind.collection.is_some(), "目标不是目录");
                        saw_parent = true;
                        continue;
                    }
                    ensure!(
                        rel.rsplit_once('/').map_or("", |v| v.0) == parent,
                        "远端目录层次无效"
                    );
                    if !parent.is_empty() && rel.rsplit('/').next() == Some(MARKER) {
                        out.tree.remove(&parent);
                        out.tags.remove(&parent);
                        out.nested_vaults.insert(parent);
                        continue 'directories;
                    }
                    let directory = kind.collection.is_some();
                    let tag = props.iter().find_map(|p| p.prop.getetag.clone());
                    entries.push((rel, directory, tag));
                }
            }
            for (rel, directory, tag) in entries {
                if rel
                    .strip_prefix("slash-dav-check-")
                    .and_then(|s| s.strip_suffix(".tmp"))
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                {
                    continue;
                }
                if rel == MARKER {
                    let data = self.read(MARKER).await?;
                    let v: serde_json::Value = serde_json::from_slice(&data)?;
                    ensure!(v["format"] == 1, "未知的云端库格式");
                    let id = v["id"].as_str().unwrap_or("");
                    uuid::Uuid::parse_str(id)?;
                    out.marker = Some(id.into());
                    continue;
                }
                if !valid(&rel) {
                    let reason = if rel.split('/').any(|part| part.starts_with('.')) {
                        "名称以点开头，属于隐藏或内部条目"
                    } else {
                        "名称不符合跨平台文件命名规则"
                    };
                    anyhow::bail!(
                        "云端目录无法同步条目「{}」：{}。请核对该条目或选择其他目录。",
                        rel.escape_debug(),
                        reason
                    );
                }
                ensure!(!out.tree.contains_key(&rel), "远端重复条目");
                let value = if directory {
                    pending.push_back(rel.clone());
                    DIR.into()
                } else if let Some((_, hash)) = cache
                    .get(&rel)
                    .filter(|(v, _)| v.starts_with('"') && Some(v) == tag.as_ref())
                {
                    hash.clone()
                } else {
                    ensure!(
                        super::eligible(&rel),
                        "远端含未识别文件，请先单独核对：{rel}"
                    );
                    hash(&self.read(&rel).await?)
                };
                if let Some(tag) = tag {
                    out.tags.insert(rel.clone(), tag);
                }
                out.tree.insert(rel, value);
            }
            ensure!(saw_parent, "目录清单缺少根条目");
        }
        Ok(out)
    }
}
