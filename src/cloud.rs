use crate::doc::{
    load_local_config, parse_header_project, sha256_bytes, sha256_file, validate_webdav_config,
    WebDavConfig,
};
use crate::util::{AppError, AppResult};
use reqwest::blocking::{Client, Response};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootState {
    Owned,
    Empty,
    Missing,
    Occupied(String),
    Unconfigured,
    Invalid(String),
    Unreachable(String),
}

impl RootState {
    pub fn kind(&self) -> &'static str {
        match self {
            RootState::Owned => "owned",
            RootState::Empty => "empty",
            RootState::Missing => "missing",
            RootState::Occupied(_) => "occupied",
            RootState::Unconfigured => "unconfigured",
            RootState::Invalid(_) => "invalid",
            RootState::Unreachable(_) => "unreachable",
        }
    }

    pub fn detail(&self) -> Option<String> {
        match self {
            RootState::Occupied(s) | RootState::Invalid(s) | RootState::Unreachable(s) => {
                Some(s.clone())
            }
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        match self.detail() {
            Some(detail) => json!({"state": self.kind(), "detail": detail}),
            None => json!({"state": self.kind()}),
        }
    }
}

fn http_client() -> AppResult<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| AppError::exec(format!("HTTP 客户端初始化失败: {e}")))
}

fn build_url(base: &str, root: &str, extra: &[&str], trailing_slash: bool) -> AppResult<Url> {
    let mut url = Url::parse(base).map_err(|e| AppError::blocked(format!("WebDAV url 非法: {e}")))?;
    if !url.path().ends_with('/') {
        let mut path = url.path().to_string();
        path.push('/');
        url.set_path(&path);
    }
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| AppError::blocked("WebDAV url 不能作为 base".to_string()))?;
        for part in root.split('/').filter(|s| !s.is_empty()) {
            segments.push(part);
        }
        for part in extra {
            if !part.is_empty() {
                segments.push(part);
            }
        }
        if trailing_slash {
            segments.push("");
        }
    }
    Ok(url)
}

fn request_with_auth(
    client: &Client,
    method: Method,
    url: Url,
    cfg: &WebDavConfig,
) -> reqwest::blocking::RequestBuilder {
    client
        .request(method, url)
        .basic_auth(cfg.user.clone(), Some(cfg.password.clone()))
}

fn status_is_success(status: StatusCode) -> bool {
    status.is_success()
}

fn count_response_tags(body: &str) -> usize {
    let lower = body.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut count = 0usize;
    let needle = b"response";
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            // opening tag: previous '<' or ':' after '<', next '>' or whitespace
            let mut before_ok = false;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if bytes[j] == b'<' {
                    before_ok = true;
                    break;
                }
                if bytes[j] == b'>' {
                    break;
                }
                if !bytes[j].is_ascii_whitespace() && bytes[j] != b':' && !bytes[j].is_ascii_alphabetic() {
                    break;
                }
            }
            let after = bytes.get(i + needle.len()).copied().unwrap_or(b'>');
            let after_ok = after == b'>' || after.is_ascii_whitespace();
            if before_ok && after_ok {
                count += 1;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
    count
}

fn propfind_count(client: &Client, cfg: &WebDavConfig, extra: &[&str]) -> Result<Option<usize>, String> {
    let url = build_url(&cfg.url, &cfg.root, extra, true).map_err(|e| e.message)?;
    let method = Method::from_bytes(b"PROPFIND").map_err(|e| e.to_string())?;
    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/></d:prop></d:propfind>"#;
    let resp = request_with_auth(client, method, url, cfg)
        .header("Depth", "1")
        .header("Content-Type", "application/xml; charset=utf-8")
        .body(body)
        .send()
        .map_err(|e| format!("PROPFIND 请求失败: {}", sanitize_reqwest_error(&e)))?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Ok(None);
    }
    if status.as_u16() == 405 || status.as_u16() == 501 {
        return Err("WebDAV 服务不支持 PROPFIND".to_string());
    }
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()));
    }
    if !status_is_success(status) && status.as_u16() != 207 {
        return Err(format!("PROPFIND 返回 HTTP {}", status.as_u16()));
    }
    let text = resp.text().map_err(|e| format!("读取 PROPFIND 响应失败: {e}"))?;
    Ok(Some(count_response_tags(&text)))
}

