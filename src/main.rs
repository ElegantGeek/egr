mod bundle;
mod check;
mod cloud;
mod doc;
mod github;
mod lint;
mod preflight;
mod render;
mod util;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;
use util::{AppError, AppResult};

#[derive(Parser, Debug)]
#[command(name = "egr", version, about = "EGR release workflow CLI")]
struct Cli {
    /// 输出机器可读 JSON（stdout）
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// 静态校验 README.md / RELEASE.md
    Lint {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// 只读预检：项目事实、WebDAV 配置/root、gh 账号与仓库
    Preflight {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: Option<String>,
    },
    /// 从 facts JSON 渲染 README.md 与 RELEASE.md
    Render {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        facts: PathBuf,
        /// 实际写入；不加时仅 dry-run
        #[arg(long)]
        write: bool,
    },
    /// 输出 facts JSON 字段说明
    Schema,
    /// 校验私有云 root 归属
    Cloud {
        #[command(subcommand)]
        command: CloudCommands,
    },
    /// GitHub 相关操作
    Github {
        #[command(subcommand)]
        command: GithubCommands,
    },
    /// 生成源码包、拷贝发布集资产、生成并校验 SHA256SUMS
    Bundle {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        project_name: String,
        #[arg(long, default_value = "versions")]
        out: PathBuf,
        #[arg(long)]
        changelog: PathBuf,
        /// 产物文件，可重复
        #[arg(long = "artifact")]
        artifacts: Vec<PathBuf>,
    },
    /// 误传检测：本地 / Git / 源码包 / GitHub 远端
    Check {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long = "source-tar")]
        source_tars: Vec<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum CloudCommands {
    /// 校验 root 归属
    VerifyRoot {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// 上传 RELEASE.md 与 README.md 并回读校验
    SyncDocs {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// 上传版本目录并回读校验
    UploadVersion {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        from: PathBuf,
    },
    /// 清理旧 .egr-cloud.json（默认 dry-run，需 --apply）
    CleanupLegacy {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        apply: bool,
    },
    /// 对比本地与云端 RELEASE.md / README.md
    Status {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
enum GithubCommands {
    /// 查看 gh 账号、仓库和 git 信息
    Inspect {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: Option<String>,
    },
    /// 准备仓库：创建/复用 GitHub 仓库、接 origin、补 .gitignore、取消跟踪敏感文件
    Setup {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        apply: bool,
    },
    /// 本地 CHECK 后推送分支（默认 dry-run，需 --apply）
    Push {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    /// 远端误传检测
    Audit {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        branch: Option<String>,
    },
    /// 创建 tag、推送、创建 GitHub Release、回读并远程审计（默认 dry-run，需 --apply）
    Release {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        version: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long = "notes-file")]
        notes_file: PathBuf,
        #[arg(long = "asset")]
        assets: Vec<PathBuf>,
        #[arg(long)]
        apply: bool,
    },
}

struct Outcome {
    value: Value,
    code: i32,
    human: String,
}

impl Outcome {
    fn new(value: Value, code: i32, human: impl Into<String>) -> Self {
        Self {
            value,
            code,
            human: human.into(),
        }
    }
}

fn ensure_abs(p: &PathBuf) -> PathBuf {
    util::canonical_or_abs(p)
}

fn run(cli: Cli) -> AppResult<Outcome> {
    match cli.command {
        Commands::Lint { dir } => {
            let dir = ensure_abs(&dir);
            let (v, code) = lint::lint_dir(&dir)?;
            let ec = v.get("error_count").and_then(|x| x.as_u64()).unwrap_or(0);
            let wc = v.get("warning_count").and_then(|x| x.as_u64()).unwrap_or(0);
            Ok(Outcome::new(
                v,
                code,
                format!(
                    "lint {}: {} errors, {} warnings",
                    if code == 0 { "OK" } else { "FAILED" },
                    ec,
                    wc
                ),
            ))
        }
        Commands::Preflight { dir, repo } => {
            let dir = ensure_abs(&dir);
            let (v, code) = preflight::preflight(&dir, repo.as_deref())?;
            let pending = v
                .get("pending_confirmations")
                .and_then(|x| x.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Ok(Outcome::new(
                v,
                code,
                format!("preflight OK: {} 项待确认", pending),
            ))
        }
        Commands::Render { dir, facts, write } => {
            let dir = ensure_abs(&dir);
            let facts_path = if facts == PathBuf::from("-") {
                facts
            } else {
                ensure_abs(&facts)
            };
            let (v, code) = render::cmd_render(&dir, &facts_path, write)?;
            let mode = if write { "written" } else { "dry-run" };
            Ok(Outcome::new(v, code, format!("render {mode} OK")))
        }
        Commands::Schema => Ok(Outcome::new(
            render::schema(),
            0,
            render::schema().to_string(),
        )),
        Commands::Cloud { command } => match command {
            CloudCommands::VerifyRoot { dir } => {
                let dir = ensure_abs(&dir);
                let (v, code) = cloud::verify_root_command(&dir)?;
                let state = v
                    .get("state")
                    .and_then(|x| x.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                Ok(Outcome::new(v, code, format!("cloud root: {state}")))
            }
            CloudCommands::SyncDocs { dir } => {
                let dir = ensure_abs(&dir);
                let v = cloud::sync_docs(&dir)?;
                Ok(Outcome::new(v, 0, "cloud docs synced"))
            }
            CloudCommands::UploadVersion { dir, version, from } => {
                let dir = ensure_abs(&dir);
                let from = ensure_abs(&from);
                let v = cloud::upload_version(&dir, &version, &from)?;
                Ok(Outcome::new(v, 0, format!("cloud version {version} uploaded")))
            }
            CloudCommands::CleanupLegacy { dir, apply } => {
                let dir = ensure_abs(&dir);
                let v = cloud::cleanup_legacy(&dir, apply)?;
                let actions = v
                    .get("actions")
                    .and_then(|x| x.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                Ok(Outcome::new(
                    v,
                    0,
                    format!(
                        "legacy cleanup {}: {} action(s)",
                        if apply { "applied" } else { "dry-run" },
                        actions
                    ),
                ))
            }
            CloudCommands::Status { dir } => {
                let dir = ensure_abs(&dir);
                let (v, code) = cloud::status(&dir)?;
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                Ok(Outcome::new(
                    v,
                    code,
                    format!("cloud status: {}", if ok { "in sync" } else { "out of sync" }),
                ))
            }
        },
        Commands::Github { command } => match command {
            GithubCommands::Inspect { dir, repo } => {
                let dir = ensure_abs(&dir);
                let (v, code) = github::cmd_inspect(&dir, repo.as_deref());
                let ok = v.get("authenticated").and_then(|x| x.as_bool()).unwrap_or(false);
                Ok(Outcome::new(
                    v,
                    code,
                    format!("github inspect: authenticated={ok}"),
                ))
            }
            GithubCommands::Setup { dir, repo, apply } => {
                let dir = ensure_abs(&dir);
                let (v, code) = github::cmd_setup(&dir, &repo, apply)?;
                Ok(Outcome::new(
                    v,
                    code,
                    format!(
                        "github setup {}: {}",
                        if apply { "applied" } else { "dry-run" },
                        repo
                    ),
                ))
            }
            GithubCommands::Push {
                dir,
                repo,
                branch,
                apply,
            } => {
                let dir = ensure_abs(&dir);
                let (v, code) =
                    github::cmd_push(&dir, &repo, branch.as_deref(), apply)?;
                Ok(Outcome::new(
                    v,
                    code,
                    format!(
                        "github push {}: {}",
                        if apply { "applied" } else { "dry-run" },
                        repo
                    ),
                ))
            }
            GithubCommands::Audit { dir, repo, branch } => {
                let dir = ensure_abs(&dir);
                let (v, code) = github::cmd_audit(&dir, repo.as_deref(), branch.as_deref())?;
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                Ok(Outcome::new(
                    v,
                    code,
                    format!("github audit: {}", if ok { "OK" } else { "FINDINGS" }),
                ))
            }
            GithubCommands::Release {
                dir,
                repo,
                version,
                title,
                notes_file,
                assets,
                apply,
            } => {
                let dir = ensure_abs(&dir);
                let notes_file = ensure_abs(&notes_file);
                let assets = assets.iter().map(ensure_abs).collect::<Vec<_>>();
                let (v, code) = github::cmd_release(
                    &dir,
                    &repo,
                    &version,
                    title.as_deref(),
                    &notes_file,
                    &assets,
                    apply,
                )?;
                Ok(Outcome::new(
                    v,
                    code,
                    format!(
                        "github release {}: v{}",
                        if apply { "applied" } else { "dry-run" },
                        version
                    ),
                ))
            }
        },
        Commands::Bundle {
            dir,
            version,
            prefix,
            project_name,
            out,
            changelog,
            artifacts,
        } => {
            let dir = ensure_abs(&dir);
            let changelog = ensure_abs(&changelog);
            let artifacts = artifacts.iter().map(ensure_abs).collect::<Vec<_>>();
            let v = bundle::cmd_bundle(
                &dir,
                &version,
                &prefix,
                &project_name,
                &out,
                &artifacts,
                &changelog,
            )?;
            let total = v.get("total_files").and_then(|x| x.as_u64()).unwrap_or(0);
            Ok(Outcome::new(
                v,
                0,
                format!("bundle OK: {total} files (N+3)"),
            ))
        }
        Commands::Check {
            dir,
            repo,
            branch,
            source_tars,
        } => {
            let dir = ensure_abs(&dir);
            let source_tars = source_tars.iter().map(ensure_abs).collect::<Vec<_>>();
            let (v, code) =
                check::cmd_check(&dir, repo.as_deref(), branch.as_deref(), &source_tars)?;
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            Ok(Outcome::new(
                v,
                code,
                if ok {
                    "CHECK OK".to_string()
                } else {
                    "CHECK FAILED: findings found".to_string()
                },
            ))
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_mode = cli.json;
    match run(cli) {
        Ok(out) => {
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&out.value).unwrap_or_else(|_| "{}".to_string()));
            } else {
                println!("{}", out.human);
            }
            ExitCode::from(out.code as u8)
        }
        Err(AppError { code, message }) => {
            if json_mode {
                let v = json!({"ok": false, "error": message, "code": code});
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".to_string()));
            } else {
                eprintln!("egr: {message}");
            }
            ExitCode::from(code as u8)
        }
    }
}