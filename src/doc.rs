use crate::util::AppResult;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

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

pub fn read_release_file(dir: &Path) -> AppResult<Option<String>> {
    let path = dir.join("RELEASE.md");
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&path)?;
    Ok(Some(content))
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

fn sanitize_owner_repo(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

pub fn extract_github_repo_from_text(doc: &str) -> Option<String> {
    // 从 RELEASE.md 中提取 GitHub 仓库地址，例如 https://github.com/owner/repo
    for token in doc.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| {
            !c.is_ascii_alphanumeric() && !matches!(c, '/' | '-' | '_' | '.' | '@' | ':')
        });
        let Some(rest) = cleaned.strip_prefix("https://github.com/") else {
            continue;
        };
        let rest = rest.trim_end_matches('/').trim_end_matches(".git");
        let mut parts = rest.split('/');
        let (Some(owner), Some(repo)) = (parts.next(), parts.next()) else {
            continue;
        };
        let owner = sanitize_owner_repo(owner);
        let repo = sanitize_owner_repo(repo);
        if !owner.is_empty() && !repo.is_empty() {
            return Some(format!("{owner}/{repo}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_header_project_works() {
        let doc = "项目标识：EG-xyz　适用版本：0.2.0\n";
        assert_eq!(parse_header_project(doc).as_deref(), Some("EG-xyz"));
    }

    #[test]
    fn extract_slug_stops_at_full_width_paren() {
        let doc = "仓库 https://github.com/owner/demo-cli（public，main）；全名 owner/demo-cli";
        assert_eq!(
            extract_github_repo_from_text(doc).as_deref(),
            Some("owner/demo-cli")
        );
    }
}