fn sanitize_reqwest_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "请求超时".to_string()
    } else if err.is_connect() {
        "无法连接".to_string()
    } else {
        "网络请求异常".to_string()
    }
}

fn handle_get_response(resp: Response) -> Result<Option<Vec<u8>>, String> {
    let status = resp.status();
    if status.is_success() {
        let bytes = resp.bytes().map_err(|e| format!("读取响应失败: {e}"))?;
        Ok(Some(bytes.to_vec()))
    } else if status.as_u16() == 404 {
        Ok(None)
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        Err(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()))
    } else {
        Err(format!("WebDAV GET 返回 HTTP {}", status.as_u16()))
    }
}

pub fn verify_root(cfg: &WebDavConfig) -> RootState {
    if cfg.is_unconfigured() {
        return RootState::Unconfigured;
    }
    let errors = validate_webdav_config(cfg, None);
    if !errors.is_empty() {
        return RootState::Invalid(errors.join("; "));
    }
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return RootState::Unreachable(e.message),
    };
    let url = match build_url(&cfg.url, &cfg.root, &["RELEASE.md"], false) {
        Ok(u) => u,
        Err(e) => return RootState::Invalid(e.message),
    };
    let resp = match request_with_auth(&client, Method::GET, url, cfg)
        .header("Range", "bytes=0-4095")
        .send()
    {
        Ok(r) => r,
        Err(e) => return RootState::Unreachable(sanitize_reqwest_error(&e)),
    };
    let status = resp.status();
    if status.is_success() {
        let bytes = match resp.bytes() {
            Ok(b) => b,
            Err(_) => return RootState::Unreachable("读取云端 RELEASE.md 失败".to_string()),
        };
        let text = String::from_utf8_lossy(&bytes);
        return match parse_header_project(&text) {
            Some(project) if project == cfg.project => RootState::Owned,
            Some(_) => RootState::Occupied("云端 RELEASE.md 项目标识不匹配".to_string()),
            None => RootState::Occupied("云端 RELEASE.md 缺少项目标识".to_string()),
        };
    }
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return RootState::Unreachable(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()));
    }
    if status.as_u16() != 404 {
        return RootState::Unreachable(format!("WebDAV GET 返回 HTTP {}", status.as_u16()));
    }
    match propfind_count(&client, cfg, &[]) {
        Ok(None) => RootState::Missing,
        Ok(Some(count)) if count <= 1 => RootState::Empty,
        Ok(Some(_)) => RootState::Occupied("目录已有其它文件且无匹配 RELEASE.md".to_string()),
        Err(e) => RootState::Unreachable(e),
    }
}

fn mkcol(client: &Client, cfg: &WebDavConfig, url: Url) -> Result<bool, String> {
    let method = Method::from_bytes(b"MKCOL").map_err(|e| e.to_string())?;
    let resp = request_with_auth(client, method, url, cfg)
        .send()
        .map_err(|e| format!("MKCOL 请求失败: {}", sanitize_reqwest_error(&e)))?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 405 {
        Ok(true)
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        Err(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()))
    } else {
        Err(format!("MKCOL 返回 HTTP {}", status.as_u16()))
    }
}

fn ensure_root_collection(client: &Client, cfg: &WebDavConfig) -> Result<(), String> {
    let parts: Vec<&str> = cfg.root.split('/').filter(|s| !s.is_empty()).collect();
    for i in 1..=parts.len() {
        let prefix = parts[..i].join("/");
        let url = build_url(&cfg.url, &prefix, &[], true).map_err(|e| e.message)?;
        mkcol(client, cfg, url)?;
    }
    Ok(())
}

fn mkcol_subdir(client: &Client, cfg: &WebDavConfig, extra: &[&str]) -> Result<(), String> {
    let url = build_url(&cfg.url, &cfg.root, extra, true).map_err(|e| e.message)?;
    mkcol(client, cfg, url)?;
    Ok(())
}

