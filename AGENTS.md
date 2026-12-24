# dotm 项目工作指南

dotm 用 Rust 构建单个可执行文件。发起端从当前工作区调用 Ruby 生成配置包，目标端在 Arch Linux 上按包预览和应用。查产品行为从[设计索引](design.md)进入，开发任务及其直接前置见 [GitHub Issues](https://github.com/xingjianxu/dotm/issues)。

## 从 Issue 开始工作

1. **建卡、领取、实施、交接和交付时启用项目技能 `github-issue-delivery`。** 先读[技能规程](.agents/skills/github-issue-delivery/SKILL.md)。GitHub Issue 正文是唯一的任务卡，在正文维护范围、规则依据、直接前置、验收场景和结项条件。规格变更时同步修改权威规范、任务正文和受影响的验收场景，在原 Issue 评论说明影响。

   **每张 Issue 建卡时都要设置 GitHub 原生 Type。** 按主要交付结果选择：新增或扩展产品能力用 `Feature`，修复已有行为与预期的偏差用 `Bug`，环境准备、独立验收、文档或维护工作用 `Task`。用 `gh issue create --type <类型>` 随卡设置，回读核对编号和 Type。复用缺少类型的旧卡时，用 `gh issue edit <编号> --type <类型>` 补齐。
2. 领取前核对 `origin`、实际默认分支、直接前置的验收结果、已有领取评论、PR 和 Worktree。新任务使用独立的实施 Worktree，接续已有任务时按规程交接。领取、进度、交接和交付证据写回原 Issue。[仓库 Issues](https://github.com/xingjianxu/dotm/issues)
3. 从卡内规定的实际入口验证。记录构建标识、环境、命令、观测结果和未覆盖项。PR 记录本次变更与审查证据。按当前委托的停止点交付；未指定提前停止点时，**每次任务完成后都要完成合并、推送、删除已合并的远端分支、关单，并将本地工作区及默认分支同步至最新 `origin`**，确保无未推送提交或落后差异。[交付与恢复规程](.agents/skills/github-issue-delivery/references/delivery.md)
4. **起草或审查提交消息时启用项目技能 `git-commit`。** 中文摘要、真实 Issue 编号、Agent 署名和模型尾注按[提交消息规程](.agents/skills/git-commit/SKILL.md)填写。

上下文较长时，主 Agent 可以把边界清楚的子任务派发给 subagent。例如，一位核对规范与用例，另一位检查实际运行记录。派发时给出原 Issue、相关章节、工作范围和预期结果；涉及修改时分清各自负责的文件。主 Agent 汇总结果、核对证据，并按原 Issue 的验收场景完成交付。

## 编写 feature

编写或审查工作区及内置 feature 时，须按[对外开放 module 参数](docs/spec/declarations.md#feature-module-options)选择公开接口，并核对主机单独定制及多个 feature 共用同一 module 时的行为。

## 维护 systemd 环境文件

生成 unit 专用环境值文件或判断哪个管理器需要重载时，统一用 [`Manager::unit_values_dir(unit)`](src/target/systemd/manager.rs) 取得目录。该方法从管理器的实际 unit 配置目录派生 `<unit>.d/` 路径，同时适用于系统服务和使用自定义配置目录的用户服务。

## 维护内置配置单元

- 所有新增、重构或扩展的内置 `module` / `feature`（`builtin/modules/*`、`builtin/features/*`），**必须先阅读并尽量遵循 [内置配置单元设计与实现原则](docs/spec/builtin.md)**，统一落实固有 `scope`、同域多角色 `role:`、`package:`（含 `nil` 跳过）、`extra_config:` 受控逃生舱、Symbol 枚举、Core DSL 校验原语与 `json_content`、落盘前 `validate:`、`reusable: true` 缓存纯度以及交付五件套。
- **优先沿用软件包的原生入口**：优先管理应用配置，尽量避免修改软件包安装的 systemd 单元、可执行文件和启动脚本等非应用配置文件。确需调整服务定义时，优先使用最小的本地 drop-in，在原 Issue 及单元规范记录原因与撤回方式。[目标端生命周期规则](docs/spec/builtin.md#package-owned-files)
- **内置文档单源复用与排版强约束**：编写或更新任何内置配置单元文档时，**必须严格遵循 [权威规范与用户文档编写规则](docs/spec/builtin.md#doc-rules)**——一单元一档 `docs/spec/<名称>.md`，在其中维护四个纯 GFM `#region` 片段（`params`、`resources`、`validation`、`withdrawal`，严禁含相对链接或 Vue 标签）；`docs/site/builtin/{modules,features}/<名称>.md` 按固定七段结构使用 `<BuiltinMeta>`、`::: code-group` 与 `<!--@include: ../../../spec/<名称>.md#<region>-->` 单源引用，禁止复制粘贴规范表格与规则，正文禁止手写冗余 `---`，并按名称字母序同步登记至 `docs/site/builtin/index.md`（`<BuiltinCatalog>`，链接含 `.html`）、`docs/site/.vitepress/config.mts`、`docs/site/index.md`、`docs/site/ruby-api.md`、`README.md`、`design.md` 与 `docs/spec/declarations.md`。
- **冲突必确认**：若目标软件的上游特性、安全模型或运维机制与 [内置配置单元设计与实现原则](docs/spec/builtin.md) 发生冲突，**必须先停下来提醒用户确认并记录例外依据**，不得自行静默偏离或创造不一致约定。

## 维护用户文档

- 基本用法见 [README.md](README.md)。详细用法、示例和 Ruby API 维护在本仓库的 [VitePress 文档源码](docs/site/)，通过 [dotm 用户文档站](https://xingjianxu.github.io/dotm/) 发布。
- 改动安装、部署、命令、配置声明或示例时，在同一个 PR 更新 `docs/site/` 下受影响的页面，在原 Issue 记录已核对的页面。
- 在仓库根目录运行 `npm --prefix docs/site ci` 安装锁定依赖，运行 `npm --prefix docs/site run dev` 在 `http://localhost:5173/dotm/` 预览，提交前运行 `npm --prefix docs/site run build` 核对构建。默认分支文档通过 `scripts/release/deploy-docs.sh` 推送至 `gh-pages` 分支，由 GitHub Pages 直接托管。

## 工具链与安装位置

缺少任务所需工具时，直接在使用该工具的机器上安装并核对版本。仓库只维护 dotm 与 Arch 验收所需的源码、文档、模板和脚本。请勿向项目加入 NixOS flake 配置，包括 `flake.nix` 和 `flake.lock`。

| 环境 | 准备与检查 |
| --- | --- |
| 文档与建卡 | Git、GitHub CLI、已获授权的 GitHub 账号。用 `git remote -v` 和 `gh repo view xingjianxu/dotm` 核对目标。仅处理文档和建卡时，这些工具已足够。 |
| Rust 开发与发起端测试 | 在开发账号安装 Rust/Cargo、rustfmt、Clippy、C 工具链和 OpenSSH。求值测试使用 Ruby 3.4.x 与 ERB。分别用 `rustc -V`、`cargo -V`、`cargo fmt --version`、`cargo clippy -V` 和 `ruby --disable-gems -rerb -e 'puts RUBY_VERSION'` 检查。 |
| KVM 宿主机 | 运行双机用例时准备 KVM、支持 Unix socket SSH 转发和 stream 网卡的 QEMU（含 `qemu-img`）、Python 3.11+、OpenSSH、socat、curl、GnuPG 与 xorriso。用 `scripts/kvm/lab.sh check` 检查当前账号的 KVM、QEMU 和数据目录。宿主机负责编排，dotm 的系统写入用例在客体内运行。 |
| Arch VM-A，发起端兼目标端 | 在锁定日期的 Arch 仓库快照内用 pacman 安装 Ruby/ERB、Git、OpenSSH、sudo、base-devel 及用例依赖；用非 root 构建账号安装 paru，安装本轮 dotm 的 Arch 包。验证 Ruby/ERB、SSH 和 `paru --version`。 |
| Arch VM-B，纯目标端 | 用相同基线安装 dotm 及目标运行依赖、OpenSSH 服务端、sudo。按用例准备带或缺少 paru 的覆盖盘。验收前后核对无测试配置仓库、无宿主工作树挂载。Ruby 和 ERB 由 dotm 的 Arch 包依赖提供。 |

NixOS 开发机上可用 `nix profile add` 给当前账号补齐缺少的工具。例如缺 GitHub CLI 时运行 `nix profile add nixpkgs#gh`；KVM 任务可按需选用 `nixpkgs#qemu`、`nixpkgs#xorriso` 和 `nixpkgs#gnupg`。2026-12-08 在当前开发机核验过 Rust/Cargo 1.99.1、Ruby 3.4.13（含 ERB）和 gh 2.106.1；产品对发起端 Ruby 的版本下限为 3.2。

## 构建和验收

- **所有任务的 Ruby 测试只使用 3.4.x。** 本地 `scripts/check.sh` 和 Arch VM-A 验收均遵守此规则。产品运行时的最低版本要求按[配置包规范](docs/spec/bundle.md)维护。
- 变更 CLI 时直接采用新的接口。只有用户明确要求时才保留旧命令、子命令、选项或参数写法的兼容入口。
- 每次变更公开命令、子命令、选项、参数或取值规则时，在同一个 PR 中同步更新 [Fish 补全](completions/dotm.fish)和受影响的验收用例。运行 `fish -n completions/dotm.fish` 和 [Fish 补全验收脚本](tests/e2e/fish-completion.sh)中的相应 `complete -C` 检查。
- 从开发工作树读取源码。Cargo 编译输出设置为 `CARGO_TARGET_DIR=/data/dotm/build/target`，Cargo 下载缓存放在 `/data/dotm/cache/`。Cargo 包落地后，从包根目录运行 `cargo fmt --check`、`cargo clippy --all-targets` 和 `cargo test`，再执行卡内的实际入口。
- 镜像与角色基线放在 `/data/dotm/images/`，测试包和二进制放在 `/data/dotm/build/`，每次运行的覆盖盘、日志与报告放在 `/data/dotm/runs/<run-id>/`。脚本与测试夹具随源码维护。实验室入口的交付记录见 [KVM 环境 Issue #1](https://github.com/xingjianxu/dotm/issues/1)。[KVM 环境与产物约定](docs/testing/kvm.md)
- 新建或复位测试虚拟机时，必须从宿主机已有的本地模板（VM-A、VM-B 角色基线）派生覆盖盘。禁止为此从网络下载虚拟机镜像。缺少所需本地模板时，暂停该操作并报告缺项。[从本地模板创建测试虚拟机](docs/testing/kvm.md#local-vm-templates)
- 虚拟机所服务的任务全部结束后，归档验收日志和报告，随即关停并删除虚拟机。继续服务其他任务的虚拟机保留至相关任务结束。[KVM 虚拟机清理](docs/testing/kvm.md#task-vm-cleanup)
- 首个里程碑在两个独立 Arch 目标上应用同一摘要的包。后续按卡核对实际生效的文件、进程、权限及状态记录。端到端用例和预期结果见[实施顺序与验收](docs/testing/acceptance.md)。

## 本地交付

dotm 开发任务合入后，从实际合并提交运行 `scripts/release/publish.sh refs/heads/master` 在本地 Arch 容器用 `makepkg` 构建原生包、执行冒烟测试并上传到 GitHub Release，再经已有部署入口安装到 `dotm-manual`。在客体内核对包版本、安装文件和任务涉及的实际入口，记录提交、包摘要和验证结果后再结项。日常检查统一运行 `scripts/check.sh`，文档站发布运行 `scripts/release/deploy-docs.sh`。每次任务结项收尾时，除用户明确要求提前停止外，必须完成合并、推送、删除已合并的远端分支、关单，并执行 `git fetch origin` 将本地默认分支与工作区同步到最新 `origin`。虚拟机连接与部署入口见 `/data/dotm/manual/README.md`。
