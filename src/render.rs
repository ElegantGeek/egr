use crate::doc::{
    extract_github_repo_from_text, load_local_config, parse_header_project, read_release_file,
    sha256_bytes, validate_webdav_config, write_normal_file, write_private_file, WebDavConfig,
};
use crate::lint;
use crate::util::{AppError, AppResult};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct WebDavFacts {
    pub url: String,
    pub user: String,
    pub password: String,
    pub root: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Facts {
    pub name: Option<String>,
    pub tagline: Option<String>,
    pub identifier: Option<String>,
    pub version: Option<String>,
    pub package_name: Option<String>,
    pub entry_class: Option<String>,
    pub features: Vec<String>,
    pub stack: Vec<String>,
    pub directories: Vec<String>,
    pub install: Option<String>,
    pub build: Option<String>,
    pub run: Option<String>,
    pub test: Option<String>,
    pub usage: Option<String>,
    pub repo_url: Option<String>,
    pub artifact_kind: Option<String>,
    pub artifact_prefix: Option<String>,
    pub targets: Vec<String>,
    pub version_file: Option<String>,
    pub version_field: Option<String>,
    pub build_number_field: Option<String>,
    pub signing: Option<String>,
    pub extra_gates: Vec<String>,
    pub cloud_share_url: Option<String>,
    pub webdav: Option<WebDavFacts>,
    pub last_updated: Option<String>,
    pub other_destination: Option<String>,
}

fn now_date_utc() -> String {
    // Howard Hinnant's civil_from_days; UTC date is enough for document timestamps.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn random_suffix() -> String {
    let mut bytes = [0u8; 4];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        if std::io::Read::read_exact(&mut f, &mut bytes).is_ok() {
            return bytes.iter().map(|b| format!("{b:02X}")).collect();
        }
    }
    let seed = format!(
        "{}:{}:{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let hash = sha256_bytes(seed.as_bytes());
    hash.chars().take(8).collect::<String>().to_uppercase()
}

fn sanitize_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_lowercase();
    if trimmed.is_empty() {
        "proj".to_string()
    } else {
        trimmed
    }
}

