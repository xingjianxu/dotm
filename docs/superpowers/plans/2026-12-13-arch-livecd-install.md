# Arch LiveCD 一键安装 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** 从主机配置生成 Arch LiveCD 一键安装脚本，覆盖完整断网安装、可选联网、选择性重装和正常启动生效。

**Architecture** Bash 管理安装介质、网络、软件和磁盘。目标机安装受信任的 dotm Arch 包，在 chroot 内通过同一配置包完成声明应用、绑定与状态记录。所有主机共用工作区唯一密钥，开机只执行系统原生启动逻辑。

**Tech Stack** Rust、Ruby DSL、Bash、Arch x86_64、pacman、AUR、systemd、NetworkManager、age、SQLite、QEMU/KVM、Fish、VitePress。

**Spec** [经确认的完整设计](../specs/2026-12-13-arch-livecd-install-design.md) · [项目任务路线图](../../roadmap.md) · 基线 `1a75fd1` · 2026-12-13

## Global Constraints

- 本计划记录拆分与接口。各 GitHub Issue 正文分别维护权威范围、直接前置、验收与结项证据，按真实编号跟踪，禁止共用一张总卡代替独立任务。
- 每卡由表中单独指定的原生子 Agent 负责实现，主 Agent 负责接口裁决、集成与验收。独立 tester 先写失败测试并复验，reviewer 独立只读审查。返工交还原 worker。并行写入各用独立 worktree，交接测试以差异或提交引入。共享文件按接口归属串行集成。
- 本机与 VM-A 的 Ruby 测试只使用 3.4.x。文档用 Node.js 24。Cargo 使用 CARGO_HOME=/data/dotm/cache/cargo 和 CARGO_TARGET_DIR=/data/dotm/build/target。不同工作树共用编译目录时按任务串行构建和使用二进制，保留构建标识。
- 只在原生 Arch x86_64 准备离线包。实验室仅从本地 VM-A/B 角色模板派生覆盖盘，不下载虚拟机镜像。清盘只在测试客体专用盘进行。按运行 ID 归档与清理。
- 不提供旧密钥兼容或迁移路径。普通资源的系统级和用户级作用域不变。脚本缺省加密携带唯一私钥。离线无网络请求。所有擦除在全部确认与核验后进行，失败不回退为清盘或联网。
- 改动公开 CLI 的卡同步更新帮助、Fish、相关测试与网站。改动内置单元先读 `docs/spec/builtin.md`，维护规范片段与站点引用。每个 PR 使用中文项目提交规程和真实编号，合并后复验再关单。

## Review Focus

1. 换钥中途失败或两个主机共享同名密文。K1 保持单一一致的生效集合，拒绝多密钥及错误备份授权。
2. 4Kn 小盘和固定 HOME 恰好越界。D1 必须在任何写入前发现对齐与容量错误。
3. 逻辑盘别名、热替换和父子保留冲突。D2 必须重验磁盘和快照身份，不重建保留对象的父级。
4. 相邻资源包损坏、无网络且 Wi-Fi 依赖密文。G1、N1、R1 验证先解密与配对，绝不自动联网。
5. 保留 HOME 的安装动作、崩溃重试和开机状态。C1、I1、T2 要区分每次新装、同次续跑、普通部署三种触发条件。

---

## 依赖与分工

#203 至 #214 已合入并结项。下列清单保留原计划步骤，实际入口、提交和覆盖范围以各卡结项记录为准。#209 的实际入口为 `install-modules-chroot.sh` 与 `install-kernel-modules-chroot.sh`。#214 的交付包括两次合入，并在本地制作的 `releng` 介质上验证联网和断网冷启动。联合验收的版本、结果和覆盖范围见 [#215 的验收记录](https://github.com/xingjianxu/dotm/issues/215)。