fn put_bytes(
    client: &Client,
    cfg: &WebDavConfig,
    extra: &[&str],
    data: Vec<u8>,
) -> Result<(), String> {
    let url = build_url(&cfg.url, &cfg.root, extra, false).map_err(|e| e.message)?;
    let resp = request_with_auth(client, Method::PUT, url, cfg)
        .header("Content-Type", "application/octet-stream")
        .body(data)
        .send()
        .map_err(|e| format!("PUT 请求失败: {}", sanitize_reqwest_error(&e)))?;
    let status = resp.status();
    if status_is_success(status) {
        Ok(())
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        Err(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()))
    } else {
        Err(format!("PUT 返回 HTTP {}", status.as_u16()))
    }
}

fn get_bytes(client: &Client, cfg: &WebDavConfig, extra: &[&str]) -> Result<Vec<u8>, String> {
    let url = build_url(&cfg.url, &cfg.root, extra, false).map_err(|e| e.message)?;
    let resp = request_with_auth(client, Method::GET, url, cfg)
        .send()
        .map_err(|e| format!("GET 请求失败: {}", sanitize_reqwest_error(&e)))?;
    match handle_get_response(resp)? {
        Some(bytes) => Ok(bytes),
        None => Err("远端文件不存在".to_string()),
    }
}

fn delete_resource(client: &Client, cfg: &WebDavConfig, extra: &[&str]) -> Result<bool, String> {
    let url = build_url(&cfg.url, &cfg.root, extra, false).map_err(|e| e.message)?;
    let resp = request_with_auth(client, Method::DELETE, url, cfg)
        .send()
        .map_err(|e| format!("DELETE 请求失败: {}", sanitize_reqwest_error(&e)))?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 404 {
        Ok(true)
    } else if status.as_u16() == 401 || status.as_u16() == 403 {
        Err(format!("WebDAV 鉴权失败（HTTP {}）", status.as_u16()))
    } else {
        Err(format!("DELETE 返回 HTTP {}", status.as_u16()))
    }
}

pub fn sync_docs(dir: &Path) -> AppResult<Value> {
    let Some((_, cfg)) = load_local_config(dir)? else {
        return Err(AppError::blocked("缺少本地 RELEASE.md".to_string()));
    };
    if cfg.is_unconfigured() {
        return Err(AppError::blocked("缺少 WebDAV 配置，无法同步云端".to_string()));
    }
    let errors = validate_webdav_config(&cfg, parse_header_project(&fs::read_to_string(dir.join("RELEASE.md"))?).as_deref());
    if !errors.is_empty() {
        return Err(AppError::blocked(format!("WebDAV 配置非法: {}", errors.join("; "))));
    }
    let release_bytes = fs::read(dir.join("RELEASE.md"))?;
    let readme_path = dir.join("README.md");
    let readme_bytes = fs::read(&readme_path)
        .map_err(|_| AppError::blocked("缺少本地 README.md".to_string()))?;

    let state_before = verify_root(&cfg);
    let client = http_client()?;
    match &state_before {
        RootState::Owned => {}
        RootState::Empty | RootState::Missing => {
            ensure_root_collection(&client, &cfg)
                .map_err(|e| AppError::blocked(format!("创建私有云目录失败: {e}")))?;
        }
        RootState::Occupied(detail) => {
            return Err(AppError::blocked(format!("私有云 root 被占用: {detail}")));
        }
        RootState::Invalid(detail) => {
            return Err(AppError::blocked(format!("WebDAV 配置非法: {detail}")));
        }
        RootState::Unreachable(detail) => {
            return Err(AppError::blocked(format!("私有云不可达: {detail}")));
        }
        RootState::Unconfigured => {
            return Err(AppError::blocked("缺少 WebDAV 配置，无法同步云端".to_string()));
        }
    }

    put_bytes(&client, &cfg, &["RELEASE.md"], release_bytes.clone())
        .map_err(|e| AppError::blocked(format!("上传 RELEASE.md 失败: {e}")))?;
    put_bytes(&client, &cfg, &["README.md"], readme_bytes.clone())
        .map_err(|e| AppError::blocked(format!("上传 README.md 失败: {e}")))?;

    let remote_release = get_bytes(&client, &cfg, &["RELEASE.md"])
        .map_err(|e| AppError::blocked(format!("回读 RELEASE.md 失败: {e}")))?;
    if remote_release != release_bytes {
        return Err(AppError::blocked("RELEASE.md 回读内容不一致".to_string()));
    }
    let remote_readme = get_bytes(&client, &cfg, &["README.md"])
        .map_err(|e| AppError::blocked(format!("回读 README.md 失败: {e}")))?;
    if remote_readme != readme_bytes {
        return Err(AppError::blocked("README.md 回读内容不一致".to_string()));
    }

    Ok(json!({
        "ok": true,
        "root_state_before": state_before.to_json(),
        "files": [
            {"name": "RELEASE.md", "size": release_bytes.len(), "sha256": sha256_bytes(&release_bytes)},
            {"name": "README.md", "size": readme_bytes.len(), "sha256": sha256_bytes(&readme_bytes)}
        ]
    }))
}