fn non_empty_opt(v: &Option<String>) -> Option<String> {
    v.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn require_opt(v: &Option<String>, field: &str) -> AppResult<String> {
    non_empty_opt(v).ok_or_else(|| AppError::blocked(format!("facts 缺少必填字段: {field}")))
}

fn bullets(items: &[String], fallback: &str) -> String {
    if items.is_empty() {
        format!("- {fallback}")
    } else {
        items
            .iter()
            .map(|s| format!("- {}", s.trim()))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn command_lines(facts: &Facts) -> String {
    let mut lines = Vec::new();
    if let Some(v) = non_empty_opt(&facts.install) {
        lines.push(format!("# 安装依赖\n{v}"));
    }
    if let Some(v) = non_empty_opt(&facts.build) {
        lines.push(format!("# 构建\n{v}"));
    }
    if let Some(v) = non_empty_opt(&facts.run) {
        lines.push(format!("# 运行\n{v}"));
    }
    if let Some(v) = non_empty_opt(&facts.test) {
        lines.push(format!("# 测试 / 校验\n{v}"));
    }
    if lines.is_empty() {
        lines.push("# 构建\n（待填写）".to_string());
    }
    lines.join("\n\n")
}

fn render_readme(
    name: &str,
    tagline: &str,
    version: &str,
    facts: &Facts,
    repo_url: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {name}\n> {tagline}\n\n"));
    out.push_str("## 功能\n");
    out.push_str(&bullets(&facts.features, "待补充功能说明"));
    out.push_str("\n\n## 技术栈 / 目录\n");
    let stack = if facts.stack.is_empty() {
        "待补充".to_string()
    } else {
        facts.stack.join("、")
    };
    let dirs = if facts.directories.is_empty() {
        "待补充".to_string()
    } else {
        facts.directories.join("、")
    };
    out.push_str(&format!("- 技术栈：{stack}\n- 关键目录：{dirs}\n\n"));
    out.push_str("## 构建与运行\n```bash\n");
    out.push_str(&command_lines(facts));
    out.push_str("\n```\n\n## 使用\n");
    let usage = non_empty_opt(&facts.usage).unwrap_or_else(|| "见项目内使用说明。".to_string());
    out.push_str(&usage);
    out.push_str("\n\n## 版本与发布\n");
    out.push_str(&format!("- 当前版本：{version}\n"));
    let download = match repo_url {
        Some(u) if !u.trim().is_empty() => {
            format!("GitHub Releases：{}/releases", u.trim_end_matches('/'))
        }
        _ => "见项目产物说明".to_string(),
    };
    out.push_str(&format!("- 产物 / 下载：{download}\n"));
    if let Some(share) = non_empty_opt(&facts.cloud_share_url) {
        out.push_str(&format!("- 123 云盘分享：{share}\n"));
    }
    out
}

fn render_release(
    name: &str,
    identifier: &str,
    version: &str,
    last_updated: &str,
    facts: &Facts,
    cfg: &WebDavConfig,
    repo_url: Option<&str>,
    prefix: &str,
) -> String {
    let package = non_empty_opt(&facts.package_name).unwrap_or_else(|| "无".to_string());
    let entry_class = non_empty_opt(&facts.entry_class).unwrap_or_else(|| "无".to_string());
    let artifact_kind = non_empty_opt(&facts.artifact_kind).unwrap_or_else(|| "产物".to_string());
    let targets = if facts.targets.is_empty() {
        "默认目标".to_string()
    } else {
        facts.targets.join("、")
    };
    let version_file = non_empty_opt(&facts.version_file).unwrap_or_else(|| "版本文件".to_string());
    let version_field = non_empty_opt(&facts.version_field).unwrap_or_else(|| "version".to_string());
    let build_number_field =
        non_empty_opt(&facts.build_number_field).unwrap_or_else(|| "buildNumber".to_string());
    let signing = non_empty_opt(&facts.signing)
        .unwrap_or_else(|| "签名信息仅保存在本地（待补充指纹）".to_string());
    let build_cmd = non_empty_opt(&facts.build).unwrap_or_else(|| "（项目构建命令）".to_string());
    let test_cmd = non_empty_opt(&facts.test).unwrap_or_else(|| "（项目测试 / 校验命令）".to_string());
    let configured = !cfg.is_unconfigured();
    let root_text = if configured {
        format!("{}　私有云根：{}/", identifier, cfg.root)
    } else {
        format!("{identifier}　私有云根：未配置")
    };
    let root_display = if configured {
        format!("`{}/`", cfg.root)
    } else {
        "未配置".to_string()
    };
    let repo_display = repo_url
        .map(|u| format!("[{u}]({u})"))
        .unwrap_or_else(|| "未启用".to_string());
    let repo_slug = repo_url
        .and_then(|u| {
            let rest = u.trim_end_matches('/').strip_prefix("https://github.com/")?;
            let mut it = rest.trim_end_matches(".git").split('/');
            let owner = it.next()?;
            let repo = it.next()?;
            if owner.is_empty() || repo.is_empty() {
                None
            } else {
                Some(format!("{owner}/{repo}"))
            }
        });
    let config_json = format!(
        "{{\n  \"project\": {},\n  \"url\": {},\n  \"user\": {},\n  \"password\": {},\n  \"root\": {}\n}}",
        serde_json::to_string(&identifier).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&cfg.url).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&cfg.user).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&cfg.password).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&cfg.root).unwrap_or_else(|_| "\"\"".into())
    );
    let mut extra_gates = String::new();
    for (i, gate) in facts.extra_gates.iter().enumerate() {
        extra_gates.push_str(&format!("{}. {}\n", 5 + i, gate.trim()));
    }
    let gates = if extra_gates.is_empty() {
        String::new()
    } else {
        extra_gates
    };
    let other_dest = non_empty_opt(&facts.other_destination)
        .unwrap_or_else(|| "暂无；如启用其他商店 / 镜像，在此补充 tag 与资产清单。".to_string());
    let github_status_text = if repo_slug.is_some() { "启用" } else { "未启用" };
    let cloud_heading_status = if configured {
        "必选，仅本项目"
    } else {
        "未配置，仅本地未同步云端"
    };

    let github_section = if let (Some(url), Some(slug)) = (repo_url, repo_slug.as_deref()) {
        format!(
            r#"### 6.2 GitHub（已启用，走 `egr github` / `gh`）
- 仓库 {url}（public，main）；全名 `{slug}`，owner 取用户已确认的当前 `gh` 登录账号。
- 预检：`egr github inspect --dir . --json`；创建 / 接远端：`egr github setup --dir . --repo {slug} --apply --json`（先确认账号与仓库；已存在且归属本项目才对接）。
- 推送前本地 `egr check --dir . --repo {slug} --json` 必过；推送：`egr github push --dir . --repo {slug} --apply --json`；远端审计：`egr github audit --dir . --repo {slug} --json`。
- 已有仓库直接对接；未建按确认结果创建 public main 并接远端；只调 `gh` / `git`，不写 token。
- 每版一个 Release，资产与版本目录同批同 SHA-256：`egr github release --dir . --repo {slug} --version {version} --notes-file {prefix}-CHANGELOG-v{version}.md --asset 发布集文件 --apply --json`（每个发布集文件各传一个 `--asset`）；回读与远端 `CHECK` 由 `egr` 执行。
- 清理 / 改写历史须用户单独确认，不自动强推。
"#
        )
    } else {
        String::new()
    };
    let other_number = if repo_slug.is_some() { "6.3" } else { "6.2" };
    let github_workflow = if let Some(slug) = repo_slug.as_deref() {
        format!(
            "7. （有 GitHub）`egr check --dir . --repo {slug} --json` → `egr github push --dir . --repo {slug} --apply --json` → `egr github release ... --apply --json` → 远端 `egr github audit --dir . --repo {slug} --json`，命中即停并报告。\n"
        )
    } else {
        "7. （未启用 GitHub）跳过。\n".to_string()
    };
    let other_workflow = format!(
        "8. （有其他目的地）按 §{other_number} 上传回读。\n"
    );
    let cloud_table_status = if configured {
        "必选，本项目专属"
    } else {
        "未配置，仅本地未同步云端"
    };
    let cloud_root_rule = if configured {
        format!(
            "`{}/` 本项目独占（非空，禁 WebDAV 根）；读写前仅核对 `root/RELEASE.md` 首部「项目标识」= 本项目标识，缺 / 不等即他项目占用，除该字段外不读不改并另建专属 root（空目录才可上传 `RELEASE.md` 占位）。由 `egr cloud verify-root --dir . --json` 程序校验。",
            cfg.root
        )
    } else {
        "未配置 WebDAV：仅本地，不创建云端目录；补齐 `webdav` 配置后再启用云端同步。".to_string()
    };

    format!(
        r#"# {name} 发布规则（RELEASE.md）

> 发布规范：私有云（含内嵌 WebDAV 配置）+ GitHub。`ONLY`。

项目标识：{root_text}

最后更新：{last_updated}　适用版本：{version}

## 0. 速查
| 项 | 值 |
|---|---|
| 项目名 / 包名 | {name} / {package} |
| 产物 / 源码仓库 | {artifact_kind}（{targets}） / {repo_display} |
| 版本文件 / 构建校验 | `{version_file}`（`{version_field}` / `{build_number_field}`） / `{build_cmd}` |
| 私有云根（本项目专属） | {root_display} |
| 发布目的地 | 私有云 WebDAV（{cloud_table_status}）；GitHub（{github_status_text}，gh CLI） |
| tag / 前缀 / 签名 | `v{version}` / `{prefix}` / `{signing}`（签名只在本地） |

## 1. 效力与覆盖
本项目无特殊需求，沿用 EGR 通用需求。

## 2. 标识与签名（红线）
- 应用名 / 包名 / 入口类：{name} / {package} / {entry_class}
- 签名：{signing}
- 包名与签名证书定下不改（变更 = 换应用，需卸载重装、数据全丢）。

## 3. 版本与构建号
- `MAJOR.MINOR.PATCH`：修复 patch+1；新功能 minor+1（patch 归零）；破坏性 major+1。
- 写在 `{version_file}` 的 `{version_field}` / `{build_number_field}`；构建号 / versionCode 每次出包 +1、只增不减。
- 以 `versions/` 目录名为准，撞号顺延；一次改动一个版本号。

## 4. 构建与门禁
```bash
{build_cmd}
{test_cmd}
```
门禁（缺一不发）：
1. 单测 / 校验全绿（无测试则构建 + 核心冒烟，标「未验证」）。
2. 包名、版本名、构建号 = 计划值；正式签名指纹一致。
3. 产物只含正式代码（无调试 / 预览 / 测试资源）。
4. 体积与上版同量级（±30% 在 CHANGELOG 说明）。
{gates}
## 5. 云端目录与发布集
```text
{root_cloud_tree}
```
{cloud_root_rule}
每版 `versions/{version}/` = N 产物 + 源码包 + CHANGELOG + SHA256SUMS = N+3（N=0 删产物行）：
| 文件 | 命名 |
|---|---|
| 产物 ×N | `{prefix}-Artifact-v{version}-目标.ext` |
| 源码包 | `{prefix}-Source-v{version}.tar.gz` |
| 本版说明 | `{prefix}-CHANGELOG-v{version}.md` |
| 校验单 | `{prefix}-SHA256SUMS-v{version}.txt` |

## 6. 发布目的地
### 6.1 私有云 WebDAV（{cloud_heading_status}）
本地 `RELEASE.md` 内嵌配置（`chmod 600`，`.gitignore` 排除；明文允许，绝不公开）：
```json
{config_json}
```
- `{root_cloud_tree_top}` 非空且仅属本项目（禁 WebDAV 根或他项目目录）；上传前仅核对 `root/RELEASE.md` 首部「项目标识」= 项目标识，由 `egr cloud verify-root` 执行。
- 同步两份文档：`egr cloud sync-docs --dir . --json`；上传版本目录：`egr cloud upload-version --dir . --version {version} --from versions/{version} --json`（校验单最后上传，回读哈希并核对文件数）。
{github_section}### {other_number} 其他目的地（可选，不用整段删）
{other_dest}

## 7. 源码包与校验单
- 源码包：`tar.gz`，单一根 `{name}/`，保留可执行权限与空目录；排除 `build/ .gradle/ .kotlin/ target/ node_modules/ __pycache__/ .git/ .idea/ .DS_Store dist/ versions/ *.apk *.aab *.ipa *.zip *.tar.gz keystore.properties local.properties keys/ *.jks *.keystore creds*.json .curlrc-* *.log *.iml` 及 `RELEASE.md`、`.egr-cloud.json`、本次产物与 changelog；自检：tar 清单无禁用项 → 内容搜 `C` 的 `password` / `url` / `user` 与密钥命中 0 → 顶层目录正确。由 `egr bundle` / `egr check` 执行。
- 校验单：两列 `SHA-256  文件名`（两个空格、小写），覆盖同目录除自身外全部发布文件，无路径 / 注释 / 自身；最后生成上传；回读下载到临时目录核对。由 `egr` 执行。

## 8. 发版流程（每次照做）
1. 对齐版本：读 `versions/` 与版本字段，定新版本与构建号（撞号顺延）。
2. 构建并过 §4 门禁。
3. 写 `{prefix}-CHANGELOG-v{version}.md`（改动、大小、SHA-256、测试、风险 / 未验证）。
4. 打包：`egr bundle --dir . --version {version} --prefix {prefix} --project-name "{name}" --out versions/{version} --changelog 本版说明路径 --artifact 产物路径... --json` → 源码包自检、生成校验单并核对 N+3。
5. 上传：`egr cloud upload-version --dir . --version {version} --from versions/{version} --json` → 回读逐文件比对 → 恰好 N+3 件。
6. 更新 `README.md`：本地合并 → `egr cloud sync-docs --dir . --json`；有 GitHub 先过本地 `CHECK` 再推 → 读回；旧条目保留。
{github_workflow}{other_workflow}9. 汇报纯文字：版本、文件名、大小、SHA-256、云端位置与链接、误传检测、校验结果、未验证项。

## 9. 发布红线
- 已发布版本目录不删不改；同版重传只覆盖同名文件。
- `SEC`
- 校验单 / 源码包按 §7，回读必过；任一步失败即停，说明失败点 / 已完成 / 影响范围。
- 包名 / 签名证书定下不改；变更须用户确认并说明卸载重装。
- `root/` 非空、通过 `root/RELEASE.md` 首部项目标识归属校验且仅属本项目；被占 / 不明另建，除该字段外不读不改他人文件。
- 文档只写 `README.md`、`RELEASE.md`；发版产物只通过 `egr bundle` 生成 `versions/<v>/` 发布集；RELEASE 含配置与口令，只存本地（`chmod 600`）+ 私有云，绝不公开；`CHECK` 全过，命中即停。

## 10. 历史坑
| 版本 | 坑 | 现状 |
|---|---|---|
| — | 暂无 | — |
"#,
        root_cloud_tree = if configured {
            format!(
                "{0}/\n├── README.md\n├── RELEASE.md        # 本规则 + 私有云配置（明文允许，仅本地 + 私有云）\n└── versions/\n    └── {1}/    # 保留，不删不改",
                cfg.root, version
            )
        } else {
            "未配置（仅本地；不创建云端目录）".to_string()
        },
        root_cloud_tree_top = if configured {
            format!("{}/", cfg.root)
        } else {
            "私有云根".to_string()
        },
    )
}

