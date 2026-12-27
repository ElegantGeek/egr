---
name: egr
description: "V15.5.0 · 项目发布文档与 GitHub 发布全流程（EGR）：必须搭配 `egr` CLI（≥ 0.2.0）使用；首次使用先到 GitHub 项目 `ElegantGeek/egr` 的 README / Releases 查找、下载并安装对应 CLI，验证 `egr --version` 后再调用它检查项目、渲染 README.md 与 RELEASE.md、构建并校验发布集、发布 GitHub Release、执行误传检测，并在全部发布完成后复查 GitHub 公开位置是否泄露隐私或凭据；只对接 GitHub Release，不处理其他发布目的地；不写业务代码、不擅自定版本。触发词：EGR、RELEASE.md、发布手册、发版手册、项目发布规则、建发布文档、更新发布手册、初始化发布文档、GitHub 发布、发布 GitHub Release、发 GitHub Release、打 tag 发版、生成发布 README。仅当请求对象是当前项目的发布动作、发布文档或 GitHub Release，且命中上述触发词、被点名或选用本 skill 时，直接按流程执行；需本机可执行 `egr` CLI；不用于普通 README/文档写作、版本咨询、GitHub Release 科普或其他发布咨询。"
metadata:
  version: "15.5.0"
  category: "workflow"
  tags: "release, release-md, readme, runbook, github, cli"
  owner: "ElegantGeek"
---

# EGR

唯一读者是执行 AI：本 skill 是 `egr` CLI 的调度指南——判断、补事实、向用户确认归你；确定性动作全部交 CLI，不手写 `curl` / `sed` / `gh api` 替代。发布目的地只有 GitHub Releases。

所有命令加 `--json`；退出码：`0` 成功、`2` 待确认（继续汇总）、`3` 规则阻断/命中、`1` 执行错误。

## 流程

