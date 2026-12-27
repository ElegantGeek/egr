use crate::doc::{extract_json_blocks, parse_header_project};
use crate::secret;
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
        for hit in secret::scan_bytes(text.as_bytes()) {
            errors.push(issue(
                "secret_in_readme",
                "README.md",
                format!("README 命中敏感规则（{hit}）"),
            ));
        }
    }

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
                "发布集与产物命名",
                "GitHub 发布",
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
        if !blocks.is_empty() {
            errors.push(issue(
                "embedded_config",
                "RELEASE.md",
                "RELEASE.md 不应内嵌配置/凭据 JSON 块",
            ));
        }
        for ph in find_placeholders(text) {
            errors.push(issue(
                "placeholder",
                "RELEASE.md",
                format!("存在未替换占位符: {ph}"),
            ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const README: &str = "# demo
> 一句话定位
## 功能
- 功能一
## 技术栈
- Rust
## 构建与运行
```bash
cargo build
```
## 使用
真实用法
## 版本与发布
- 当前版本：0.2.0
";

    const RELEASE_HEAD: &str = "# demo 发布规则（RELEASE.md）

> 发布规范：GitHub。`ONLY`。

项目标识：EG-demo

最后更新：2026-12-27　适用版本：0.2.0

## 0. 速查
## 1. 效力与覆盖
## 2. 标识与签名（红线）
## 3. 版本与构建号
## 4. 构建与门禁
## 5. 发布集与产物命名
## 6. GitHub 发布
## 7. 源码包与校验单
## 8. 发版流程（每次照做）
## 9. 发布红线
## 10. 历史坑
";

    fn codes(v: &Value) -> Vec<String> {
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn clean_unconfigured_lints() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("README.md"), README).unwrap();
        fs::write(tmp.path().join("RELEASE.md"), RELEASE_HEAD).unwrap();
        let (v, code) = lint_dir(tmp.path()).unwrap();
        assert_eq!(code, 0, "{v}");
        assert!(codes(&v).is_empty(), "{v}");
    }

    #[test]
    fn embedded_json_block_error() {
        let tmp = TempDir::new().unwrap();
        let release = format!("{RELEASE_HEAD}\n```json\n{{\"name\":\"x\"}}\n```\n");
        fs::write(tmp.path().join("README.md"), README).unwrap();
        fs::write(tmp.path().join("RELEASE.md"), release).unwrap();
        let (v, code) = lint_dir(tmp.path()).unwrap();
        assert_eq!(code, 3);
        assert!(codes(&v).contains(&"embedded_config".to_string()), "{v}");
    }

    #[test]
    fn placeholder_detected() {
        let tmp = TempDir::new().unwrap();
        let readme = README.replace("真实用法", "见 <owner> 说明");
        fs::write(tmp.path().join("README.md"), readme).unwrap();
        fs::write(tmp.path().join("RELEASE.md"), RELEASE_HEAD).unwrap();
        let (v, code) = lint_dir(tmp.path()).unwrap();
        assert_eq!(code, 3);
        assert!(codes(&v).contains(&"placeholder".to_string()), "{v}");
    }
}