pub fn cmd_render(dir: &Path, facts_path: &Path, write_flag: bool) -> AppResult<(Value, i32)> {
    let facts_text = if facts_path == Path::new("-") {
        use std::io::Read;
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        fs::read_to_string(facts_path).map_err(|e| {
            AppError::exec(format!("读取 facts 文件失败 {}: {e}", facts_path.display()))
        })?
    };
    let facts: Facts = serde_json::from_str(&facts_text)
        .map_err(|e| AppError::blocked(format!("facts JSON 解析失败: {e}")))?;

    let name = require_opt(&facts.name, "name")?;
    let tagline = require_opt(&facts.tagline, "tagline")?;
    let version = require_opt(&facts.version, "version")?;
    if facts.features.is_empty() {
        return Err(AppError::blocked("facts 缺少必填字段: features（至少 1 项）".to_string()));
    }
    if non_empty_opt(&facts.usage).is_none() {
        return Err(AppError::blocked("facts 缺少必填字段: usage".to_string()));
    }
    if non_empty_opt(&facts.build).is_none() {
        return Err(AppError::blocked("facts 缺少必填字段: build".to_string()));
    }

    let existing_doc = read_release_file(dir)?;
    let existing_identifier = existing_doc.as_deref().and_then(parse_header_project);
    let existing_cfg: Option<WebDavConfig> = load_local_config(dir)?.map(|(_, cfg)| cfg);
    let existing_repo_url = existing_doc
        .as_deref()
        .and_then(extract_github_repo_from_text);

    let explicit_identifier = non_empty_opt(&facts.identifier);
    if let (Some(existing), Some(explicit)) = (&existing_identifier, &explicit_identifier) {
        if existing != explicit {
            return Err(AppError::blocked(format!(
                "项目标识已固定为 {existing}，facts 却给出 {explicit}；禁止变更"
            )));
        }
    }
    let repo_url = non_empty_opt(&facts.repo_url).or(existing_repo_url);
    let resolved_identifier = existing_identifier
        .clone()
        .or(explicit_identifier)
        .or_else(|| repo_url.clone());
    let identifier_pending = resolved_identifier.is_none() && !write_flag;
    let identifier = match resolved_identifier {
        Some(id) => id,
        None if write_flag => {
            format!("EG-{}-{}", sanitize_slug(&name), random_suffix())
        }
        None => format!("EG-{}-PENDING0", sanitize_slug(&name)),
    };

    let cfg = if let Some(wd) = &facts.webdav {
        WebDavConfig {
            project: identifier.clone(),
            url: wd.url.trim().to_string(),
            user: wd.user.trim().to_string(),
            password: wd.password.clone(),
            root: wd.root.trim().to_string(),
        }
    } else if let Some(old) = &existing_cfg {
        let mut c = old.clone();
        c.project = identifier.clone();
        c
    } else {
        WebDavConfig::unconfigured(&identifier)
    };
    let cfg_errors = validate_webdav_config(&cfg, Some(&identifier));
    if !cfg_errors.is_empty() {
        return Err(AppError::blocked(format!(
            "WebDAV 配置非法: {}",
            cfg_errors.join("; ")
        )));
    }
    if let Some(existing) = &existing_cfg {
        if existing.is_unconfigured() != cfg.is_unconfigured()
            && !existing.is_unconfigured()
            && cfg.is_unconfigured()
        {
            return Err(AppError::blocked(
                "已有 WebDAV 配置，禁止在未显式提供 webdav 字段时清空".to_string(),
            ));
        }
    }

    let prefix = non_empty_opt(&facts.artifact_prefix).unwrap_or_else(|| sanitize_slug(&name));
    if prefix.contains('/') || prefix.contains('\\') || prefix.trim().is_empty() {
        return Err(AppError::blocked("artifact_prefix 非法".to_string()));
    }
    let last_updated = non_empty_opt(&facts.last_updated).unwrap_or_else(now_date_utc);

    let readme = render_readme(
        &name,
        &tagline,
        &version,
        &facts,
        repo_url.as_deref(),
    );
    let release = render_release(
        &name,
        &identifier,
        &version,
        &last_updated,
        &facts,
        &cfg,
        repo_url.as_deref(),
        &prefix,
    );

    let readme_path = dir.join("README.md");
    let release_path = dir.join("RELEASE.md");
    let mut warnings = Vec::new();
    if cfg.is_unconfigured() {
        warnings.push("未配置 WebDAV：当前仅本地，未同步云端");
    }
    if !write_flag {
        return Ok((
            json!({
                "ok": true,
                "dry_run": true,
                "written": [],
                "would_write": [readme_path.display().to_string(), release_path.display().to_string()],
                "identifier": if identifier_pending { Value::Null } else { json!(identifier) },
                "identifier_pending": identifier_pending,
                "version": version,
                "github_enabled": repo_slug(&repo_url).is_some(),
                "warnings": warnings,
                "readme_sha256": sha256_bytes(readme.as_bytes()),
                "release_sha256": if identifier_pending { Value::Null } else { json!(sha256_bytes(release.as_bytes())) }
            }),
            0,
        ));
    }

    write_normal_file(&readme_path, readme.as_bytes())?;
    write_private_file(&release_path, release.as_bytes())?;
    let (lint_json, lint_code) = lint::lint_dir(dir)?;
    Ok((
        json!({
            "ok": lint_code == 0,
            "dry_run": false,
            "written": [readme_path.display().to_string(), release_path.display().to_string()],
            "identifier": identifier,
            "version": version,
            "github_enabled": repo_slug(&repo_url).is_some(),
            "warnings": warnings,
            "lint": lint_json
        }),
        if lint_code == 0 { 0 } else { 3 },
    ))
}

