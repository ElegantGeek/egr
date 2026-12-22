use crate::doc::{
    extract_json_blocks, parse_header_project, parse_webdav_config_from_doc, validate_webdav_config,
};
use crate::util::AppResult;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
struct Issue {
    code: String,
    file: String,
    message: String,
}

impl Issue {
    fn to_json(&self) -> Value {
        json!({"code": self.code, "file": self.file, "message": self.message})
    }
}

fn chinese_or_placeholder(inner: &str) -> bool {
    if inner.is_empty() || inner.len() > 120 {
        return false;
    }
    if inner.starts_with('/') || inner.starts_with('!') || inner.starts_with('?') {
        return false;
    }
    if inner.contains("http://") || inner.contains("https://") {
        return false;
    }
    if inner.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return true;
    }
    let lower = inner.to_ascii_lowercase();
    let named = [
        "prefix",
        "version",
        "project",
        "root",
        "owner",
        "repo",
        "path",
        "file",
        "branch",
        "target",
        "asset",
        "tag",
        "url",
        "user",
        "password",
        "webdav",
        "keystore",
        "alias",
        "command",
        "sha256",
        "name",
        "id",
    ];
    if lower.contains("...") || lower.contains("x.y.z") || lower.contains("yyyy-mm-dd") {
        return true;
    }
    named.iter().any(|n| lower == *n || lower.contains(&format!("<{n}>")))
}

fn find_placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'<' {
                if let Some(rel) = line[i + 1..].find('>') {
                    let inner = &line[i + 1..i + 1 + rel];
                    if chinese_or_placeholder(inner) {
                        found.push(format!("<{inner}>"));
                    }
                    i = i + 1 + rel + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    found.sort();
    found.dedup();
    found
}

fn issue(code: &str, file: &str, message: impl Into<String>) -> Issue {
    Issue {
        code: code.to_string(),
        file: file.to_string(),
        message: message.into(),
    }
}

fn has_heading(text: &str, keyword: &str) -> bool {
    text.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with("## ") && t.contains(keyword)
    })
}

fn check_required_headings(text: &str, file: &str, keywords: &[&str], errors: &mut Vec<Issue>) {
    for kw in keywords {
        if !has_heading(text, kw) {
            errors.push(issue("missing_section", file, format!("缺少小节: {kw}")));
        }
    }
}

fn extract_line_value(text: &str, marker: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(pos) = line.find(marker) {
            let rest = &line[pos + marker.len()..];
            let first = rest.split_whitespace().next()?.trim();
            if !first.is_empty() {
                return Some(first.to_string());
            }
        }
    }
    None
}

