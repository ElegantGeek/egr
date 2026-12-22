use crate::util::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebDavConfig {
    pub project: String,
    pub url: String,
    pub user: String,
    pub password: String,
    pub root: String,
}

impl WebDavConfig {
    pub fn unconfigured(project: &str) -> Self {
        Self {
            project: project.to_string(),
            url: String::new(),
            user: String::new(),
            password: String::new(),
            root: String::new(),
        }
    }

    pub fn is_unconfigured(&self) -> bool {
        self.url.trim().is_empty()
            && self.user.trim().is_empty()
            && self.password.trim().is_empty()
            && self.root.trim().is_empty()
    }

    pub fn secret_values(&self) -> Vec<(&'static str, String)> {
        let mut values = Vec::new();
        if !self.password.is_empty() {
            values.push(("password", self.password.clone()));
        }
        if !self.url.is_empty() {
            values.push(("url", self.url.clone()));
        }
        if !self.user.is_empty() {
            values.push(("user", self.user.clone()));
        }
        values
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex(&hasher.finalize())
}

pub fn sha256_file(path: &Path) -> AppResult<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

pub fn parse_header_project(doc: &str) -> Option<String> {
    for line in doc.lines().take(40) {
        let trimmed = line.trim().trim_start_matches('>').trim();
        let rest = if let Some(r) = trimmed.strip_prefix("项目标识：") {
            Some(r)
        } else if let Some(r) = trimmed.strip_prefix("项目标识:") {
            Some(r)
        } else {
            None
        };
        if let Some(rest) = rest {
            let value = rest.split_whitespace().next().unwrap_or("").trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn extract_json_blocks(doc: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in doc.lines() {
        let trimmed = line.trim();
        if current.is_none() {
            if trimmed.eq_ignore_ascii_case("```json") {
                current = Some(String::new());
            }
        } else if trimmed == "```" {
            blocks.push(current.take().unwrap_or_default());
        } else if let Some(block) = current.as_mut() {
            block.push_str(line);
            block.push('\n');
        }
    }
    blocks
}

pub fn parse_webdav_config_from_doc(doc: &str) -> Result<WebDavConfig, String> {
    let blocks = extract_json_blocks(doc);
    if blocks.is_empty() {
        return Err("未找到内嵌 WebDAV JSON 块".to_string());
    }
    if blocks.len() > 1 {
        return Err(format!("应只有 1 个内嵌 JSON 块，实际 {} 个", blocks.len()));
    }
    let value: serde_json::Value =
        serde_json::from_str(&blocks[0]).map_err(|e| format!("内嵌 JSON 无法解析: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "内嵌 JSON 必须是对象".to_string())?;
    let get = |key: &str| -> Result<String, String> {
        let v = obj.get(key).ok_or_else(|| format!("JSON 缺少字段 {key}"))?;
        v.as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| format!("JSON 字段 {key} 必须是字符串"))
    };
    Ok(WebDavConfig {
        project: get("project")?,
        url: get("url")?,
        user: get("user")?,
        password: get("password")?,
        root: get("root")?,
    })
}

pub fn validate_root(root: &str) -> Result<(), String> {
    if root.is_empty() {
        return Err("root 不能为空".to_string());
    }
    if root != root.trim() {
        return Err("root 不能带首尾空白".to_string());
    }
    if root.starts_with('/') || root.ends_with('/') {
        return Err("root 不能有首尾 /".to_string());
    }
    if root == "." || root == ".." || root == "/" {
        return Err("root 不能是 . / .. / /".to_string());
    }
    for segment in root.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err("root 含非法路径段".to_string());
        }
        if segment.contains('\\') || segment.chars().any(|c| c.is_control()) {
            return Err("root 含非法字符".to_string());
        }
    }
    Ok(())
}

pub fn validate_webdav_config(
    cfg: &WebDavConfig,
    header_project: Option<&str>,
) -> Vec<String> {
    let mut errors = Vec::new();
    if cfg.is_unconfigured() {
        if let Some(header) = header_project {
            if cfg.project != header {
                errors.push(format!(
                    "配置 project({}) 与首部项目标识({}) 不一致",
                    cfg.project, header
                ));
            }
        }
        return errors;
    }
    if cfg.project.trim().is_empty() {
        errors.push("配置 project 不能为空".to_string());
    }
    if let Some(header) = header_project {
        if cfg.project != header {
            errors.push(format!(
                "配置 project({}) 与首部项目标识({}) 不一致",
                cfg.project, header
            ));
        }
    }
    let missing: Vec<&str> = [
        ("url", cfg.url.as_str()),
        ("user", cfg.user.as_str()),
        ("password", cfg.password.as_str()),
        ("root", cfg.root.as_str()),
    ]
    .into_iter()
    .filter(|(_, v)| v.trim().is_empty())
    .map(|(k, _)| k)
    .collect();
    if !missing.is_empty() {
        errors.push(format!("WebDAV 配置缺少字段: {}", missing.join(", ")));
    }
    if !cfg.url.is_empty() {
        match url::Url::parse(&cfg.url) {
            Ok(u) if u.scheme() == "http" || u.scheme() == "https" => {}
            _ => errors.push("url 必须是 http/https WebDAV 地址".to_string()),
        }
    }
    if !cfg.root.is_empty() {
        if let Err(e) = validate_root(&cfg.root) {
            errors.push(format!("root 非法: {e}"));
        }
    }
    errors
}

pub fn read_release_file(dir: &Path) -> AppResult<Option<String>> {
    let path = dir.join("RELEASE.md");
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&path)?;
    Ok(Some(content))
}

pub fn load_local_config(dir: &Path) -> AppResult<Option<(String, WebDavConfig)>> {
    let Some(doc) = read_release_file(dir)? else {
        return Ok(None);
    };
    let cfg = parse_webdav_config_from_doc(&doc)
        .map_err(|e| AppError::blocked(format!("RELEASE.md 配置解析失败: {e}")))?;
    Ok(Some((doc, cfg)))
}

pub fn write_private_file(path: &Path, data: &[u8]) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(data)?;
        file.flush()?;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)?;
        file.write_all(data)?;
        file.flush()?;
    }
    Ok(())
}

