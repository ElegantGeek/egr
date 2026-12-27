# egr
> EGR 发布流程 CLI：把发布文档校验与渲染、发布集打包、GitHub Release 发布和误传检测做成确定性命令

## 功能
- lint / render：按 facts JSON 校验并渲染项目 README 与本地发布手册
- preflight / check：只读预检与本地、Git、源码包、GitHub 远端误传检测
- check：通用敏感信息扫描（私钥、访问令牌、凭据赋值、本机绝对路径）
- bundle：生成单一顶层目录源码包、N+3 发布集与 SHA256SUMS 校验单
- github：仓库创建/对接、推送、Release 发布与远端审计

## 技术栈 / 目录
- 技术栈：Rust、clap、serde_json、tar / flate2、sha2、walkdir
- 关键目录：src/、skill/egr/、Cargo.toml、Cargo.lock、README.md、.gitignore

## 构建与运行
```bash
# 安装依赖
cargo install --path .

# 构建
cargo build --release

# 运行
egr --help

# 测试 / 校验
cargo test
```

## 使用
所有子命令支持全局 `--json`；退出码 `0` 成功 / `1` 执行错误 / `2` 待确认 / `3` 规则阻断或检测命中。

```text
egr lint --dir .
egr preflight --dir . --repo ElegantGeek/egr
egr schema
egr render --dir . --facts facts.json --write
egr bundle --dir . --version 0.2.0 --prefix egr --project-name egr --out versions/0.2.0 --changelog egr-CHANGELOG-v0.2.0.md --artifact path/to/artifact.tar.gz
egr check --dir . --repo ElegantGeek/egr --branch main
egr github inspect | setup | push | audit | release
```

配套 EGR skill 位于 `skill/egr/SKILL.md`；发布集资产命名：`egr-Artifact-v0.2.0-linux_x86_64.tar.gz`、`egr-Source-v0.2.0.tar.gz`、`egr-CHANGELOG-v0.2.0.md`、`egr-SHA256SUMS-v0.2.0.txt`。

## 版本与发布
- 当前版本：0.2.0
- 产物 / 下载：GitHub Releases：https://github.com/ElegantGeek/egr/releases
