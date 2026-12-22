use crate::doc::{
    contains_bytes, extract_github_repo_from_text, load_local_config, needles_from_config,
    read_release_file, sha256_file, SecretNeedle,
};
use crate::preflight::parse_github_slug;
use crate::util::{AppError, AppResult};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use tar::Archive;
use tempfile::TempDir;

fn run_cmd(cmd: &str, args: &[&str], dir: Option<&Path>) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut c = Command::new(cmd);
    c.args(args);
    if let Some(d) = dir {
        c.current_dir(d);
    }
    let out = c.output().map_err(|e| format!("无法执行 {cmd}: {e}"))?;
    Ok((out.status.success(), out.stdout, out.stderr))
}

fn gh_auth_user() -> Result<String, String> {
    let (ok, stdout, stderr) = run_cmd("gh", &["api", "user"], None)?;
    if !ok {
        let s = String::from_utf8_lossy(&stderr).to_lowercase();
        if s.contains("auth") || s.contains("login") {
            return Err("gh 未登录".to_string());
        }
        return Err("gh api user 失败".to_string());
    }
    let v: Value = serde_json::from_slice(&stdout).map_err(|_| "gh api user 返回非 JSON".to_string())?;
    v.get("login")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "gh api user 缺少 login".to_string())
}

fn repo_info(repo: &str) -> Value {
    match run_cmd("gh", &["api", &format!("repos/{repo}")], None) {
        Ok((true, stdout, _)) => match serde_json::from_slice::<Value>(&stdout) {
            Ok(v) => json!({
                "exists": true,
                "full_name": v.get("full_name").and_then(|x| x.as_str()),
                "html_url": v.get("html_url").and_then(|x| x.as_str()),
                "default_branch": v.get("default_branch").and_then(|x| x.as_str()),
                "visibility": v.get("visibility").and_then(|x| x.as_str()),
                "private": v.get("private").and_then(|x| x.as_bool())
            }),
            Err(_) => json!({"exists": null, "error": "仓库信息非 JSON"}),
        },
        Ok((false, _, stderr)) => {
            let s = String::from_utf8_lossy(&stderr);
            if s.contains("404") || s.contains("Not Found") {
                json!({"exists": false})
            } else {
                json!({"exists": null, "error": "gh repo 查询失败"})
            }
        }
        Err(e) => json!({"exists": null, "error": e}),
    }
}