1. **CLI 前置与首次安装**：`egr --version` 可执行且 ≥ 0.2.0 → 第 2 步。缺失或过旧 → 告知用户本 skill 必须搭配 `egr` CLI 使用，并引导安装：到 GitHub 项目 `https://github.com/ElegantGeek/egr` 的 README / Releases 查找对应本机平台的实际资产（以 Releases 页面实际资产为准；下载 `egr-Artifact-v*.tar.gz` 解压后把 `egr` 放入 `PATH`，如 `~/.local/bin` 或 `/usr/local/bin`），无对应平台资产时克隆 `https://github.com/ElegantGeek/egr.git` 后在仓库根执行 `cargo install --path .`（需要 Rust 工具链，源码构建）；安装后重跑 `egr --version`，达标 → 第 2 步，失败 → 告知用户失败原因并停。出口：`egr --version` 达标，或已告知安装方式并停。
2. **预检**：`egr --json preflight --dir .`（已有候选仓库可加 `--repo owner/repo`）。读 `project`、`github`、`pending_confirmations`、`suggested_facts`；再通读项目补 `P`：项目名、定位、功能、技术栈、目录、构建运行测试命令、产物、版本文件与当前版本、包名与签名、项目标识、仓库地址与 GitHub 启用意向、发布惯例。出口：`P` 齐备，未知项列待问。
3. **facts 草稿**：查 `egr --json schema` 字段；在项目外临时目录固定一个 `facts.json`（此后修订覆盖同一文件，不重复新建），值只取 `P` 与已有 `RELEASE.md`；缺 GitHub 仓库信息不猜，省略 `repo_url`（= 未启用 GitHub，仅本地）；`version`、`artifact_prefix`、`targets` 必须能生成 `RELEASE.md §5` 约定产物名；`targets` 只填目标平台（如 `Linux x86_64`），不写产物类型或括号说明。执行 `egr --json render --dir . --facts <facts文件>`（dry-run）至退出 0。出口：dry-run 通过。
4. **一次确认**：主流程只问一次：汇总 `pending_confirmations`、dry-run 的标识/版本/GitHub 状态、facts 内容，让用户确认发布内容、GitHub 账号 `<owner>` 与仓库 `<owner>/<仓库名>`、是否启用 GitHub（或仅本地不发 Release）。拒绝或不可达 → 按仅本地继续，最终汇报标「未启用 GitHub，未发布 Release」。出口：一次确认齐备，或用户明确仅本地；未获确认前禁止执行第 5–8 步任何写入（render --write / github setup --apply / bundle / git push / release）。
5. **定稿落盘**：用户确认后覆盖更新同一 facts；`egr --json render --dir . --facts <facts> --write` 写 `README.md` + `RELEASE.md`（自动 `chmod 600` + lint）；失败按 `lint.errors` 修 facts 重跑；成功后核对 `README.md` / `RELEASE.md` 版本 = 本版，并保留该 facts 供第 10 步覆盖更新。出口：render 0、两文件版本 = 本版且定稿。
6. **GitHub 对接**（启用时）：`egr --json github setup --dir . --repo <owner/repo>` 看 actions → 确认后加 `--apply`（创建/复用仓库、接 origin、补 `.gitignore`、取消跟踪敏感文件）；代码提交沿用项目惯例，CLI 不自动 commit。未启用 → 跳过。出口：仓库已对接，或已明确未启用。
7. **发版构建**（用户要求发版时，须已完成第 4 步确认与第 5 步定稿）：先核对 `README.md` / `RELEASE.md` 版本 = 本版，按 `RELEASE.md §4` 构建与门禁；产物按 `RELEASE.md §5` 命名（`<prefix>-Artifact-v<version>-目标.ext`），命名或版本不符即停并改名，不进入 `bundle`；写本版 changelog；`egr --json bundle --dir . --version <v> --prefix <p> --project-name <名> --out versions/<v> --changelog <md> --artifact <文件…>`。未要求发版 → 跳过第 7–8 步，直接到第 9 步只做本地复检与汇报。出口：发布集 N+3 就绪，或已明确跳过发版。
8. **CHECK 与 GitHub 发布**：`egr --json check --dir . [--repo <owner/repo>]` 必为 0；启用 GitHub 时先 `egr --json github push --dir . --repo <owner/repo> --apply`；发版用 `egr --json github release --dir . --repo <owner/repo> --version <v> --notes-file <md> --asset <文件…> --apply`；结束再跑 `egr --json check ...`。退出 3 → 立即停止报位置。出口：CHECK 全过并记录待终检信息（版本、文件、大小、SHA-256、GitHub Release、未验证项），进入第 9 步统一汇报。
9. **终检与汇报**（全部发布完成后必做；未发版则只做本地复检并汇报）：先复跑 `egr --json check --dir . [--repo <owner/repo>]`；有 GitHub 公开发布时再逐一检查 GitHub 公开位置（默认分支、README、Release notes、Release 资产与源码包等），确认无 `RELEASE.md`、`.egr-cloud.json`、token/密钥/keystore、本机绝对路径与个人隐私信息，且公开资产仅含预期文件，任一命中 → 立即停并报告位置/命中类型/影响范围（不回显凭据原值），不继续后续发布；未发布 → 跳过公开位置复查，只做本地 `check` 与汇报。出口：本地（及有公开发布时的 GitHub 公开位置）复检通过，统一汇报纯文字（版本、文件、大小、SHA-256、GitHub Release 或「未发布」、终检位置与结果、未验证项）。
10. **维护**：读现状 `egr --json preflight --dir .`；改文档或发版后沿用既有 facts 覆盖更新，按第 3–9 步按需执行（render → 确认 → lint → check → 公开面终检）；保留既有项目标识，已发布版本目录不删不改，新版本追加 `versions/<v>/`。出口：维护改动同步并复检完成。

## 红线

- `ONLY`：文档只写 `README.md`、`RELEASE.md`；发版产物只通过 `egr bundle` 生成 `versions/<v>/` 发布集；`RELEASE.md` 仅本地（`chmod 600`），不进 Git / GitHub / 公开位置 / 源码包 / Release 资产 / 公开 README；公开面只有 GitHub README 与 Release。
- `SEC` / `CHECK`：facts、README 与任何公开位置不写凭据、token、密钥；`egr check` 任一命中即停，不继续发布；全部发布完成后必须执行第 9 步终检，公开位置命中隐私/凭据即停并报告（不回显原值）；不自动清理或改写历史。
- GitHub 仓库按第 4 步确认的账号与仓库对接（已存在且归属本项目才对接）；不自动强推，不改写历史须用户单独确认。
- 必须搭配 `egr` CLI（安装来源与版本门槛见第 1 步），缺失 / 过旧 / 安装失败即停；不绕过 CLI 手写底层命令替代规则，CLI 阻断或报错即停并汇报失败点、已完成、影响范围。