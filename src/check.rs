use crate::doc::{
    contains_bytes, load_local_config, needles_from_config, SecretNeedle,
};
use crate::github;
use crate::util::AppResult;
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use tar::Archive;
use walkdir::WalkDir;

fn is_forbidden_name(name: &str) -> bool {
    name == "RELEASE.md" || name == ".egr-cloud.json"
}

fn run_git(dir: &Path, args: &[&str]) -> Option<(bool, Vec<u8>, Vec<u8>)> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    Some((out.status.success(), out.stdout, out.stderr))
}

fn scan_stream(
    mut reader: impl Read,
    needles: &[SecretNeedle],
) -> AppResult<Vec<String>> {
    if needles.is_empty() {
        return Ok(Vec::new());
    }
    let max_len = needles.iter().map(|n| n.bytes.len()).max().unwrap_or(1);
    let mut hits: Vec<String> = Vec::new();
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let mut chunk = carry.clone();
        chunk.extend_from_slice(&buf[..n]);
        for needle in needles {
            if !hits.contains(&needle.label) && contains_bytes(&chunk, &needle.bytes) {
                hits.push(needle.label.clone());
            }
        }
        if max_len > 1 && chunk.len() >= max_len - 1 {
            carry = chunk[chunk.len() - (max_len - 1)..].to_vec();
        } else {
            carry = chunk;
        }
    }
    Ok(hits)
}

fn scan_source_tar(
    path: &Path,
    needles: &[SecretNeedle],
    findings: &mut Vec<Value>,
    errors: &mut Vec<String>,
) {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            errors.push(format!("无法打开源码包 {}: {e}", path.display()));
            return;
        }
    };
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);
    let entries = match archive.entries() {
        Ok(e) => e,
        Err(e) => {
            errors.push(format!("源码包解析失败 {}: {e}", path.display()));
            return;
        }
    };
    let mut top: Option<String> = None;
    let mut bad_top = false;
    for entry in entries {
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                errors.push(format!("源码包条目读取失败 {}: {e}", path.display()));
                break;
            }
        };
        let rel = match entry.path() {
            Ok(p) => p.to_string_lossy().to_string(),
            Err(e) => {
                errors.push(format!("源码包路径读取失败: {e}"));
                continue;
            }
        };
        let top_part = rel.split('/').next().unwrap_or("");
        match &top {
            None => top = Some(top_part.to_string()),
            Some(t) if t != top_part => bad_top = true,
            _ => {}
        }
        let base = rel.rsplit('/').next().unwrap_or(&rel);
        if is_forbidden_name(base) {
            findings.push(json!({
                "scope": "local_source_tar",
                "code": "forbidden_path",
                "path": rel,
                "detail": "源码包内出现禁止文件"
            }));
        }
        if entry.header().entry_type().is_file() && !needles.is_empty() {
            match scan_stream(&mut entry, needles) {
                Ok(hits) => {
                    for h in hits {
                        findings.push(json!({
                            "scope": "local_source_tar",
                            "code": "secret_in_source_tar",
                            "path": rel,
                            "detail": format!("源码包内容命中配置值（{h}）")
                        }));
                    }
                }
                Err(e) => errors.push(format!("源码包内容读取失败 {rel}: {e}")),
            }
        }
    }
    if bad_top {
        findings.push(json!({
            "scope": "local_source_tar",
            "code": "source_tar_root",
            "path": path.display().to_string(),
            "detail": "源码包不是单一顶层目录"
        }));
    }
}

