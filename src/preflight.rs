use crate::cloud::{legacy_config_from_file, verify_root, RootState};
use crate::doc::{
    extract_github_repo_from_text, load_local_config, parse_header_project, read_release_file,
    validate_webdav_config, WebDavConfig,
};
use crate::util::{AppError, AppResult};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

fn run_output(cmd: &str, args: &[&str], dir: Option<&Path>) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args);
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn parse_github_slug(url: &str) -> Option<String> {
    let s = url.trim().trim_end_matches('/').trim_end_matches(".git");
    if let Some(rest) = s.strip_prefix("git@github.com:") {
        let mut it = rest.split('/');
        let owner = it.next()?;
        let repo = it.next()?;
        if owner.is_empty() || repo.is_empty() {
            None
        } else {
            Some(format!("{owner}/{repo}"))
        }
    } else if let Some(rest) = s.strip_prefix("https://github.com/") {
        let mut it = rest.split('/');
        let owner = it.next()?;
        let repo = it.next()?;
        if owner.is_empty() || repo.is_empty() {
            None
        } else {
            Some(format!("{owner}/{repo}"))
        }
    } else if let Some(rest) = s.strip_prefix("ssh://git@github.com/") {
        let mut it = rest.split('/');
        let owner = it.next()?;
        let repo = it.next()?;
        if owner.is_empty() || repo.is_empty() {
            None
        } else {
            Some(format!("{owner}/{repo}"))
        }
    } else {
        None
    }
}

fn git_remote(dir: &Path) -> Option<String> {
    run_output("git", &["remote", "get-url", "origin"], Some(dir))
}

fn git_branch(dir: &Path) -> Option<String> {
    run_output("git", &["symbolic-ref", "--short", "HEAD"], Some(dir))
        .or_else(|| run_output("git", &["rev-parse", "--abbrev-ref", "HEAD"], Some(dir)))
}

fn gh_auth_user() -> Result<String, String> {
    let out = Command::new("gh")
        .args(["api", "user"])
        .output()
        .map_err(|_| "未安装 gh CLI 或无法执行".to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let hint = if stderr.to_lowercase().contains("auth") || stderr.to_lowercase().contains("login") {
            "gh 未登录"
        } else {
            "gh api user 失败"
        };
        return Err(hint.to_string());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| "gh api user 返回非 JSON".to_string())?;
    v.get("login")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "gh api user 缺少 login".to_string())
}

fn gh_repo_info(repo: &str) -> Value {
    let out = match Command::new("gh").args(["api", &format!("repos/{repo}")]).output() {
        Ok(o) => o,
        Err(_) => return json!({"exists": false, "error": "gh 无法执行"}),
    };
    if out.status.success() {
        if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
            return json!({
                "exists": true,
                "full_name": v.get("full_name").and_then(|x| x.as_str()),
                "html_url": v.get("html_url").and_then(|x| x.as_str()),
                "default_branch": v.get("default_branch").and_then(|x| x.as_str()),
                "visibility": v.get("visibility").and_then(|x| x.as_str()),
                "private": v.get("private").and_then(|x| x.as_bool())
            });
        }
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("404") || stderr.contains("Not Found") {
        json!({"exists": false})
    } else {
        json!({"exists": null, "error": "gh repo 查询失败"})
    }
}

