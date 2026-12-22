use crate::doc::{
    contains_bytes, load_local_config, needles_from_config, sha256_file, SecretNeedle,
};
use crate::util::{AppError, AppResult};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use tar::{Builder, Header};
use walkdir::WalkDir;

fn excluded_dir(name: &str) -> bool {
    matches!(
        name,
        "build"
            | ".gradle"
            | ".kotlin"
            | "target"
            | "node_modules"
            | "__pycache__"
            | ".git"
            | ".idea"
            | "dist"
            | "keys"
            | "versions"
    )
}

fn excluded_file(name: &str) -> bool {
    if matches!(
        name,
        "RELEASE.md"
            | ".egr-cloud.json"
            | ".DS_Store"
            | "keystore.properties"
            | "local.properties"
    ) {
        return true;
    }
    if name.starts_with("creds") && name.ends_with(".json") {
        return true;
    }
    if name.starts_with(".curlrc-") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    [
        ".apk", ".aab", ".ipa", ".zip", ".tar.gz", ".jks", ".keystore", ".log", ".iml",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

fn is_forbidden_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "RELEASE.md" || name == ".egr-cloud.json"
}

fn scan_tar_self(tar_path: &Path, root: &str, needles: &[SecretNeedle]) -> AppResult<Vec<String>> {
    let file = File::open(tar_path)?;
    let decoder = GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut paths = Vec::new();
    let mut forbidden = Vec::new();
    let mut secret_hits: Vec<String> = Vec::new();
    let mut max_len = needles.iter().map(|n| n.bytes.len()).max().unwrap_or(0);
    if max_len == 0 {
        max_len = 1;
    }
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().to_string();
        if is_forbidden_path(&path) {
            forbidden.push(path.clone());
        }
        if !path.starts_with(&format!("{root}/")) && path != root {
            forbidden.push(format!("顶层目录不符: {path}"));
        }
        paths.push(path);
        if entry.header().entry_type().is_file() && !needles.is_empty() {
            let mut carry: Vec<u8> = Vec::new();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let mut chunk = carry.clone();
                chunk.extend_from_slice(&buf[..n]);
                for needle in needles {
                    if !secret_hits.contains(&needle.label) && contains_bytes(&chunk, &needle.bytes) {
                        secret_hits.push(needle.label.clone());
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
    Ok(vec![
        if forbidden.is_empty() {
            format!("ok:{}", paths.len())
        } else {
            format!("forbidden:{}", forbidden.join(", "))
        },
        if secret_hits.is_empty() {
            "secrets:0".to_string()
        } else {
            format!("secrets_hit:{secret_hits:?}")
        },
    ])
}

fn build_source_tar(
    dir: &Path,
    out_dir: &Path,
    root_name: &str,
    tar_path: &Path,
    needles: &[SecretNeedle],
    exclude_files: &[PathBuf],
) -> AppResult<usize> {
    let out_abs = out_dir.canonicalize().unwrap_or_else(|_| out_dir.to_path_buf());
    let excluded_abs: Vec<PathBuf> = exclude_files
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    let file = File::create(tar_path)?;
    let enc = GzEncoder::new(file, Compression::default());
    let mut builder = Builder::new(enc);
    let root_clean = root_name.trim_matches('/');
    let root_dir_header = {
        let mut h = Header::new_gnu();
        h.set_size(0);
        h.set_mode(0o755);
        h.set_entry_type(tar::EntryType::Directory);
        h.set_cksum();
        h
    };
    builder.append_data(&mut root_dir_header.clone(), format!("{root_clean}/"), std::io::empty())?;

    let walker = WalkDir::new(dir)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            if e.file_type().is_dir() && excluded_dir(&name) {
                return false;
            }
            let abs = e.path().canonicalize().unwrap_or_else(|_| e.path().to_path_buf());
            if e.file_type().is_dir() && abs == out_abs {
                return false;
            }
            true
        });
    let mut count = 0usize;
    for entry in walker.filter_map(Result::ok) {
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.file_type().is_symlink() {
                continue;
            }
        }
        let rel = match path.strip_prefix(dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join("/");
        let abs_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if abs_canon == out_abs
            || abs_canon.starts_with(&out_abs)
            || excluded_abs.iter().any(|p| p == &abs_canon)
        {
            continue;
        }
        if entry.file_type().is_dir() {
            let name = entry.file_name().to_string_lossy();
            if excluded_dir(&name) {
                continue;
            }
            builder.append_dir(format!("{root_clean}/{rel_str}"), path)?;
        } else if entry.file_type().is_file() {
            let name = entry.file_name().to_string_lossy();
            if excluded_file(&name) {
                continue;
            }
            builder.append_path_with_name(path, format!("{root_clean}/{rel_str}"))?;
            count += 1;
        }
    }
    let enc = builder.into_inner()?;
    enc.finish()?.sync_all()?;
    let checks = scan_tar_self(tar_path, root_clean, needles)?;
    if checks[0] != format!("ok:{count}") && !checks[0].starts_with("ok:") {
        return Err(AppError::blocked(format!(
            "源码包自检失败: {}",
            checks[0]
        )));
    }
    if checks[1] != "secrets:0" {
        return Err(AppError::blocked(format!(
            "源码包自检失败（发现凭据泄漏）: {}",
            checks[1]
        )));
    }
    Ok(count)
}

fn parse_checksum_lines(text: &str) -> AppResult<Vec<(String, String)>> {
    let mut lines = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            return Err(AppError::blocked(format!("校验单第 {} 行为空", idx + 1)));
        }
        let Some((hash, name)) = line.split_once("  ") else {
            return Err(AppError::blocked(format!(
                "校验单第 {} 行格式必须为 `<sha>  <name>`",
                idx + 1
            )));
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(AppError::blocked(format!("校验单第 {} 行 SHA-256 非法", idx + 1)));
        }
        if name.is_empty() || name.contains('/') || name.contains('\\') {
            return Err(AppError::blocked(format!("校验单第 {} 行文件名非法", idx + 1)));
        }
        lines.push((hash.to_ascii_lowercase(), name.to_string()));
    }
    Ok(lines)
}