pub fn write_normal_file(path: &Path, data: &[u8]) -> AppResult<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.flush()?;
    Ok(())
}

#[derive(Clone)]
pub struct SecretNeedle {
    pub label: String,
    pub bytes: Vec<u8>,
}

pub fn needles_from_config(cfg: &WebDavConfig) -> Vec<SecretNeedle> {
    cfg.secret_values()
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(label, v)| SecretNeedle {
            label: label.to_string(),
            bytes: v.into_bytes(),
        })
        .collect()
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return false;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn search_file_for_secrets(
    path: &Path,
    needles: &[SecretNeedle],
) -> AppResult<Vec<String>> {
    if needles.is_empty() {
        return Ok(Vec::new());
    }
    let max_len = needles.iter().map(|n| n.bytes.len()).max().unwrap_or(0);
    let mut file = File::open(path)?;
    let mut matched: Vec<String> = Vec::new();
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut chunk = carry.clone();
        chunk.extend_from_slice(&buf[..n]);
        for needle in needles {
            if !matched.contains(&needle.label) && contains_bytes(&chunk, &needle.bytes) {
                matched.push(needle.label.clone());
            }
        }
        if max_len > 1 && chunk.len() >= max_len - 1 {
            let keep = max_len - 1;
            carry = chunk[chunk.len() - keep..].to_vec();
        } else {
            carry = chunk;
        }
    }
    Ok(matched)
}

pub fn extract_github_repo_from_text(doc: &str) -> Option<String> {
    // 从 RELEASE.md 中提取 GitHub 仓库地址，例如 https://github.com/owner/repo
    for token in doc.split_whitespace() {
        let cleaned = token
            .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | '<' | '>' | '(' | ')' | ',' | ';'));
        if let Some(rest) = cleaned.strip_prefix("https://github.com/") {
            let rest = rest.trim_end_matches('/').trim_end_matches(".git");
            let mut parts = rest.split('/');
            if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) {
                if !owner.is_empty() && !repo.is_empty() {
                    return Some(format!("{owner}/{repo}"));
                }
            }
        }
    }
    None
}