fn project_display_name(dir: &Path) -> Option<String> {
    if let Ok(doc) = read_release_file(dir) {
        if let Some(doc) = doc {
            if let Some(first) = doc.lines().next() {
                if let Some(rest) = first.strip_prefix("# ") {
                    let name = rest.split(" 发布规则").next().unwrap_or(rest).trim();
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    let readme = fs::read_to_string(dir.join("README.md")).ok()?;
    readme
        .lines()
        .find_map(|l| l.strip_prefix("# ").map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
}

fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let (ok, stdout, _) = run_cmd("git", args, Some(dir)).ok()?;
    if !ok {
        return None;
    }
    Some(String::from_utf8_lossy(&stdout).trim().to_string())
}

fn git_branch(dir: &Path) -> Option<String> {
    git_output(dir, &["symbolic-ref", "--short", "HEAD"])
        .or_else(|| git_output(dir, &["rev-parse", "--abbrev-ref", "HEAD"]))
}

fn git_remote(dir: &Path) -> Option<String> {
    git_output(dir, &["remote", "get-url", "origin"])
}

pub fn infer_repo(dir: &Path, repo_arg: Option<&str>) -> Option<String> {
    if let Some(r) = repo_arg {
        return Some(r.to_string());
    }
    if let Some(remote) = git_remote(dir) {
        if let Some(slug) = parse_github_slug(&remote) {
            return Some(slug);
        }
    }
    read_release_file(dir)
        .ok()
        .flatten()
        .and_then(|d| extract_github_repo_from_text(&d))
}

fn validate_repo_slug(repo: &str) -> AppResult<(String, String)> {
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() != 2 || parts[0].is_empty() || parts[1].is_empty() {
        return Err(AppError::blocked("repo 必须为 owner/repo".to_string()));
    }
    Ok((parts[0].to_string(), parts[1].to_string()))
}

pub fn cmd_inspect(dir: &Path, repo_arg: Option<&str>) -> (Value, i32) {
    let user_res = gh_auth_user();
    let user = user_res.as_ref().ok().cloned();
    let repo = infer_repo(dir, repo_arg);
    let info = match (&repo, &user) {
        (Some(slug), Some(_)) => repo_info(slug),
        (Some(_), None) => json!({"exists": null, "error": "gh 未登录"}),
        (None, _) => Value::Null,
    };
    let ok = user.is_some();
    (
        json!({
            "ok": ok,
            "authenticated": user.is_some(),
            "auth_user": user,
            "auth_error": user_res.err(),
            "repo": repo,
            "repo_info": info,
            "git_remote": git_remote(dir),
            "branch": git_branch(dir)
        }),
        if ok { 0 } else { 3 },
    )
}

pub fn cmd_setup(dir: &Path, repo: &str, apply: bool) -> AppResult<(Value, i32)> {
    let (owner, _name) = validate_repo_slug(repo)?;
    let user = gh_auth_user().map_err(|e| AppError::blocked(format!("GitHub 不可用: {e}")))?;
    if !user.eq_ignore_ascii_case(&owner) {
        return Err(AppError::blocked(format!(
            "gh 当前账号 {user} 与仓库 owner {owner} 不一致；请切换 gh auth login 后再试"
        )));
    }
    if !dir.join(".git").exists() {
        return Err(AppError::blocked(
            "项目不是 Git 仓库：先 git init 并提交后再对接 GitHub".to_string(),
        ));
    }
    let info = repo_info(repo);
    let exists = info.get("exists").and_then(|x| x.as_bool());
    let multiple_present = repo.matches('/').count() != 1;
    if multiple_present {
        return Err(AppError::blocked("repo 必须为 owner/repo".to_string()));
    }
    let mut actions: Vec<String> = Vec::new();
    if exists == Some(false) {
        actions.push(format!("create_repo:{repo} (public)"));
    } else if exists == Some(true) {
        actions.push(format!("reuse_repo:{repo}"));
    } else {
        return Err(AppError::blocked(format!(
            "GitHub 仓库状态无法确认: {}",
            info.get("error").and_then(|x| x.as_str()).unwrap_or("未知")
        )));
    }
    let origin = git_remote(dir);
    let origin_slug = origin.as_deref().and_then(parse_github_slug);
    let origin_ok = origin_slug
        .as_deref()
        .map(|s| s.eq_ignore_ascii_case(repo))
        .unwrap_or(false);
    if origin.is_none() {
        actions.push(format!("add_remote_origin:https://github.com/{repo}.git"));
    } else if !origin_ok {
        return Err(AppError::blocked(format!(
            "已有 origin 与目标仓库不一致: {}",
            origin.unwrap_or_default()
        )));
    }

    let gitignore_path = dir.join(".gitignore");
    let mut gitignore = fs::read_to_string(&gitignore_path).unwrap_or_default();
    let mut added_ignore = Vec::new();
    for need in ["RELEASE.md", ".egr-cloud.json"] {
        if !gitignore.lines().any(|l| l.trim() == need) {
            if !gitignore.is_empty() && !gitignore.ends_with('\n') {
                gitignore.push('\n');
            }
            gitignore.push_str(need);
            gitignore.push('\n');
            added_ignore.push(need.to_string());
            actions.push(format!("append_gitignore:{need}"));
        }
    }
    let mut tracked_forbidden = Vec::new();
    for need in ["RELEASE.md", ".egr-cloud.json"] {
        let (ok, _, _) = run_cmd("git", &["ls-files", "--error-unmatch", need], Some(dir))
            .map_err(AppError::exec)?;
        if ok {
            tracked_forbidden.push(need.to_string());
            actions.push(format!("untrack:{need} (git rm --cached)"));
        }
    }

    let mut applied = false;
    if apply {
        if exists == Some(false) {
            let (ok, _, stderr) = run_cmd(
                "gh",
                &["repo", "create", repo, "--public"],
                None,
            )
            .map_err(AppError::exec)?;
            if !ok {
                return Err(AppError::blocked(format!(
                    "创建 GitHub 仓库失败: {}",
                    String::from_utf8_lossy(&stderr).trim()
                )));
            }
        }
        if origin.is_none() {
            let url = format!("https://github.com/{repo}.git");
            let (ok, _, stderr) = run_cmd("git", &["remote", "add", "origin", &url], Some(dir))
                .map_err(AppError::exec)?;
            if !ok {
                return Err(AppError::blocked(format!(
                    "设置 origin 失败: {}",
                    String::from_utf8_lossy(&stderr).trim()
                )));
            }
        }
        if !added_ignore.is_empty() {
            fs::write(&gitignore_path, gitignore)?;
        }
        if !tracked_forbidden.is_empty() {
            let mut args = vec!["rm", "--cached", "--ignore-unmatch", "--"];
            for f in &tracked_forbidden {
                args.push(f.as_str());
            }
            let (ok, _, stderr) = run_cmd("git", &args, Some(dir)).map_err(AppError::exec)?;
            if !ok {
                return Err(AppError::blocked(format!(
                    "取消跟踪敏感文件失败: {}",
                    String::from_utf8_lossy(&stderr).trim()
                )));
            }
        }
        applied = true;
    }
    Ok((
        json!({
            "ok": true,
            "apply": apply,
            "applied": applied,
            "repo": repo,
            "auth_user": user,
            "repo_exists": exists,
            "actions": actions,
            "gitignore_added": added_ignore,
            "untracked_cached": tracked_forbidden
        }),
        0,
    ))
}

pub fn cmd_push(dir: &Path, repo: &str, branch_arg: Option<&str>, apply: bool) -> AppResult<(Value, i32)> {
    let _ = validate_repo_slug(repo)?;
    let user = gh_auth_user().map_err(|e| AppError::blocked(format!("GitHub 不可用: {e}")))?;
    let _ = user;
    let origin = git_remote(dir)
        .ok_or_else(|| AppError::blocked("缺少 git remote origin".to_string()))?;
    let origin_slug = parse_github_slug(&origin)
        .ok_or_else(|| AppError::blocked(format!("origin 不是 GitHub 仓库: {origin}")))?;
    if !origin_slug.eq_ignore_ascii_case(repo) {
        return Err(AppError::blocked(format!(
            "origin 指向 {origin_slug}，与 --repo {repo} 不一致"
        )));
    }
    let (local_ok, local_json) = crate::check::local_check(dir)?;
    if !local_ok {
        return Ok((
            json!({
                "ok": false,
                "stage": "local_check",
                "local_check": local_json,
                "message": "本地 CHECK 未通过，拒绝推送"
            }),
            3,
        ));
    }
    let branch = branch_arg
        .map(|s| s.to_string())
        .or_else(|| git_branch(dir))
        .ok_or_else(|| AppError::blocked("无法确定分支，请传 --branch".to_string()))?;
    if !apply {
        return Ok((
            json!({
                "ok": true,
                "apply": false,
                "repo": repo,
                "branch": branch,
                "actions": [format!("git push -u origin {branch}")],
                "local_check": {"ok": true}
            }),
            0,
        ));
    }
    let (ok, _, stderr) = run_cmd("git", &["push", "-u", "origin", &branch], Some(dir))
        .map_err(AppError::exec)?;
    if !ok {
        return Err(AppError::blocked(format!(
            "git push 失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    let (audit_json, audit_code) = audit_remote(dir, repo, &branch);
    Ok((
        json!({
            "ok": audit_code == 0,
            "apply": true,
            "repo": repo,
            "branch": branch,
            "pushed": true,
            "remote_audit": audit_json
        }),
        audit_code,
    ))
}

fn forbidden_basename(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "RELEASE.md" || name == ".egr-cloud.json"
}

fn scan_needles_in_bytes(data: &[u8], needles: &[SecretNeedle]) -> Vec<String> {
    let mut hits = Vec::new();
    for n in needles {
        if contains_bytes(data, &n.bytes) && !hits.contains(&n.label) {
            hits.push(n.label.clone());
        }
    }
    hits
}

fn scan_tar_bytes(
    tar_gz: &[u8],
    needles: &[SecretNeedle],
    scope: &str,
    findings: &mut Vec<Value>,
) -> Result<usize, String> {
    let decoder = GzDecoder::new(tar_gz);
    let mut archive = Archive::new(decoder);
    let mut count = 0usize;
    let entries = archive.entries().map_err(|e| format!("tar 读取失败: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("tar entry 读取失败: {e}"))?;
        let path = entry
            .path()
            .map_err(|e| format!("tar path 读取失败: {e}"))?
            .to_string_lossy()
            .to_string();
        count += 1;
        if forbidden_basename(&path) {
            findings.push(json!({
                "scope": scope,
                "code": "forbidden_path",
                "path": path,
                "detail": "远端内容出现禁止文件"
            }));
        }
        if entry.header().entry_type().is_file() && !needles.is_empty() {
            let mut buf = [0u8; 128 * 1024];
            let mut carry: Vec<u8> = Vec::new();
            let max_len = needles.iter().map(|n| n.bytes.len()).max().unwrap_or(1);
            loop {
                let n = entry
                    .read(&mut buf)
                    .map_err(|e| format!("tar 内容读取失败: {e}"))?;
                if n == 0 {
                    break;
                }
                let mut chunk = carry.clone();
                chunk.extend_from_slice(&buf[..n]);
                for h in scan_needles_in_bytes(&chunk, needles) {
                    findings.push(json!({
                        "scope": scope,
                        "code": "secret_in_remote",
                        "path": path,
                        "detail": format!("远端内容命中配置值（{h}）")
                    }));
                    if h == "password" {
                        // 继续其他字段检查，但同一文件不重复刷屏
                    }
                }
                if max_len > 1 && chunk.len() >= max_len - 1 {
                    carry = chunk[chunk.len() - (max_len - 1)..].to_vec();
                } else {
                    carry = chunk;
                }
            }
        }
    }
    Ok(count)
}

pub fn audit_remote(dir: &Path, repo: &str, branch: &str) -> (Value, i32) {
    let cfg = load_local_config(dir).ok().flatten().map(|(_, c)| c);
    let needles = cfg.as_ref().map(needles_from_config).unwrap_or_default();
    let mut findings: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    // 1) 默认分支 tree 路径
    match run_cmd(
        "gh",
        &[
            "api",
            &format!("repos/{repo}/git/trees/{branch}?recursive=1"),
        ],
        None,
    ) {
        Ok((true, stdout, _)) => match serde_json::from_slice::<Value>(&stdout) {
            Ok(v) => {
                if let Some(tree) = v.get("tree").and_then(|t| t.as_array()) {
                    for item in tree {
                        if let Some(path) = item.get("path").and_then(|p| p.as_str()) {
                            if forbidden_basename(path) {
                                findings.push(json!({
                                    "scope": "remote_tree",
                                    "code": "forbidden_path",
                                    "path": path,
                                    "detail": "远端默认分支树出现禁止文件"
                                }));
                            }
                        }
                    }
                }
            }
            Err(_) => errors.push("远端 tree 返回非 JSON".to_string()),
        },
        Ok((false, _, stderr)) => errors.push(format!(
            "远端 tree 查询失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )),
        Err(e) => errors.push(e),
    }

    // 2) Releases 资产名 + notes 内容
    match run_cmd("gh", &["api", &format!("repos/{repo}/releases?per_page=100")], None) {
        Ok((true, stdout, _)) => match serde_json::from_slice::<Value>(&stdout) {
            Ok(v) => {
                if let Some(releases) = v.as_array() {
                    for rel in releases {
                        let tag = rel.get("tag_name").and_then(|x| x.as_str()).unwrap_or("");
                        if let Some(assets) = rel.get("assets").and_then(|x| x.as_array()) {
                            for asset in assets {
                                if let Some(name) = asset.get("name").and_then(|x| x.as_str()) {
                                    if forbidden_basename(name) {
                                        findings.push(json!({
                                            "scope": "release_asset",
                                            "code": "forbidden_path",
                                            "path": format!("{tag}/{name}"),
                                            "detail": "Release 资产出现禁止文件"
                                        }));
                                    }
                                }
                            }
                        }
                        if let Some(body) = rel.get("body").and_then(|x| x.as_str()) {
                            for hit in scan_needles_in_bytes(body.as_bytes(), &needles) {
                                findings.push(json!({
                                    "scope": "release_notes",
                                    "code": "secret_in_remote",
                                    "path": tag,
                                    "detail": format!("Release notes 命中配置值（{hit}）")
                                }));
                            }
                        }
                    }
                }
            }
            Err(_) => errors.push("Releases 返回非 JSON".to_string()),
        },
        Ok((false, _, stderr)) => errors.push(format!(
            "Releases 查询失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )),
        Err(e) => errors.push(e),
    }

    // 3) 下载默认分支 tarball，扫描全部内容
    match run_cmd("gh", &["api", &format!("repos/{repo}/tarball/{branch}")], None) {
        Ok((true, stdout, _)) if !stdout.is_empty() => {
            match scan_tar_bytes(&stdout, &needles, "remote_tarball", &mut findings) {
                Ok(_) => {}
                Err(e) => errors.push(e),
            }
        }
        Ok((true, _, _)) => errors.push("远端 tarball 为空".to_string()),
        Ok((false, _, stderr)) => errors.push(format!(
            "远端 tarball 获取失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )),
        Err(e) => errors.push(e),
    }

    let ok = findings.is_empty() && errors.is_empty();
    (
        json!({
            "ok": ok,
            "repo": repo,
            "branch": branch,
            "findings": findings,
            "errors": errors
        }),
        if ok { 0 } else { 3 },
    )
}

pub fn cmd_audit(dir: &Path, repo: Option<&str>, branch_arg: Option<&str>) -> AppResult<(Value, i32)> {
    let repo = infer_repo(dir, repo);
    let Some(repo) = repo else {
        return Err(AppError::blocked(
            "未指定 --repo 且无法从 remote/RELEASE.md 推断仓库".to_string(),
        ));
    };
    let branch = branch_arg
        .map(|s| s.to_string())
        .or_else(|| repo_info(&repo).get("default_branch").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .or_else(|| git_branch(dir))
        .unwrap_or_else(|| "main".to_string());
    Ok(audit_remote(dir, &repo, &branch))
}

pub fn cmd_release(
    dir: &Path,
    repo: &str,
    version: &str,
    title: Option<&str>,
    notes_file: &Path,
    assets: &[PathBuf],
    apply: bool,
) -> AppResult<(Value, i32)> {
    let _ = validate_repo_slug(repo)?;
    if version.trim().is_empty() || version.contains('/') {
        return Err(AppError::blocked("version 非法".to_string()));
    }
    if !notes_file.is_file() {
        return Err(AppError::blocked(format!(
            "notes 文件不存在: {}",
            notes_file.display()
        )));
    }
    let mut asset_meta = Vec::new();
    for a in assets {
        if !a.is_file() {
            return Err(AppError::blocked(format!("Release 资产不存在: {}", a.display())));
        }
        asset_meta.push(json!({
            "name": a.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            "path": a.display().to_string(),
            "sha256": sha256_file(a)?,
            "size": fs::metadata(a)?.len()
        }));
    }
    if assets.is_empty() {
        return Err(AppError::blocked("至少提供 1 个 Release 资产（--asset）".to_string()));
    }
    let (local_ok, local_json) = crate::check::local_check(dir)?;
    if !local_ok {
        return Ok((
            json!({"ok": false, "stage": "local_check", "local_check": local_json}),
            3,
        ));
    }
    let user = gh_auth_user().map_err(|e| AppError::blocked(format!("GitHub 不可用: {e}")))?;
    let info = repo_info(repo);
    if info.get("exists").and_then(|x| x.as_bool()) != Some(true) {
        return Err(AppError::blocked(format!("GitHub 仓库不存在或不可访问: {repo}")));
    }
    let tag = format!("v{version}");
    // 已存在 Release 则拒绝覆盖
    let (exists, _, _) = run_cmd("gh", &["release", "view", &tag, "--repo", repo], None)
        .map_err(AppError::exec)?;
    if exists {
        return Err(AppError::blocked(format!(
            "Release {tag} 已存在，禁止覆盖；如需重发请使用新版本号"
        )));
    }
    let title_text = title
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let name = project_display_name(dir).unwrap_or_else(|| repo.to_string());
            format!("{name} {version}")
        });
    let mut asset_names: Vec<String> = asset_meta
        .iter()
        .map(|v| v["name"].as_str().unwrap_or("").to_string())
        .collect();
    asset_names.sort();
    let branch = git_branch(dir).unwrap_or_else(|| "main".to_string());

    if !apply {
        return Ok((
            json!({
                "ok": true,
                "apply": false,
                "repo": repo,
                "auth_user": user,
                "tag": tag,
                "title": title_text,
                "notes_file": notes_file.display().to_string(),
                "assets": asset_meta,
                "actions": [
                    format!("git tag {tag}"),
                    format!("git push origin refs/tags/{tag}"),
                    format!("gh release create {tag} --repo {repo} --title \"{title_text}\" --notes-file {} --assets...", notes_file.display())
                ]
            }),
            0,
        ));
    }

    // 标签：本地不存在则创建；远端已存在同 tag 则拒绝自动覆盖
    let local_tag = git_output(dir, &["rev-parse", "-q", "--verify", &format!("refs/tags/{tag}")]);
    let remote_tag = git_output(dir, &["ls-remote", "--tags", "origin", &format!("refs/tags/{tag}")]);
    if remote_tag.as_deref().map(|s| !s.is_empty()).unwrap_or(false) {
        return Err(AppError::blocked(format!(
            "远端 tag {tag} 已存在；禁止覆盖已发布 tag"
        )));
    }
    if local_tag.is_none() {
        let (ok, _, stderr) = run_cmd("git", &["tag", &tag], Some(dir)).map_err(AppError::exec)?;
        if !ok {
            return Err(AppError::blocked(format!(
                "创建 tag 失败: {}",
                String::from_utf8_lossy(&stderr).trim()
            )));
        }
    }
    let (ok, _, stderr) = run_cmd("git", &["push", "origin", &format!("refs/tags/{tag}")], Some(dir))
        .map_err(AppError::exec)?;
    if !ok {
        return Err(AppError::blocked(format!(
            "推送 tag 失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }

    let mut args: Vec<String> = vec![
        "release".to_string(),
        "create".to_string(),
        tag.clone(),
        "--repo".to_string(),
        repo.to_string(),
        "--title".to_string(),
        title_text.clone(),
        "--notes-file".to_string(),
        notes_file.display().to_string(),
    ];
    for a in assets {
        args.push(a.display().to_string());
    }
    let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let (ok, _, stderr) = run_cmd("gh", &arg_refs, None).map_err(AppError::exec)?;
    if !ok {
        return Err(AppError::blocked(format!(
            "gh release create 失败: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }

    // 回读 Release 资产 & 下载校验 hash
    let (view_ok, view_out, view_err) = run_cmd(
        "gh",
        &["release", "view", &tag, "--repo", repo, "--json", "url,tagName,assets"],
        None,
    )
    .map_err(AppError::exec)?;
    if !view_ok {
        return Err(AppError::blocked(format!(
            "回读 Release 失败: {}",
            String::from_utf8_lossy(&view_err).trim()
        )));
    }
    let view_json: Value = serde_json::from_slice(&view_out).map_err(|_| AppError::blocked("Release 回读 JSON 解析失败".to_string()))?;
    let mut remote_names: Vec<String> = view_json
        .get("assets")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    remote_names.sort();
    if remote_names != asset_names {
        return Err(AppError::blocked(format!(
            "Release 资产列表不一致: 期望 {:?}，实际 {:?}",
            asset_names, remote_names
        )));
    }
    let tmp = TempDir::new()?;
    for a in assets {
        let name = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let (ok, _, stderr) = run_cmd(
            "gh",
            &[
                "release",
                "download",
                &tag,
                "--repo",
                repo,
                "--pattern",
                name,
                "--dir",
                tmp.path().to_str().unwrap_or("."),
            ],
            None,
        )
        .map_err(AppError::exec)?;
        if !ok {
            return Err(AppError::blocked(format!(
                "下载 Release 资产 {name} 失败: {}",
                String::from_utf8_lossy(&stderr).trim()
            )));
        }
        let downloaded = tmp.path().join(name);
        let local_hash = sha256_file(a)?;
        let remote_hash = sha256_file(&downloaded)?;
        if local_hash != remote_hash {
            return Err(AppError::blocked(format!(
                "Release 资产 {name} 哈希不一致"
            )));
        }
    }

    let (audit_json, audit_code) = audit_remote(dir, repo, &branch);
    Ok((
        json!({
            "ok": audit_code == 0,
            "apply": true,
            "repo": repo,
            "tag": tag,
            "release_url": view_json.get("url").and_then(|x| x.as_str()),
            "assets": asset_meta,
            "remote_audit": audit_json
        }),
        audit_code,
    ))
}