#[derive(Debug, Clone)]
struct ReleaseFile {
    name: String,
    path: PathBuf,
    sha256: String,
    size: u64,
}

fn parse_checksum_file(path: &Path) -> AppResult<BTreeMap<String, String>> {
    let content = fs::read_to_string(path)?;
    let mut map = BTreeMap::new();
    for (idx, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            return Err(AppError::blocked(format!("校验单第 {} 行为空", idx + 1)));
        }
        let Some((hash, name)) = line.split_once("  ") else {
            return Err(AppError::blocked(format!("校验单第 {} 行格式错误", idx + 1)));
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(AppError::blocked(format!("校验单第 {} 行 SHA-256 非法", idx + 1)));
        }
        if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            return Err(AppError::blocked(format!("校验单第 {} 行文件名非法", idx + 1)));
        }
        if map.insert(name.to_string(), hash.to_ascii_lowercase()).is_some() {
            return Err(AppError::blocked(format!("校验单文件名重复: {name}")));
        }
    }
    Ok(map)
}

fn verify_release_dir(
    version: &str,
    from: &Path,
) -> AppResult<(Vec<ReleaseFile>, PathBuf)> {
    if !from.is_dir() {
        return Err(AppError::blocked(format!("发布目录不存在: {}", from.display())));
    }
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let p = entry.path();
        if p.is_dir() {
            return Err(AppError::blocked("发布目录内不允许子目录".to_string()));
        }
        files.push(p);
    }
    let checksum_suffix = format!("-SHA256SUMS-v{version}.txt");
    let checksum_files: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.ends_with(&checksum_suffix))
                .unwrap_or(false)
        })
        .collect();
    if checksum_files.len() != 1 {
        return Err(AppError::blocked(format!(
            "发布目录必须有且只有 1 个 *{checksum_suffix}，实际 {} 个",
            checksum_files.len()
        )));
    }
    let checksum_path = checksum_files[0].clone();
    let checksum_name = checksum_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let checksums = parse_checksum_file(&checksum_path)?;
    let mut release_files = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| AppError::blocked("文件名不是 UTF-8".to_string()))?
            .to_string();
        if name == checksum_name {
            continue;
        }
        if name == "RELEASE.md" || name == ".egr-cloud.json" {
            return Err(AppError::blocked(format!("发布目录含禁止文件: {name}")));
        }
        let expected = checksums
            .get(&name)
            .ok_or_else(|| AppError::blocked(format!("校验单未覆盖文件: {name}")))?;
        let actual = sha256_file(path)?;
        if &actual != expected {
            return Err(AppError::blocked(format!("校验单哈希不匹配: {name}")));
        }
        let size = fs::metadata(path)?.len();
        release_files.push(ReleaseFile {
            name,
            path: path.clone(),
            sha256: actual,
            size,
        });
    }
    if checksums.len() != release_files.len() {
        for name in checksums.keys() {
            if !release_files.iter().any(|f| &f.name == name) {
                return Err(AppError::blocked(format!("校验单引用了不存在的文件: {name}")));
            }
        }
    }
    // 校验单必须最后生成且不覆盖自身
    if checksums.contains_key(&checksum_name) {
        return Err(AppError::blocked("校验单不应包含自身".to_string()));
    }
    release_files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((release_files, checksum_path))
}

