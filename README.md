# egr

EGR 发布流程 CLI：把发布文档渲染、WebDAV 同步、源码包与校验单、GitHub 发布和误传检测做成确定性命令，供 `egr` skill 调度使用。

## 构建安装

```bash
cargo build --release
install -m 755 target/release/egr ~/.local/bin/egr
```

## 约定

- 所有命令支持全局 `--json`，stdout 输出 JSON，进度与错误信息不混入 stdout。
- 退出码：`0` 成功 / `1` 执行错误 / `2` 待用户确认（`preflight`）/ `3` 规则阻断或检测命中。
- 所有目录参数默认当前目录 `.`。
- 凭据只从 `RELEASE.md` 内嵌 JSON 读取，任何命令输出均不打印 `url/user/password` 原值。

## 子命令

```text
egr lint       --dir .                          # 静态校验 README.md / RELEASE.md
egr preflight  --dir . [--repo owner/repo]      # 只读预检：项目/云/GitHub 待确认项
egr schema                                      # facts JSON 字段说明
egr render     --dir . --facts <facts.json> [--write]   # 默认 dry-run，--write 落盘
egr bundle     --dir . --version <v> --prefix <p> --project-name <名> \
               --out versions/<v> --changelog <md> --artifact <文件>...
egr check      --dir . [--repo owner/repo] [--branch main] [--source-tar <tar.gz>...]
egr cloud verify-root       --dir .
egr cloud sync-docs         --dir .
egr cloud upload-version    --dir . --version <v> --from versions/<v>
egr cloud cleanup-legacy    --dir . [--apply]
egr cloud status            --dir .
egr github inspect          --dir . [--repo owner/repo]
egr github setup            --dir . --repo owner/repo [--apply]
egr github push             --dir . --repo owner/repo [--branch main] [--apply]
egr github audit            --dir . [--repo owner/repo] [--branch main]
egr github release          --dir . --repo owner/repo --version <v> \
                            --notes-file <md> --asset <文件>... [--apply]
```

## 实现要点

- `render`：从 facts JSON 生成 `README.md` 与 `RELEASE.md`（自动 `chmod 600`），保留既有项目标识与配置，禁止改标识；产物落盘后自动跑 `lint`。
- `cloud`：WebDAV root 归属校验只看云端 `<root>/RELEASE.md` 首部「项目标识」；占用 / 不可达阻断；上传按 `RELEASE.md` → `README.md`、版本目录校验单最后并回读哈希。
- `bundle`：源码包单一顶层目录，排除构建产物、`RELEASE.md`、`.egr-cloud.json`、`versions/` 与本次发布文件；自检 tar 内无禁止项、无凭据命中；生成并校验 `N+3` 发布集与 `SHA256SUMS`。
- `check`：本地工作区 + Git 跟踪 / 历史 + `.gitignore` + 源码包 + GitHub 默认分支树 / Release 资产 / 远端 tarball 全量扫描；命中即退出 3。
- `github release`：本地 CHECK 必过，已发布 tag/Release 拒绝覆盖，资产回读校验 SHA-256，发布后再次远端审计。