fn detect_version_files(dir: &Path) -> Vec<Value> {
    let mut results = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .max_depth(4)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git" | "node_modules" | "target" | "build" | ".gradle" | "dist" | "versions"
            )
        })
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let rel = path
            .strip_prefix(dir)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string();
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let mut version = None;
        let mut build = None;
        let mut add = false;
        match name.as_str() {
            "Cargo.toml" => {
                add = true;
                let mut in_pkg = false;
                for line in text.lines() {
                    let t = line.trim();
                    if t.starts_with('[') {
                        in_pkg = t == "[package]";
                    }
                    if in_pkg && t.starts_with("version") {
                        if let Some(v) = t.split('=').nth(1) {
                            version = Some(v.trim().trim_matches('"').to_string());
                        }
                    }
                }
            }
            "package.json" => {
                add = true;
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    version = v.get("version").and_then(|x| x.as_str()).map(str::to_string);
                }
            }
            "build.gradle.kts" | "build.gradle" => {
                add = true;
                for line in text.lines() {
                    let t = line.trim();
                    if t.starts_with("versionName") {
                        version = t
                            .split('=')
                            .nth(1)
                            .map(|s| s.trim().trim_matches('"').to_string());
                    }
                    if t.starts_with("versionCode") {
                        build = t.split('=').nth(1).map(|s| s.trim().to_string());
                    }
                    if t.starts_with("version ") || t.starts_with("version=") {
                        version = t
                            .split('=')
                            .nth(1)
                            .map(|s| s.trim().trim_matches('"').to_string());
                    }
                }
            }
            "pubspec.yaml" => {
                add = true;
                for line in text.lines() {
                    if let Some(v) = line.trim().strip_prefix("version:") {
                        version = Some(v.trim().trim_matches('"').to_string());
                    }
                }
            }
            "pom.xml" => {
                add = true;
                if let Some(start) = text.find("<version>") {
                    if let Some(end) = text[start..].find("</version>") {
                        version = Some(text[start + 9..start + end].trim().to_string());
                    }
                }
            }
            _ => {}
        }
        if add && version.is_some() {
            results.push(json!({
                "file": rel,
                "version": version,
                "build_number": build
            }));
        }
    }
    results
}