| 卡 | Type | 交付结果 | 直接前置 | 原生子 Agent |
| --- | --- | --- | --- | --- |
| [K1 #203](https://github.com/xingjianxu/dotm/issues/203) | Feature | 全仓库统一 age 密钥和敏感项存储，贯通构建、导入、应用与备份 | 无 | `worker_keys` |
| [P1 #204](https://github.com/xingjianxu/dotm/issues/204) | Feature | 为 Arch 安装提供可验证的 latest 和 stable 发布渠道 | 无 | `worker_release` |
| [D1 #205](https://github.com/xingjianxu/dotm/issues/205) | Feature | 扩展 GPT 预设的 HOME 布局与独立磁盘脚本默认输出 | 无 | `worker_layout` |
| [T1 #206](https://github.com/xingjianxu/dotm/issues/206) | Task | 扩展现有 KVM 实验室，支持安装盘、断网、UEFI 和 BIOS 验收 | 无 | `worker_lab` |
| [D2 #207](https://github.com/xingjianxu/dotm/issues/207) | Feature | 选择性重装分区和 Btrfs 子卷，保护数据盘及 Snapper 历史 | [D1 #205](https://github.com/xingjianxu/dotm/issues/205) | `worker_reinstall` |
| [C1 #208](https://github.com/xingjianxu/dotm/issues/208) | Feature | 增加 dotm 安装模式，在 chroot 中应用配置并记录动作结果 | [K1 #203](https://github.com/xingjianxu/dotm/issues/203) | `worker_apply` |
| [C2 #209](https://github.com/xingjianxu/dotm/issues/209) | Feature | 为内置模块区分安装动作、运行时动作与离线校验 | [C1 #208](https://github.com/xingjianxu/dotm/issues/208) | `worker_modules` |
| [N1 #210](https://github.com/xingjianxu/dotm/issues/210) | Feature | 在 Arch LiveCD 自动接入网络，按需交互并隔离目标网络 | 无 | `worker_live_network` |
| [B1 #211](https://github.com/xingjianxu/dotm/issues/211) | Feature | 按系统盘及固件选择引导器，安装内核、微码并维护启动项 | 无 | `worker_boot` |
| [R1 #212](https://github.com/xingjianxu/dotm/issues/212) | Feature | 在原生 Arch 准备可校验的完整离线资源包与联网暂存材料 | 无 | `worker_resources` |
| [G1 #213](https://github.com/xingjianxu/dotm/issues/213) | Feature | 从主机声明生成配对安装脚本，完成密钥解锁与安装预检 | [K1 #203](https://github.com/xingjianxu/dotm/issues/203)、[D1 #205](https://github.com/xingjianxu/dotm/issues/205) | `worker_generate` |
| [I1 #214](https://github.com/xingjianxu/dotm/issues/214) | Feature | 打通一键安装流程、阶段报告及无重复清盘的故障恢复 | [G1 #213](https://github.com/xingjianxu/dotm/issues/213)、[D2 #207](https://github.com/xingjianxu/dotm/issues/207)、[C2 #209](https://github.com/xingjianxu/dotm/issues/209)、[P1 #204](https://github.com/xingjianxu/dotm/issues/204)、[R1 #212](https://github.com/xingjianxu/dotm/issues/212)、[N1 #210](https://github.com/xingjianxu/dotm/issues/210)、[B1 #211](https://github.com/xingjianxu/dotm/issues/211)、[T1 #206](https://github.com/xingjianxu/dotm/issues/206) | `worker_installer` |
| [T2 #215](https://github.com/xingjianxu/dotm/issues/215) | Task | 独立验收同一版本的联网与离线装机、重装和中断恢复 | [I1 #214](https://github.com/xingjianxu/dotm/issues/214) | `tester_acceptance` |

第一批可分别启动 K1、P1、D1、T1，以及仅依赖已定脚本接口的 N1、B1、R1。按可用并发槽和独立审查资源分组。N1、B1、R1 可用测试清单验证模块，真实生产者与消费者在 I1 一起验收。第二批按各自前置放行 D2、C1、G1。第三批 C2 依赖 C1。第四批 I1 贯通全链路。最终 T2 对同一已交付版本独立验收。

K1 先改普通包密文和公共 DSL。C1 负责动作字段及目标模式，G1 负责安装声明、脚本输出和安装 CLI。D1 → D2 依次拥有磁盘运行时，G1 通过只读导出消费布局。D2 交还 src/disk_cli.rs 后 G1 才能添加只读导出。C1 交还 src/main.rs 和 src/build/context.rb 后 G1 才能注册安装入口。独立文件可以并行开发。G1 不改动作字段。R1 只消费 P1 规定的发行清单。C2 只输出额外资源需求。I1 最后接管脚本调度。公共索引、主帮助与 Fish 按合并顺序复核。安装阶段交换 UTF-8 JSON 清单和受限临时目录，禁止 eval 外部内容。

### 每卡共同检查

在包根运行 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo test`。公开接口另跑 `fish -n completions/dotm.fish` 与 `PATH="$CARGO_TARGET_DIR/debug:$PATH" bash tests/e2e/fish-completion.sh completions`。文档运行 `npm --prefix docs/site ci` 与 `npm --prefix docs/site run build`。每项退出码应为 0，核对实际目标、输出与未覆盖项。提交前 `git diff --check` 并只暂存本卡路径。以每卡 PR 的实际 head/base 审查，禁止用后续卡代替本卡关键验证。

### Task 1 · [K1 #203](https://github.com/xingjianxu/dotm/issues/203) · 全仓库统一 age 密钥和敏感项存储，贯通构建、导入、应用与备份

**Files**　`src/secrets.rs`、`src/secrets/workspace.rs`、`src/secrets/workspace/write.rs`、`src/secrets/private_file.rs`、`src/key_cli.rs`、`src/secret_cli.rs`、`src/import_cli/secret.rs`、`src/target/sensitive.rs`、`src/build/context.rb`、`src/build/content.rb`、`src/build/evaluation.rb`、`src/build.rs`、`src/bundle.rs`、`src/config.rs`、`src/main.rs`、`docs/spec/secrets.md`、`docs/site/secrets.md`。独立测试由 `tests/secret_workspace.rs`、`tests/keys.rs`、`tests/import.rs`、`tests/e2e/age-identity.sh` 承担。

**Interfaces**　无直接前置。

`dotm key init|public|import|export|rotate，dotm secret set|edit|list|remove <名称>，secret(name, format: :raw)`。只读一个 `keys/dotm.pub` 和 `secrets/<name>.age`，管理端按 XDG 数据目录保存 identity.age，目标端只读 /etc/dotm/age/keys.txt。

- [ ] tester 在列出的测试入口新增 `livecd_k1_contract` 场景。两台逻辑主机用同名引用得到相同密文，包中无未引用密文。两个私钥、错误公钥、错误口令或密文替换均在写入前失败。换钥中断后仓库仍然可用。
- [ ] 运行 `cargo test --test keys --test secret_workspace --test import --test bundle`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 实现整批换钥和可恢复切换，全局指纹与逐项摘要纳入缓存。删去按主机、账号和管理员配置密钥或敏感项的所有接口及文档，不写迁移说明。
- [ ] 同步内置模块、导入目标、CLI 与补全、提权、缓存、包校验、原位加密备份和日常部署。验证只含普通资源时不要求私钥。用合成数据验证不泄漏。
- [ ] 复跑 `cargo test --test keys --test secret_workspace --test import --test bundle` 至退出 0，核对输入与断言。再验证实际入口。dotm key init，dotm secret set wifi-password，dotm build --host lab，VM-A 对 VM-B 执行 plan/apply 和备份解密。
- [ ] 执行共同检查，将实际版本与结果写回 [K1 #203](https://github.com/xingjianxu/dotm/issues/203)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 2 · [P1 #204](https://github.com/xingjianxu/dotm/issues/204) · 为 Arch 安装提供可验证的 latest 和 stable 发布渠道

**Files**　`.github/workflows/install-release.yml`、`packaging/arch/PKGBUILD`、`scripts/release/build-arch.sh`、`scripts/release/channel.sh`、`docs/spec/install-release.md`、`docs/site/usage.md`。独立测试由 `tests/e2e/install-release.sh` 承担。

**Interfaces**　无直接前置。

`channel.sh resolve <latest|stable|tag> 返回签名清单内的版本、Git SHA、下载地址、SHA-256、架构和支持能力`。latest 指 master 最新通过测试发布的提交，stable 只取正式 Release。

- [ ] tester 在列出的测试入口新增 `livecd_p1_contract` 场景。晚完成的旧提交不得倒退 latest。签名或摘要错误、能力不匹配、无正式版必须报错。fixture 不发布真实资产。
- [ ] 运行 `bash tests/e2e/install-release.sh`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 复用 PKGBUILD 和锁定依赖。构建后在 Arch 校验安装包、sysusers、tmpfiles、数据库初始化及版本。签名主体与用户配置的 age 密钥隔离。
- [ ] 仅受信任的 master 或正式标签能发布，验证后原子切换索引，消费者在取包前固定一次解析结果。缺发布凭据明确失败，禁止无签名退路。
- [ ] 复跑 `bash tests/e2e/install-release.sh` 至退出 0，核对输入与断言。再验证实际入口。在 Arch VM-A 本地构建和验签。正式渠道另核 GitHub Actions、签名与下载记录，离线 fixture 不冒充线上发布。
- [ ] 执行共同检查，将实际版本与结果写回 [P1 #204](https://github.com/xingjianxu/dotm/issues/204)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 3 · [D1 #205](https://github.com/xingjianxu/dotm/issues/205) · 扩展 GPT 预设的 HOME 布局与独立磁盘脚本默认输出

**Files**　`src/disk_cli.rs`、`src/disk_cli/declarations.rb`、`src/disk_cli/layout.rb`、`src/disk_cli/runtime.sh`、`docs/spec/disks.md`、`docs/site/disks.md`。独立测试由 `tests/disk_cli.rs`、`tests/e2e/fish-completion.sh` 承担。

**Interfaces**　无直接前置。

`disk(..., home: true|false, home_size: ...)，dotm disk generate --host <host> 默认输出当前目录 disk-<host>.sh`。

- [ ] tester 在列出的测试入口新增 `livecd_d1_contract` 场景。XFS 仅在 home: true 且缺少 home_size: 时因缺少大小拒绝生成。省略 home: 或设为 false 时生成无独立 HOME 的布局。Btrfs 禁用 home 后无 @home，home 快照或 home_size 报错。小盘和 4Kn 边界不越界。
- [ ] 运行 `cargo test --test disk_cli`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 保留 Btrfs 默认 @home 和 XFS 默认无 HOME。XFS 仅允许正 MiB 整数或 MiB/GiB。先保留尾部固定 HOME，再算 ROOT。手写 :remaining 仍须末尾。
- [ ] 统一生成、只读规划、实际写盘和回读的容量算法。默认和显式输出均拒绝覆盖，保持独立脚本选盘、Snapper 及分阶段命令可用。
- [ ] 复跑 `cargo test --test disk_cli` 至退出 0，核对输入与断言。再验证实际入口。dotm disk generate --host lab，bash disk-lab.sh plan，在客体临时盘验证实际扇区、UUID 与挂载。
- [ ] 执行共同检查，将实际版本与结果写回 [D1 #205](https://github.com/xingjianxu/dotm/issues/205)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 4 · [T1 #206](https://github.com/xingjianxu/dotm/issues/206) · 扩展现有 KVM 实验室，支持安装盘、断网、UEFI 和 BIOS 验收

**Files**　`scripts/kvm/lab.py`、`scripts/kvm/install-lab.py`、`scripts/kvm/install-lab.sh`、`docs/testing/kvm.md`。独立测试由 `tests/e2e/install-lab.sh` 承担。

**Interfaces**　无直接前置。

`scripts/kvm/install-lab.sh check|up|boot|collect|down <run-id>，只接受本地角色基线和可追溯的本地安装介质`。

- [ ] tester 在列出的测试入口新增 `livecd_t1_contract` 场景。模板链缺失时停止且无网络请求。撤下网卡后串口仍能收集证据。新系统可在移除安装介质后独立启动。
- [ ] 运行 `bash tests/e2e/install-lab.sh`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 在创建覆盖盘前核对完整 backing chain，复用 VM-A 和 VM-B 模板，分离临时系统盘、带数据标记的盘、介质和 OVMF 变量。禁止触发镜像下载。
- [ ] 提供串口控制、磁盘快照证据、独立运行 ID、UEFI/BIOS 和断网切换、报告及按批清理。真实 ISO 与模拟环境分栏记录。
- [ ] 复跑 `bash tests/e2e/install-lab.sh` 至退出 0，核对输入与断言。再验证实际入口。scripts/kvm/lab.sh check 及 install-lab.sh 完整生命周期，归档后确认无残余客体且模板不变。
- [ ] 执行共同检查，将实际版本与结果写回 [T1 #206](https://github.com/xingjianxu/dotm/issues/206)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 5 · [D2 #207](https://github.com/xingjianxu/dotm/issues/207) · 选择性重装分区和 Btrfs 子卷，保护数据盘及 Snapper 历史

**Files**　`src/disk_cli.rs`、`src/disk_cli/runtime.sh`、`src/disk_cli/reinstall.sh`、`src/disk_cli/snapper.sh`、`docs/spec/disks.md`、`docs/site/disks.md`。独立测试由 `tests/disk_cli.rs`、`tests/e2e/install-reinstall.sh` 承担。

**Interfaces**　直接前置为 [D1 #205](https://github.com/xingjianxu/dotm/issues/205)。

`reinstall_plan、reinstall_confirm、reinstall_apply 三个 Bash 函数消费现有 D_/P_/M_/S_ 数组，共享 --device、可重复 --format-data <逻辑盘名> 及 --preserve-data`。

- [ ] tester 在列出的测试入口新增 `livecd_d2_contract` 场景。漏选数据盘默认否。别名、掉盘、分区错位、保留 HOME 的身份冲突、未知快照历史在写盘前拒绝。根重建后保留 HOME 和既有快照身份。
- [ ] 运行 `cargo test --test disk_cli`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 核实唯一根、全部设备和介质，缺一项确认都不能写任何盘。保留子对象时禁止重建父对象，禁止复用非空根与旧包库。先核验原 Snapper 身份并保存本轮凭据。
- [ ] 按对象执行并回读，重建源时仅切换已批准的源 UUID。拒绝不匹配的挂载与未知历史。保留普通 disk setup 的严格检查。
- [ ] 复跑 `cargo test --test disk_cli` 至退出 0，核对输入与断言。再验证实际入口。客体内运行 bash tests/e2e/install-reinstall.sh，核对 XFS、Btrfs、手写 ext4、Snapper 和数据盘标记，检查中断恢复。
- [ ] 执行共同检查，将实际版本与结果写回 [D2 #207](https://github.com/xingjianxu/dotm/issues/207)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 6 · [C1 #208](https://github.com/xingjianxu/dotm/issues/208) · 增加 dotm 安装模式，在 chroot 中应用配置并记录动作结果

**Files**　`src/main.rs`、`src/plan_cli.rs`、`src/build/context.rb`、`src/bundle.rs`、`src/apply.rs`、`src/apply/accounts.rs`、`src/apply/actions.rs`、`src/target/systemd.rs`、`src/target/systemd/manager.rs`、`src/state/apply.rs`、`docs/spec/target.md`、`docs/spec/system-resources.md`。独立测试由 `tests/install_apply.rs`、`tests/apply.rs`、`tests/e2e/install-chroot.sh` 承担。

**Interfaces**　直接前置为 [K1 #203](https://github.com/xingjianxu/dotm/issues/203)。

`内部接收入口 dotm __install-apply --bundle - --json，沿用带摘要的标准输入帧并绑定安装标识`。action(..., on_install: :run|:skip)，未标注默认 :skip。

- [ ] tester 在列出的测试入口新增 `livecd_c1_contract` 场景。普通系统拒绝安装模式。隔离 chroot 中无 systemd 或网络进程仍能写入并设置自启。保留 HOME 后 :run 每轮新装执行一次，重试不重复成功动作。
- [ ] 运行 `cargo test --test install_apply --test apply`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 复用包校验、状态、主机绑定和锁。核验挂载根与安装上下文。离线写入启停、用户配置和 linger。禁止调用在线查询、reload 或立即启动。
- [ ] 实现带来源的跳过报告，跳过不入重试队列。保留 validate 和普通 apply 的 watch、权限与冲突检查。
- [ ] 复跑 `cargo test --test install_apply --test apply` 至退出 0，核对输入与断言。再验证实际入口。在客体临时根用安装帧执行，再以正常 plan 检查状态。包摘要不符不得写入或绑定。
- [ ] 执行共同检查，将实际版本与结果写回 [C1 #208](https://github.com/xingjianxu/dotm/issues/208)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 7 · [C2 #209](https://github.com/xingjianxu/dotm/issues/209) · 为内置模块区分安装动作、运行时动作与离线校验

**Files**　`builtin/modules/system/base/module.rb`、`builtin/modules/dev/rust/module.rb`、`builtin/modules/dev/rust/rust.py`、`builtin/modules/ai/codex/module.rb`、`builtin/modules/network/networkmanager/module.rb`、`builtin/modules/network/nftables/module.rb`、`builtin/modules/network/caddy/validate.sh`、`docs/spec/builtin.md`。独立测试由 `tests/install_modules.rs`、`tests/networkmanager.rs`、`tests/nftables.rs`、`tests/caddy.rs`、`tests/rust_module.rs` 承担。

**Interfaces**　直接前置为 [C1 #208](https://github.com/xingjianxu/dotm/issues/208)。

`消费 C1 的 on_install 与安装上下文，额外资源按类型、版本、目标与摘要登记`。Rust 工具链从安装资源目录读取。

- [ ] tester 在列出的测试入口新增 `livecd_c2_contract` 场景。locale、工具链和初始化动作正确执行，服务重载跳过且可查。无可用运行中服务时仍能拒绝错误配置。nft 规则不进入 LiveCD。
- [ ] 运行 `cargo test --test install_modules --test networkmanager --test nftables --test caddy --test rust_module`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 清点所有内置 action 和 validate，逐项决定安装语义。保持原生配置入口、权限和敏感诊断隐藏，运行时专用校验提供等价离线路径。
- [ ] 同步每个受影响单元的规范片段与 VitePress 引用页。分别测试首次、保留 HOME、重试和正常 apply，禁止重启任务补跑。
- [ ] 复跑 `cargo test --test install_modules --test networkmanager --test nftables --test caddy --test rust_module` 至退出 0，核对输入与断言。再验证实际入口。在目标 chroot 应用带 Wi-Fi、nftables 和 Rust 的包，开机检查自动加载，LiveCD 状态前后不变。
- [ ] 执行共同检查，将实际版本与结果写回 [C2 #209](https://github.com/xingjianxu/dotm/issues/209)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 8 · [N1 #210](https://github.com/xingjianxu/dotm/issues/210) · 在 Arch LiveCD 自动接入网络，按需交互并隔离目标网络

**Files**　`src/install_cli/network.sh`、`docs/spec/install-network.md`。独立测试由 `tests/e2e/install-network.sh` 承担。

**Interfaces**　无直接前置。

`live_network_connect <连接描述目录> <工作目录>，成功返回 0，用户切换离线返回 20，退出或不可恢复错误返回非零`。输入为已合并的接口、地址族、拓扑和密文引用。

- [ ] tester 在列出的测试入口新增 `livecd_n1_contract` 场景。现有连接可达时不重配，无 DHCP 进入选择。Wi-Fi 密文和口令不出现在跟踪或日志，离线不探测。
- [ ] 运行 `bash tests/e2e/install-network.sh`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 先检查安装源，再有线 DHCP，再提供声明、静态、Wi-Fi、Shell、离线、退出。按依赖处理有线、Bond、VLAN 和网桥，禁止将输入当 Shell 代码。
- [ ] 手工修改后复查可达性，失败恢复临时变更。提供隔离网络与伪终端测试入口，保留原 NetworkManager 目标配置。
- [ ] 复跑 `bash tests/e2e/install-network.sh` 至退出 0，核对输入与断言。再验证实际入口。在客体内使用隔离的临时接口与伪终端验证分支及失败恢复，真实硬件未覆盖项单列。
- [ ] 执行共同检查，将实际版本与结果写回 [N1 #210](https://github.com/xingjianxu/dotm/issues/210)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 9 · [B1 #211](https://github.com/xingjianxu/dotm/issues/211) · 按系统盘及固件选择引导器，安装内核、微码并维护启动项

**Files**　`src/install_cli/boot.sh`、`docs/spec/install-boot.md`。独立测试由 `tests/e2e/install-boot.sh` 承担。

**Interfaces**　无直接前置。

`boot_plan <布局目录> <安装描述目录> 输出选定的引导器及包清单，boot_install <安装根> <计划目录> 在已校验根安装，boot_verify 复核`。

- [ ] tester 在列出的测试入口新增 `livecd_b1_contract` 场景。UEFI /efi 对应 UKI，UEFI /boot 对应普通内核和 initramfs，BIOS MBR 对应 GRUB。错误模式、容量不足、其他系统冲突在清盘前失败。
- [ ] 运行 `bash tests/e2e/install-boot.sh`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 支持显式 systemd_boot/grub 和多内核顺序，按实际 CPU 和根 UUID、子卷生成选项。按实机核对容量、NVRAM 和回退路径。
- [ ] 只更新本机启动文件。确认更新内核时能刷新对应产物并保留其他系统引导项。
- [ ] 复跑 `bash tests/e2e/install-boot.sh` 至退出 0，核对输入与断言。再验证实际入口。临时根检查两种 ESP 位置与 MBR，真实启动由 T2 在完整安装后复核。
- [ ] 执行共同检查，将实际版本与结果写回 [B1 #211](https://github.com/xingjianxu/dotm/issues/211)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 10 · [R1 #212](https://github.com/xingjianxu/dotm/issues/212) · 在原生 Arch 准备可校验的完整离线资源包与联网暂存材料

**Files**　`src/install_cli/resources.sh`、`src/install_cli/prepare-arch.sh`、`docs/spec/install-resources.md`。独立测试由 `tests/e2e/install-resources.sh` 承担。

**Interfaces**　无直接前置。

`prepare-arch.sh <需求目录> <输出目录>，resources_check <资源目录> <需求目录>`。使用带版本的 manifest.json 和版本、来源、文件名、字节长度、SHA-256、签名、架构、能力记录。

- [ ] tester 在列出的测试入口新增 `livecd_r1_contract` 场景。空白 Arch 根完整解析包组、provides、AUR、Snapper、内核、微码及 Rust 离线组件，不因管理机已装包而遗漏。损坏签名和越界归档被拒绝。
- [ ] 运行 `bash tests/e2e/install-resources.sh`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 针对干净的目标包数据库解析同一仓库快照。非 root 隔离构建 AUR，缓存按来源摘要及依赖锁定，接收指定的已验签 dotm 包。
- [ ] 禁止无签名回退和全局关闭校验。离线在网络隔离下核对完整本地事务。联网安装复用同一暂存流程，配套索引整体验证先于解包。
- [ ] 复跑 `bash tests/e2e/install-resources.sh` 至退出 0，核对输入与断言。再验证实际入口。原生 Arch VM-A 生成完整包，客体断网从空白根安装官方包、AUR 与工具链。其他 Linux 不提供离线打包后端。
- [ ] 执行共同检查，将实际版本与结果写回 [R1 #212](https://github.com/xingjianxu/dotm/issues/212)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 11 · [G1 #213](https://github.com/xingjianxu/dotm/issues/213) · 从主机声明生成配对安装脚本，完成密钥解锁与安装预检

**Files**　`src/install_cli.rs`、`src/install_cli/generate.rs`、`src/install_cli/declarations.rb`、`src/install_cli/preflight.sh`、`src/disk_cli.rs`、`src/build/context.rb`、`src/main.rs`、`src/completion_cli.rs`、`completions/dotm.fish`、`docs/spec/install.md`、`docs/site/install.md`。独立测试由 `tests/install_generate.rs`、`tests/e2e/fish-completion.sh` 承担。

**Interfaces**　直接前置为 [K1 #203](https://github.com/xingjianxu/dotm/issues/203)、[D1 #205](https://github.com/xingjianxu/dotm/issues/205)。

`dotm install generate --host <host> [--output <路径>] [--offline] [--no-identities]`。生成器提供 install_main 参数和经过核验的描述目录，普通构建跳过 install 块。

- [ ] tester 在列出的测试入口新增 `livecd_g1_contract` 场景。子目录默认输出 install-<host>.sh，不覆盖。错配资源包不联网，只有被选主机的引用密文入包。LiveCD 无 dotm 和 age 时仍能在联网前解密。
- [ ] 运行 `cargo test --test install_generate`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 求值 install 块、磁盘和普通包，发布前复核同一输入。识别重复挂载和启动文件管理。内嵌受信任的解密工具及口令加密私钥，支持 --identity 现场导入。
- [ ] 提供版本化安装描述、配对摘要和只读 plan，原子生成并验证输出。借助隔离的模块入口验收，在 I1 接通真正执行前禁止启动不完整写盘流程。
- [ ] 复跑 `cargo test --test install_generate` 至退出 0，核对输入与断言。再验证实际入口。从工作区运行 dotm install generate --host lab 及 bash install-lab.sh plan，核对不改盘、不连接、临时数据清理。
- [ ] 执行共同检查，将实际版本与结果写回 [G1 #213](https://github.com/xingjianxu/dotm/issues/213)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 12 · [I1 #214](https://github.com/xingjianxu/dotm/issues/214) · 打通一键安装流程、阶段报告及无重复清盘的故障恢复

**Files**　`src/install_cli.rs`、`src/install_cli/generate.rs`、`src/install_cli/runtime.sh`、`src/install_cli/recovery.sh`、`docs/spec/install.md`、`docs/site/install.md`、`docs/site/cli.md`、`README.md`、`design.md`。独立测试由 `tests/install_flow.rs`、`tests/e2e/install-flow.sh` 承担。

**Interfaces**　直接前置为 [G1 #213](https://github.com/xingjianxu/dotm/issues/213)、[D2 #207](https://github.com/xingjianxu/dotm/issues/207)、[C2 #209](https://github.com/xingjianxu/dotm/issues/209)、[P1 #204](https://github.com/xingjianxu/dotm/issues/204)、[R1 #212](https://github.com/xingjianxu/dotm/issues/212)、[N1 #210](https://github.com/xingjianxu/dotm/issues/210)、[B1 #211](https://github.com/xingjianxu/dotm/issues/211)、[T1 #206](https://github.com/xingjianxu/dotm/issues/206)。

`install_main "$@" 串联生成、网络、软件、磁盘、引导、__install-apply 及清理`。安装记录绑定主机、介质、包摘要、设备、布局和阶段。

- [ ] tester 在列出的测试入口新增 `livecd_i1_contract` 场景。损坏包、冲突声明、私钥错误、固件错和未确认设备保持全盘不变。中断重试不再清盘，设备换盘则停止。
- [ ] 运行 `cargo test --test install_flow`，先确认可复现上述缺失行为，排除工具链与夹具错误。
- [ ] 落实选项互斥、终端确认和安装前资源预取。挂载后用已验签的本地 pacman --root 事务安装软件与 dotm。在隔离的 chroot 内应用配置并设置快照，使用 arch-chroot 完成引导，复核 fstab 和引导。
- [ ] 确认登录途径，输出脱敏阶段报告和跳过项，按本轮归属清理挂载，默认不重启。验证没有首次启动部署服务。
- [ ] 复跑 `cargo test --test install_flow` 至退出 0，核对输入与断言。再验证实际入口。VM-A 生成脚本与资源包，VM-B 从介质执行并从新盘启动，确认安装后普通 plan 可读。
- [ ] 执行共同检查，将实际版本与结果写回 [I1 #214](https://github.com/xingjianxu/dotm/issues/214)。按本卡范围提交、独立复审、合并并在交付版本上复验。

### Task 13 · [T2 #215](https://github.com/xingjianxu/dotm/issues/215) · 独立验收同一版本的联网与离线装机、重装和中断恢复

**Files**　`docs/testing/acceptance.md`、`docs/testing/kvm.md`。独立测试由 `tests/e2e/livecd-acceptance.sh` 承担。

**Interfaces**　直接前置为 [I1 #214](https://github.com/xingjianxu/dotm/issues/214)。

`bash tests/e2e/livecd-acceptance.sh <run-id> 对应同一已合并提交，记录脚本、资源包、dotm、固件、模板及结果证据`。

- [ ] tester 在列出的测试入口新增 `livecd_t2_contract` 场景。同一提交在无网卡、无预装目标缓存、无配置工作区的目标上，使用实际配套包完成 AUR 与 Rust 工具链安装。错误口令、版本不兼容、缺依赖、资源包损坏和选中介质盘均在写盘前拒绝。失败重试保留原有对象且不重复清盘。移除介质可独立启动，常规 plan、apply 无虚假接管或动作。
- [ ] 先运行 `bash -n tests/e2e/livecd-acceptance.sh` 检查脚本语法，再用独立运行 ID 验证失败夹具会得到预期诊断。
- [ ] 建立在线和断网、两种 UEFI 挂载点及 BIOS、XFS 与 Btrfs、空盘与选择性重装的验收矩阵。比较每条拒绝路径的写盘前后证据。
- [ ] 核对登录、网络、权限、服务、Snapper、nftables 和更新内核后重启。记录真实 LiveCD 与模拟环境差异，失败归原卡，复测归档再清理。
- [ ] 运行 `bash tests/e2e/livecd-acceptance.sh <run-id>`，核对上述断言，逐例记录退出码、状态、标记内容和日志，缺真实介质不可报真实 LiveCD 通过。
- [ ] 执行共同检查，将实际版本与结果写回 [T2 #215](https://github.com/xingjianxu/dotm/issues/215)。按本卡范围提交、独立复审、合并并在交付版本上复验。

## 联合验收与交接

T2 核对同一提交的 Git SHA、包和脚本摘要、VM 模板、启动模式、运行 ID 与串口记录。至少覆盖在线 UEFI /boot XFS、断网 UEFI /efi Btrfs、BIOS MBR、选择性重装与断点恢复。按 T2 实际入口验收离线 AUR 与工具链、各类写前拒绝和开机后的常规部署。用成功及拒绝记录分别证明系统可启动、终端授权生效、数据和快照可追溯、服务开机生效、密钥不泄漏、重试不重复清盘。项目要求的归档位于 `/data/dotm/runs/<run-id>/`。清理运行期密钥、覆盖盘和临时网络，保留基线及脱敏证据。

按 [LiveCD 联合验收矩阵](../../testing/acceptance.md#livecd-acceptance)复核同一发行构建和最终测试入口。依据 [KVM 环境与归档](../../testing/kvm.md#livecd-acceptance-environment)准备真实介质，保存逐场景证据并清理专用客体。将合入后的实测版本、结果、未覆盖项和归档位置回写 [T2 #215](https://github.com/xingjianxu/dotm/issues/215)。