pub fn upload_version(dir: &Path, version: &str, from: &Path) -> AppResult<Value> {
    if version.trim().is_empty() || version.contains('/') || version.contains('\\') {
        return Err(AppError::blocked("version 非法".to_string()));
    }
    let Some((_, cfg)) = load_local_config(dir)? else {
        return Err(AppError::blocked("缺少本地 RELEASE.md".to_string()));
    };
    if cfg.is_unconfigured() {
        return Err(AppError::blocked("缺少 WebDAV 配置".to_string()));
    }
    let state = verify_root(&cfg);
    if state != RootState::Owned {
        return Err(AppError::blocked(format!(
            "私有云 root 未通过归属校验: {}",
            state.detail().unwrap_or_else(|| state.kind().to_string())
        )));
    }
    let (mut release_files, checksum_path) = verify_release_dir(version, from)?;
    let checksum_name = checksum_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let client = http_client()?;
    mkcol_subdir(&client, &cfg, &["versions"])
        .map_err(|e| AppError::blocked(format!("创建 versions 目录失败: {e}")))?;
    mkcol_subdir(&client, &cfg, &["versions", version])
        .map_err(|e| AppError::blocked(format!("创建版本目录失败: {e}")))?;

    let mut uploaded = Vec::new();
    let mut ordered: Vec<&ReleaseFile> = release_files.iter().collect();
    ordered.sort_by(|a, b| a.name.cmp(&b.name));
    for file in ordered {
        let data = fs::read(&file.path)?;
        put_bytes(
            &client,
            &cfg,
            &["versions", version, file.name.as_str()],
            data,
        )
        .map_err(|e| AppError::blocked(format!("上传 {} 失败: {e}", file.name)))?;
        let remote = get_bytes(&client, &cfg, &["versions", version, file.name.as_str()])
            .map_err(|e| AppError::blocked(format!("回读 {} 失败: {e}", file.name)))?;
        if sha256_bytes(&remote) != file.sha256 {
            return Err(AppError::blocked(format!("{} 回读哈希不一致", file.name)));
        }
        uploaded.push(json!({"name": file.name, "size": file.size, "sha256": file.sha256}));
    }
    let checksum_data = fs::read(&checksum_path)?;
    let checksum_size = checksum_data.len();
    let checksum_sha = sha256_bytes(&checksum_data);
    put_bytes(
        &client,
        &cfg,
        &["versions", version, checksum_name.as_str()],
        checksum_data,
    )
    .map_err(|e| AppError::blocked(format!("上传校验单失败: {e}")))?;
    let remote_checksum = get_bytes(&client, &cfg, &["versions", version, checksum_name.as_str()])
        .map_err(|e| AppError::blocked(format!("回读校验单失败: {e}")))?;
    if remote_checksum != fs::read(&checksum_path)? {
        return Err(AppError::blocked("校验单回读内容不一致".to_string()));
    }

    let expected_count = release_files.len() + 1;
    let remote_count = propfind_count(&client, &cfg, &["versions", version])
        .map_err(|e| AppError::blocked(format!("核对远端版本目录失败: {e}")))?;
    if let Some(count) = remote_count {
        let children = count.saturating_sub(1);
        if children != expected_count {
            return Err(AppError::blocked(format!(
                "远端版本目录文件数不符: 期望 {expected_count}，实际 {children}"
            )));
        }
    }
    let _ = &mut release_files;
    Ok(json!({
        "ok": true,
        "version": version,
        "root": cfg.root,
        "files": uploaded,
        "checksum": {"name": checksum_name, "size": checksum_size, "sha256": checksum_sha},
        "total_files": expected_count
    }))
}