pub fn cmd_bundle(
    dir: &Path,
    version: &str,
    prefix: &str,
    project_name: &str,
    out: &Path,
    artifacts: &[PathBuf],
    changelog: &Path,
) -> AppResult<Value> {
    if version.trim().is_empty() || version.contains('/') || version.contains('\\') {
        return Err(AppError::blocked("version 非法".to_string()));
    }
    if prefix.trim().is_empty() || prefix.contains('/') || prefix.contains('\\') {
        return Err(AppError::blocked("prefix 非法".to_string()));
    }
    if !changelog.is_file() {
        return Err(AppError::blocked(format!(
            "CHANGELOG 文件不存在: {}",
            changelog.display()
        )));
    }
    let out_dir = if out.is_absolute() {
        out.to_path_buf()
    } else {
        dir.join(out)
    };
    fs::create_dir_all(&out_dir)?;

    let changelog_name = format!("{prefix}-CHANGELOG-v{version}.md");
    let source_name = format!("{prefix}-Source-v{version}.tar.gz");
    let checksum_name = format!("{prefix}-SHA256SUMS-v{version}.txt");

    let mut expected: BTreeSet<String> = BTreeSet::new();
    expected.insert(source_name.clone());
    expected.insert(changelog_name.clone());
    expected.insert(checksum_name.clone());

    for art in artifacts {
        if !art.is_file() {
            return Err(AppError::blocked(format!("产物文件不存在: {}", art.display())));
        }
        let name = art
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| AppError::blocked("产物文件名不是 UTF-8".to_string()))?
            .to_string();
        if is_forbidden_path(&name) {
            return Err(AppError::blocked(format!("禁止将 {name} 作为发布产物")));
        }
        expected.insert(name);
    }
    if expected.len() != artifacts.len() + 3 {
        return Err(AppError::blocked("发布文件重名或数量不符（应为 N+3）".to_string()));
    }

    // 清理 / 校验 out 目录中既有文件：只允许本次预期文件
    for entry in fs::read_dir(&out_dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .to_string_lossy()
            .to_string();
        if !expected.contains(&name) {
            return Err(AppError::blocked(format!(
                "输出目录存在非本版发布文件: {name}"
            )));
        }
    }

    // 拷贝产物
    let mut artifact_meta = Vec::new();
    for art in artifacts {
        let name = art.file_name().unwrap().to_string_lossy().to_string();
        let dest = out_dir.join(&name);
        let same = dest.exists()
            && dest.canonicalize().ok() == art.canonicalize().ok();
        if !same {
            fs::copy(art, &dest)?;
        }
        artifact_meta.push(json!({
            "name": name,
            "size": fs::metadata(&dest)?.len(),
            "sha256": sha256_file(&dest)?
        }));
    }
    // 拷贝 changelog
    let changelog_dest = out_dir.join(&changelog_name);
    if changelog.canonicalize().ok() != Some(changelog_dest.canonicalize().unwrap_or_else(|_| changelog_dest.clone())) {
        fs::copy(changelog, &changelog_dest)?;
    }

    let cfg = load_local_config(dir).ok().flatten().map(|(_, c)| c);
    let needles = cfg.as_ref().map(needles_from_config).unwrap_or_default();
    let tar_path = out_dir.join(&source_name);
    // 记录前先删旧 tar，防止自身残留干扰
    if tar_path.exists() {
        fs::remove_file(&tar_path)?;
    }
    let mut exclude_files: Vec<PathBuf> = artifacts.to_vec();
    exclude_files.push(changelog.to_path_buf());
    let file_count = build_source_tar(
        dir,
        &out_dir,
        project_name,
        &tar_path,
        &needles,
        &exclude_files,
    )?;

    // 生成校验单，覆盖除自身外全部发布文件
    let mut all_files: Vec<String> = Vec::new();
    for entry in fs::read_dir(&out_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == checksum_name {
            continue;
        }
        if entry.path().is_dir() {
            return Err(AppError::blocked("发布目录不允许子目录".to_string()));
        }
        all_files.push(name);
    }
    all_files.sort();
    let mut checksum_text = String::new();
    let mut file_meta = Vec::new();
    for name in &all_files {
        let path = out_dir.join(name);
        let hash = sha256_file(&path)?;
        let size = fs::metadata(&path)?.len();
        checksum_text.push_str(&format!("{hash}  {name}\n"));
        file_meta.push(json!({"name": name, "size": size, "sha256": hash}));
    }
    if all_files.len() + 1 != expected.len() {
        return Err(AppError::blocked(format!(
            "发布集应为 {} 件（N+3），实际 {} 件",
            expected.len(),
            all_files.len() + 1
        )));
    }
    let checksum_path = out_dir.join(&checksum_name);
    fs::write(&checksum_path, checksum_text.as_bytes())?;
    // 回读校验
    let verify_text = fs::read_to_string(&checksum_path)?;
    let lines = parse_checksum_lines(&verify_text)?;
    if lines.len() != all_files.len() {
        return Err(AppError::blocked("校验单覆盖文件数不符".to_string()));
    }
    for (hash, name) in &lines {
        let actual = sha256_file(&out_dir.join(name))?;
        if &actual != hash {
            return Err(AppError::blocked(format!("校验单回读不匹配: {name}")));
        }
    }
    file_meta.push(json!({
        "name": checksum_name,
        "size": fs::metadata(&checksum_path)?.len(),
        "sha256": sha256_file(&checksum_path)?
    }));

    Ok(json!({
        "ok": true,
        "out": out_dir.display().to_string(),
        "version": version,
        "prefix": prefix,
        "source_tar": source_name,
        "source_file_count": file_count,
        "checksum_file": checksum_name,
        "artifacts": artifact_meta,
        "files": file_meta,
        "total_files": expected.len(),
        "n_plus_3": format!("{} + 3", artifacts.len())
    }))
}