fn find_line_value(text: &str, marker: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(pos) = line.find(marker) {
            let rest = &line[pos + marker.len()..];
            let value = rest.split_whitespace().next()?.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn preflight(dir: &Path, repo_arg: Option<&str>) -> AppResult<(Value, i32)> {
    if !dir.is_dir() {
        return Err(AppError::exec(format!("项目目录不存在: {}", dir.display())));
    }
    let readme = fs::read_to_string(dir.join("README.md")).ok();
    let release_doc = read_release_file(dir)?;
    let existing_cfg: Option<WebDavConfig> = load_local_config(dir).ok().flatten().map(|(_, c)| c);
    let legacy_exists = dir.join(".egr-cloud.json").exists();
    let legacy_cfg = if legacy_exists {
        legacy_config_from_file(dir)
    } else {
        None
    };
    let header_project = release_doc.as_deref().and_then(parse_header_project);

    let git_repo = dir.join(".git").exists()
        || run_output("git", &["rev-parse", "--is-inside-work-tree"], Some(dir)).as_deref() == Some("true");
    let remote = git_remote(dir);
    let branch = git_branch(dir);
    let remote_slug = remote.as_deref().and_then(parse_github_slug);
    let doc_slug = release_doc
        .as_deref()
        .and_then(extract_github_repo_from_text);
    let repo_slug = repo_arg
        .map(|s| s.to_string())
        .or(remote_slug)
        .or(doc_slug);

    let (cfg_source, cfg_opt): (&str, Option<WebDavConfig>) = if let Some(c) = existing_cfg {
        ("RELEASE.md", Some(c))
    } else if let Some(c) = legacy_cfg {
        let mut c = c;
        if c.project == "legacy" || c.project.is_empty() {
            c.project = header_project.clone().unwrap_or_default();
        }
        (".egr-cloud.json", Some(c))
    } else {
        ("none", None)
    };
    let cloud_state = match &cfg_opt {
        None => RootState::Unconfigured,
        Some(cfg) if cfg.is_unconfigured() => RootState::Unconfigured,
        Some(cfg) => {
            let errs = validate_webdav_config(cfg, header_project.as_deref());
            if !errs.is_empty() {
                RootState::Invalid(errs.join("; "))
            } else {
                verify_root(cfg)
            }
        }
    };

    let gh_user_res = gh_auth_user();
    let gh_user = gh_user_res.as_ref().ok().cloned();
    let repo_info = match &repo_slug {
        Some(slug) if gh_user.is_some() => gh_repo_info(slug),
        Some(_) => json!({"exists": null, "error": "gh 未认证"}),
        None => Value::Null,
    };
    let repo_url = release_doc
        .as_deref()
        .and_then(extract_github_repo_from_text)
        .map(|slug| format!("https://github.com/{slug}"))
        .or_else(|| remote.clone().filter(|r| r.starts_with("https://github.com/")));

    let versions = detect_version_files(dir);
    let current_version = release_doc
        .as_deref()
        .and_then(|d| find_line_value(d, "适用版本："))
        .or_else(|| readme.as_deref().and_then(|r| find_line_value(r, "当前版本：")))
        .or_else(|| {
            versions
                .first()
                .and_then(|v| v.get("version"))
                .and_then(|x| x.as_str())
                .map(str::to_string)
        });

    let project_name = release_doc
        .as_deref()
        .and_then(|d| d.lines().next())
        .and_then(|l| l.strip_prefix("# "))
        .map(|s| s.split(" 发布规则").next().unwrap_or(s).trim().to_string())
        .or_else(|| {
            readme.as_deref().and_then(|r| {
                r.lines()
                    .find_map(|l| l.strip_prefix("# ").map(|s| s.trim().to_string()))
            })
        })
        .or_else(|| dir.file_name().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_else(|| "未命名项目".to_string());

    let gitignore = fs::read_to_string(dir.join(".gitignore")).unwrap_or_default();
    let mut pending: Vec<String> = Vec::new();
    match &cloud_state {
        RootState::Unconfigured => pending.push("缺 WebDAV 配置：确认是否添加并补齐".to_string()),
        RootState::Invalid(e) | RootState::Unreachable(e) => {
            pending.push(format!("私有云预检异常（{}）：确认改为仅本地还是修正后重试", e));
        }
        RootState::Occupied(e) => {
            pending.push(format!("私有云 root 被占用（{}）：确认另建专属 root", e));
        }
        _ => {}
    }
    if legacy_exists {
        pending.push("发现旧 .egr-cloud.json：确认是否迁移并清理本地与云端旧配置".to_string());
    }
    if let Some(user) = &gh_user {
        if let Some(slug) = &repo_slug {
            let exists = repo_info.get("exists").and_then(|x| x.as_bool());
            if exists == Some(true) {
                pending.push(format!(
                    "确认 GitHub 账号 {user} 与仓库 {slug} 归属本项目并直接对接"
                ));
            } else if exists == Some(false) {
                pending.push(format!(
                    "GitHub 仓库 {slug} 不存在：确认是否创建 public main 并接远端"
                ));
            } else {
                pending.push(format!("确认 GitHub 账号 {user} 与仓库 {slug}"));
            }
        } else {
            pending.push(format!(
                "确认是否启用 GitHub，以及 owner 与规范英文仓库名（当前 gh 账号 {user}）"
            ));
        }
    } else {
        pending.push(format!(
            "GitHub 预检不可用（{}）：确认不启用，或安装/登录 gh 后再检查",
            gh_user_res.err().unwrap_or_else(|| "未知原因".to_string())
        ));
    }

    let mut suggested_facts = json!({
        "name": project_name,
        "version": current_version,
        "repo_url": repo_url,
        "identifier": header_project,
    });
    if let Some(obj) = suggested_facts.as_object_mut() {
        if obj.get("version").map(|v| v.is_null()).unwrap_or(true) {
            obj.remove("version");
        }
        if obj.get("repo_url").map(|v| v.is_null()).unwrap_or(true) {
            obj.remove("repo_url");
        }
        if obj.get("identifier").map(|v| v.is_null()).unwrap_or(true) {
            obj.remove("identifier");
        }
    }

    let code = if pending.is_empty() { 0 } else { 2 };
    Ok((
        json!({
            "ok": true,
            "code": code,
            "dir": dir.display().to_string(),
            "project": {
                "name": project_name,
                "git_repo": git_repo,
                "git_remote": remote,
                "branch": branch,
                "repo_slug": repo_slug,
                "existing_files": {
                    "readme": dir.join("README.md").exists(),
                    "release": dir.join("RELEASE.md").exists(),
                    "legacy_cloud_json": legacy_exists
                },
                "identifier": header_project,
                "current_version": current_version,
                "version_candidates": versions,
                "gitignore": {
                    "has_release_md": gitignore.lines().any(|l| l.trim() == "RELEASE.md"),
                    "has_legacy_cloud_json": gitignore.lines().any(|l| l.trim() == ".egr-cloud.json")
                }
            },
            "cloud": {
                "config_source": cfg_source,
                "configured": cfg_opt.as_ref().map(|c| !c.is_unconfigured()).unwrap_or(false),
                "state": cloud_state.to_json(),
                "root": cfg_opt.as_ref().filter(|c| !c.is_unconfigured()).map(|c| c.root.clone())
            },
            "github": {
                "available": gh_user.is_some(),
                "auth_user": gh_user,
                "repo": repo_slug,
                "repo_info": repo_info
            },
            "suggested_facts": suggested_facts,
            "pending_confirmations": pending
        }),
        code,
    ))
}