pub fn cleanup_legacy(dir: &Path, apply: bool) -> AppResult<Value> {
    let Some((_, cfg)) = load_local_config(dir)? else {
        return Err(AppError::blocked("缺少本地 RELEASE.md".to_string()));
    };
    let local_path = dir.join(".egr-cloud.json");
    let local_exists = local_path.exists();
    let mut cloud_exists = false;
    let mut cloud_detail = Value::Null;
    if !cfg.is_unconfigured() {
        let state = verify_root(&cfg);
        if state == RootState::Owned {
            let client = http_client()?;
            let resp = request_with_auth(
                &client,
                Method::GET,
                build_url(&cfg.url, &cfg.root, &[".egr-cloud.json"], false)?,
                &cfg,
            )
            .send()
            .map_err(|e| AppError::exec(format!("检查云端旧配置失败: {}", sanitize_reqwest_error(&e))))?;
            cloud_exists = resp.status().is_success();
            cloud_detail = state.to_json();
        } else {
            cloud_detail = state.to_json();
        }
    }
    let mut actions = Vec::new();
    if local_exists {
        actions.push("remove_local:.egr-cloud.json");
    }
    if cloud_exists {
        actions.push("delete_cloud:.egr-cloud.json");
    }
    let mut applied = false;
    if apply {
        if local_exists {
            fs::remove_file(&local_path)?;
        }
        if cloud_exists {
            let client = http_client()?;
            delete_resource(&client, &cfg, &[".egr-cloud.json"])
                .map_err(|e| AppError::blocked(format!("删除云端旧配置失败: {e}")))?;
        }
        applied = true;
    }
    Ok(json!({
        "ok": true,
        "apply": apply,
        "applied": applied,
        "local_exists": local_exists,
        "cloud_exists": cloud_exists,
        "cloud_state": cloud_detail,
        "actions": actions
    }))
}

pub fn status(dir: &Path) -> AppResult<(Value, i32)> {
    let Some((local_release, cfg)) = load_local_config(dir)? else {
        return Ok((
            json!({"ok": false, "state": "no_local_release"}),
            3,
        ));
    };
    if cfg.is_unconfigured() {
        return Ok((
            json!({"ok": false, "state": "unconfigured"}),
            3,
        ));
    }
    let state = verify_root(&cfg);
    if state != RootState::Owned {
        return Ok((
            json!({"ok": false, "state": state.kind(), "detail": state.detail()}),
            3,
        ));
    }
    let client = http_client()?;
    let remote_release = get_bytes(&client, &cfg, &["RELEASE.md"])
        .map_err(|e| AppError::blocked(format!("读取云端 RELEASE.md 失败: {e}")))?;
    let release_in_sync = remote_release == local_release.as_bytes();
    let local_readme = fs::read(dir.join("README.md")).ok();
    let mut readme_in_sync: Option<bool> = None;
    if let Some(lr) = &local_readme {
        if let Ok(rr) = get_bytes(&client, &cfg, &["README.md"]) {
            readme_in_sync = Some(&rr == lr);
        }
    }
    let in_sync = release_in_sync && readme_in_sync.unwrap_or(true);
    let code = if in_sync { 0 } else { 3 };
    Ok((
        json!({
            "ok": in_sync,
            "state": "owned",
            "release_in_sync": release_in_sync,
            "readme_in_sync": readme_in_sync,
            "release": {
                "local_size": local_release.len(),
                "remote_size": remote_release.len(),
                "local_sha256": sha256_bytes(local_release.as_bytes()),
                "remote_sha256": sha256_bytes(&remote_release)
            }
        }),
        code,
    ))
}

pub fn verify_root_command(dir: &Path) -> AppResult<(Value, i32)> {
    let Some((doc, cfg)) = load_local_config(dir)? else {
        return Ok((json!({"ok": false, "state": "no_local_release"}), 3));
    };
    let header = parse_header_project(&doc);
    let errors = validate_webdav_config(&cfg, header.as_deref());
    if !errors.is_empty() {
        return Ok((
            json!({"ok": false, "state": "invalid", "errors": errors}),
            3,
        ));
    }
    let state = verify_root(&cfg);
    let code = if matches!(state, RootState::Owned | RootState::Empty | RootState::Missing) {
        0
    } else {
        3
    };
    Ok((
        json!({
            "ok": code == 0,
            "state": state.kind(),
            "detail": state.detail(),
            "root": cfg.root,
            "project": cfg.project
        }),
        code,
    ))
}

pub fn legacy_config_from_file(dir: &Path) -> Option<WebDavConfig> {
    let path = dir.join(".egr-cloud.json");
    let text = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let obj = v.as_object()?;
    let get = |k: &str| obj.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let project = if get("project").is_empty() {
        // 占位，调用方会用 RELEASE 首部项目标识补齐
        "legacy".to_string()
    } else {
        get("project")
    };
    Some(WebDavConfig {
        project,
        url: get("url"),
        user: get("user"),
        password: get("password"),
        root: get("root"),
    })
}