pub fn lint_dir(dir: &Path) -> AppResult<(Value, i32)> {
    let mut errors: Vec<Issue> = Vec::new();
    let mut warnings: Vec<Issue> = Vec::new();

    let readme_path = dir.join("README.md");
    let release_path = dir.join("RELEASE.md");

    let readme = fs::read_to_string(&readme_path).ok();
    let release = fs::read_to_string(&release_path).ok();
    if readme.is_none() {
        errors.push(issue("missing_file", "README.md", "缺少 README.md"));
    }
    if release.is_none() {
        errors.push(issue("missing_file", "RELEASE.md", "缺少 RELEASE.md"));
    }

    if let Some(text) = &readme {
        if text.trim().is_empty() {
            errors.push(issue("empty_file", "README.md", "README.md 为空"));
        }
        if !text.trim_start().starts_with("# ") {
            errors.push(issue("title", "README.md", "README.md 需要一级标题"));
        }
        check_required_headings(
            text,
            "README.md",
            &["功能", "技术栈", "构建与运行", "使用", "版本与发布"],
            &mut errors,
        );
        for forbidden in ["RELEASE.md", ".egr-cloud.json"] {
            if text.contains(forbidden) {
                errors.push(issue(
                    "readme_forbidden",
                    "README.md",
                    format!("README 不应提及 {forbidden}"),
                ));
            }
        }
        for ph in find_placeholders(text) {
            errors.push(issue(
                "placeholder",
                "README.md",
                format!("存在未替换占位符: {ph}"),
            ));
        }
    }

    let mut cfg = None;
    if let Some(text) = &release {
        if text.trim().is_empty() {
            errors.push(issue("empty_file", "RELEASE.md", "RELEASE.md 为空"));
        }
        if !text.trim_start().starts_with("# ") {
            errors.push(issue("title", "RELEASE.md", "RELEASE.md 需要一级标题"));
        }
        check_required_headings(
            text,
            "RELEASE.md",
            &[
                "速查",
                "效力与覆盖",
                "标识与签名",
                "版本与构建号",
                "构建与门禁",
                "云端目录与发布集",
                "发布目的地",
                "源码包与校验单",
                "发版流程",
                "发布红线",
                "历史坑",
            ],
            &mut errors,
        );
        if text.contains("<!--") || text.contains("-->") {
            errors.push(issue(
                "comment_leftover",
                "RELEASE.md",
                "存在未清理的 HTML 注释",
            ));
        }
        let header_project = parse_header_project(text);
        if header_project.is_none() {
            errors.push(issue(
                "missing_project_id",
                "RELEASE.md",
                "缺少首部「项目标识」",
            ));
        }
        let blocks = extract_json_blocks(text);
        if blocks.len() != 1 {
            errors.push(issue(
                "json_block_count",
                "RELEASE.md",
                format!("内嵌 WebDAV JSON 块应只有 1 个，实际 {} 个", blocks.len()),
            ));
        }
        for ph in find_placeholders(text) {
            errors.push(issue(
                "placeholder",
                "RELEASE.md",
                format!("存在未替换占位符: {ph}"),
            ));
        }
        match parse_webdav_config_from_doc(text) {
            Ok(parsed) => {
                let cfg_errors = validate_webdav_config(&parsed, header_project.as_deref());
                if parsed.is_unconfigured() {
                    warnings.push(issue(
                        "cloud_unconfigured",
                        "RELEASE.md",
                        "未配置 WebDAV：当前仅本地，未同步云端",
                    ));
                }
                for e in cfg_errors {
                    errors.push(issue("webdav_config", "RELEASE.md", e));
                }
                cfg = Some(parsed);
            }
            Err(e) => errors.push(issue("webdav_config", "RELEASE.md", e)),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::metadata(&release_path) {
                let mode = meta.permissions().mode() & 0o777;
                if mode != 0o600 {
                    warnings.push(issue(
                        "release_perm",
                        "RELEASE.md",
                        format!("RELEASE.md 权限为 {:o}，应为 600", mode),
                    ));
                }
            }
        }
    }

    if let Some(readme_text) = &readme {
        if let Some(cfg) = &cfg {
            for (label, value) in cfg.secret_values() {
                if value.len() >= 3 && readme_text.contains(&value) {
                    errors.push(issue(
                        "secret_in_readme",
                        "README.md",
                        format!("README 出现 RELEASE 配置值（{label}）"),
                    ));
                }
            }
        }
    }

    if let (Some(r), Some(d)) = (&readme, &release) {
        let readme_version = extract_line_value(r, "当前版本：");
        let release_version = extract_line_value(d, "适用版本：");
        if let (Some(rv), Some(dv)) = (readme_version, release_version) {
            if rv != dv {
                errors.push(issue(
                    "version_mismatch",
                    "README.md/RELEASE.md",
                    format!("README 当前版本({rv}) 与 RELEASE 适用版本({dv}) 不一致"),
                ));
            }
        }
    }

    if dir.join(".git").exists() {
        let gitignore = fs::read_to_string(dir.join(".gitignore")).unwrap_or_default();
        for need in ["RELEASE.md", ".egr-cloud.json"] {
            if !gitignore.lines().any(|l| l.trim() == need) {
                warnings.push(issue(
                    "gitignore",
                    ".gitignore",
                    format!(".gitignore 未包含 {need}"),
                ));
            }
        }
    }

    let ok = errors.is_empty();
    Ok((
        json!({
            "ok": ok,
            "dir": dir.display().to_string(),
            "errors": errors.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "warnings": warnings.iter().map(Issue::to_json).collect::<Vec<_>>(),
            "error_count": errors.len(),
            "warning_count": warnings.len()
        }),
        if ok { 0 } else { 3 },
    ))
}