fn repo_slug(repo_url: &Option<String>) -> Option<String> {
    let u = repo_url.as_deref()?;
    let rest = u.trim_end_matches('/').strip_prefix("https://github.com/")?;
    let mut it = rest.trim_end_matches(".git").split('/');
    let owner = it.next()?;
    let repo = it.next()?;
    if owner.is_empty() || repo.is_empty() {
        None
    } else {
        Some(format!("{owner}/{repo}"))
    }
}

pub fn schema() -> Value {
    json!({
        "name": "项目名（必填）",
        "tagline": "一句话定位（必填）",
        "version": "x.y.z（必填）",
        "identifier": "项目标识；已有 RELEASE 时沿用旧值，新项目有仓库地址可用仓库 URL，否则省略由 CLI 生成 EG-<name>-<8位随机>",
        "package_name": "包名 / 无",
        "entry_class": "入口类 / 无",
        "features": ["实际功能（至少 1 项）"],
        "stack": ["技术栈"],
        "directories": ["关键目录"],
        "install": "安装依赖命令",
        "build": "构建命令（必填）",
        "run": "运行命令",
        "test": "测试 / 校验命令",
        "usage": "真实用法与示例（必填）",
        "repo_url": "https://github.com/<owner>/<repo>（可选，也决定是否启用 GitHub 段）",
        "artifact_kind": "apk / 网页 / CLI / 模块 zip 等",
        "artifact_prefix": "产物前缀；省略按项目名生成",
        "targets": ["目标平台"],
        "version_file": "版本文件路径",
        "version_field": "版本字段",
        "build_number_field": "构建号字段",
        "signing": "keystore / alias / 证书 SHA-256 指纹（仅本地说明）",
        "extra_gates": ["项目特有门禁（可选）"],
        "cloud_share_url": "123 云盘分享链接（仅用户提供时填）",
        "webdav": {"url": "https://...", "user": "账号", "password": "密码", "root": "专属非空 root"},
        "last_updated": "YYYY-MM-DD；省略用今天",
        "other_destination": "其他目的地说明（可选）"
    })
}