pub fn local_check(dir: &Path) -> AppResult<(bool, Value)> {
    let mut findings: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut cfg = None;
    match load_local_config(dir) {
        Ok(Some((_, c))) => cfg = Some(c),
        Ok(None) => {}
        Err(e) => errors.push(e.message),
    }
    let needles = cfg
        .as_ref()
        .map(needles_from_config)
        .unwrap_or_default();
    let root_release = dir.join("RELEASE.md");
    let root_release_abs = root_release.canonicalize().ok();

    let walker = WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            // 历史目录仍要扫描；只跳过 .git 内部，git 层面单查
            !(e.file_type().is_dir() && name == ".git")
        });
    for entry in walker.filter_map(Result::ok) {
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        if entry.file_type().is_dir() {
            let name = entry.file_name().to_string_lossy();
            if name == "RELEASE.md" || name == ".egr-cloud.json" {
                findings.push(json!({
                    "scope": "local_worktree",
                    "code": "forbidden_path",
                    "path": path.display().to_string(),
                    "detail": "工作区出现禁止文件（目录名）"
                }));
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let abs = path.canonicalize().ok();
        let is_root_release = abs.is_some() && abs == root_release_abs;
        if is_forbidden_name(&name) && !is_root_release {
            findings.push(json!({
                "scope": "local_worktree",
                "code": "forbidden_path",
                "path": path.display().to_string(),
                "detail": "工作区出现禁止文件"
            }));
        }
        if is_root_release {
            // RELEASE.md 自身允许携带配置，排除
            continue;
        }
        if !needles.is_empty() {
            match crate::doc::search_file_for_secrets(path, &needles) {
                Ok(hits) => {
                    for h in hits {
                        findings.push(json!({
                            "scope": "local_worktree",
                            "code": "secret_in_worktree",
                            "path": path.display().to_string(),
                            "detail": format!("工作区内容命中配置值（{h}）")
                        }));
                    }
                }
                Err(e) => errors.push(format!("读取失败 {}: {e}", path.display())),
            }
        }
    }

    // Git 检查
    if dir.join(".git").exists() {
        if let Some((true, stdout, _)) = run_git(dir, &["ls-files", "-z"]) {
            let text = String::from_utf8_lossy(&stdout);
            for path in text.split('\0').filter(|s| !s.is_empty()) {
                let name = path.rsplit('/').next().unwrap_or(path);
                if is_forbidden_name(name) {
                    findings.push(json!({
                        "scope": "git_tracked",
                        "code": "git_tracked",
                        "path": path,
                        "detail": "Git 跟踪列表出现禁止文件"
                    }));
                }
            }
        }
        for need in ["RELEASE.md", ".egr-cloud.json"] {
            let ignored = run_git(dir, &["check-ignore", "-q", need])
                .map(|(ok, _, _)| ok)
                .unwrap_or(false);
            if !ignored {
                findings.push(json!({
                    "scope": "gitignore",
                    "code": "gitignore",
                    "path": ".gitignore",
                    "detail": format!(".gitignore 未排除 {need}")
                }));
            }
        }
        if let Some((true, stdout, _)) = run_git(
            dir,
            &["log", "--all", "--format=%H", "--", "RELEASE.md", ".egr-cloud.json"],
        ) {
            let stdout_text = String::from_utf8_lossy(&stdout);
            let commits: Vec<&str> = stdout_text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .collect();
            if !commits.is_empty() {
                findings.push(json!({
                    "scope": "git_history",
                    "code": "git_history",
                    "path": "RELEASE.md/.egr-cloud.json",
                    "detail": format!("Git 历史中出现禁止文件（{} 个提交）", commits.len()),
                    "commits": commits
                }));
            }
        }
    }

    // 源码包扫描
    let versions_dir = dir.join("versions");
    if versions_dir.is_dir() {
        for entry in WalkDir::new(&versions_dir)
            .into_iter()
            .filter_map(Result::ok)
        {
            if entry.file_type().is_file() {
                let name = entry.file_name().to_string_lossy();
                if name.ends_with(".tar.gz") && name.contains("-Source-v") {
                    scan_source_tar(entry.path(), &needles, &mut findings, &mut errors);
                }
            }
        }
    }

    #[cfg(unix)]
    if root_release.exists() {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&root_release) {
            let mode = meta.permissions().mode() & 0o777;
            if mode != 0o600 {
                findings.push(json!({
                    "scope": "local_permission",
                    "code": "release_perm",
                    "path": root_release.display().to_string(),
                    "detail": format!("RELEASE.md 权限为 {mode:o}，应为 600")
                }));
            }
        }
    }

    let ok = findings.is_empty() && errors.is_empty();
    Ok((
        ok,
        json!({
            "ok": ok,
            "findings": findings,
            "errors": errors,
            "secrets_checked": !needles.is_empty()
        }),
    ))
}

pub fn cmd_check(
    dir: &Path,
    repo_arg: Option<&str>,
    branch_arg: Option<&str>,
    extra_source_tars: &[PathBuf],
) -> AppResult<(Value, i32)> {
    let (local_ok, mut local_json) = local_check(dir)?;
    let mut extra_findings: Vec<Value> = Vec::new();
    let mut extra_errors: Vec<String> = Vec::new();
    let cfg = load_local_config(dir).ok().flatten().map(|(_, c)| c);
    let needles = cfg.as_ref().map(needles_from_config).unwrap_or_default();
    for tar in extra_source_tars {
        if !tar.is_file() {
            extra_errors.push(format!("源码包不存在: {}", tar.display()));
            continue;
        }
        scan_source_tar(tar, &needles, &mut extra_findings, &mut extra_errors);
    }
    if let Some(obj) = local_json.as_object_mut() {
        if let Some(arr) = obj.get_mut("findings").and_then(|v| v.as_array_mut()) {
            arr.extend(extra_findings);
        }
        if let Some(arr) = obj.get_mut("errors").and_then(|v| v.as_array_mut()) {
            for e in extra_errors {
                arr.push(Value::String(e));
            }
        }
        local_json["ok"] = Value::Bool(
            local_json
                .get("findings")
                .and_then(|v| v.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(false)
                && local_json
                    .get("errors")
                    .and_then(|v| v.as_array())
                    .map(|a| a.is_empty())
                    .unwrap_or(false),
        );
    }
    let local_ok = local_json
        .get("ok")
        .and_then(|x| x.as_bool())
        .unwrap_or(local_ok || false);

    let repo = github::infer_repo(dir, repo_arg);
    let remote_json;
    let remote_ok;
    if let Some(repo) = repo {
        let branch = branch_arg
            .map(|s| s.to_string())
            .or_else(|| {
                github::cmd_inspect(dir, Some(&repo))
                    .0
                    .get("repo_info")
                    .and_then(|ri| ri.get("default_branch"))
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "main".to_string());
        let (j, code) = github::audit_remote(dir, &repo, &branch);
        remote_ok = code == 0;
        remote_json = j;
    } else {
        remote_ok = true;
        remote_json = json!({"ok": true, "skipped": true, "reason": "未指定 --repo 且未发现 GitHub 仓库"});
    }
    let ok = local_ok && remote_ok;
    Ok((
        json!({
            "ok": ok,
            "local": local_json,
            "remote": remote_json
        }),
        if ok { 0 } else { 3 },
    ))
}