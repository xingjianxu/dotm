# KVM 测试环境及产物管理

<a id="kvm"></a>

**第一版用 1 台 KVM 宿主机运行 2 台 Arch Linux 虚拟机。** 单机冒烟可以只启动 VM-A。完整验收需要两个独立的目标系统，以便在同一批应用中让一台失败、另一台成功，并分别检查磁盘和 SQLite。VM-A 兼任发起端和一个目标端，因此两台虚拟机就够了。KVM 宿主机只负责构建、编排和取回结果，不作为 dotm 的应用目标。

## 角色与资源

| 节点 | 初始配额 | 安装与职责 |
|---|---|---|
| KVM 宿主机 | 建议可用内存至少 8 GiB；`/data/dotm` 初始预留 80 GiB，按实际镜像、缓存及失败现场占用扩容 | Linux x86_64，启用 KVM，安装 QEMU、libvirt、`virsh`、`qemu-img` 及创建 NoCloud 种子盘的工具。源码仍在开发者的 Git 工作树中；宿主机上的构建交付 Arch 可运行的包。`virt-manager` 可用于人工查看，自动回归由脚本驱动。 |
| VM-A：`dotm-control` | 4 vCPU、4 GiB RAM、32 GiB 虚拟磁盘 | 安装 dotm（含 `dotm` 系统组与 `tmpfiles` 配置）、Ruby 3.2+/ERB、Git、OpenSSH 客户端与服务端、sudo、paru 及 `base-devel`。持有本轮配置工作区，执行离线构建、本机应用、SSH 分发和批量汇总。A 同时允许从 A 自身以 SSH 访问，以覆盖与 B 相同的远程入口。 |
| VM-B：`dotm-target` | 2 vCPU、2 GiB RAM、16 GiB 虚拟磁盘 | 精简 Arch、dotm 及其目标端运行依赖、OpenSSH 服务端、sudo（按用例可选预装 `paru` 以覆盖有/无 `paru` 场景）。验收开始和结束均确认找不到 `ruby`，无测试配置仓库，也未挂载宿主工作树。用于纯目标端、权限不足、故障和恢复用例。 |

## 建立可重建的环境

1. **固定镜像和软件来源。** 从 Arch 官方镜像站取带版本的 x86_64 cloudimg，记录精确文件名、下载地址、SHA-256 和验证信息。用与基线匹配的固定日期 Arch 仓库快照安装依赖，记录快照日期。将这些小型锁定信息放入 Git，下载的镜像、签名、软件包及缓存放入 `/data/dotm`。基线升级单独更新锁定信息并重跑双机验收。
2. **通过 libvirt 启动。** 只读基础 qcow2 派生 A、B 两份无 host 绑定、无应用记录的角色基线。每组端到端用例在角色基线上建立独立的可写覆盖盘，关机后才能舍弃或替换覆盖盘。用 cloud-init NoCloud 注入各机独立的实例标识、SSH 公钥和测试账号；基线中不预置跨机共用的 SSH 主机私钥、age 私钥或数据库。故障恢复用例在同一个覆盖盘上连续运行两次 `apply`，避免复位掩盖持久化错误。
3. **区分系统主机名、SSH 地址和逻辑 host。** 使用项目专用的 libvirt NAT 网络和 DHCP 地址预留。单组默认网段 `192.168.193.0/24`，宿主网关 `.1`，A 为 `.10`，B 为 `.11`；与现有路由冲突时改用空闲网段。并行运行不同组时使用独立的域名、网络名、网段和运行目录。为 A 生成本轮 SSH 配置与 `known_hosts`，分别测试 `hosts.rb` 的显式 IP 和未指定 IP 的别名回退。
4. **准备可验证的账号和权限。** A、B 都建立 SSH 测试登录账号 `runner`，配置目标用户 `alice` 分别使用 `/home/alice` 与 `/srv/home/alice`。在 VM-A 上同时准备属于 `dotm` 组的测试账号与非 `dotm` 组的普通账号，以分别覆盖免 `sudo` 本地应用、免 `sudo` 只读 `plan` 和按需触发 `sudo` 的路径。正向远程用例允许 `runner` 非交互提权运行目标端 dotm，并为 `aur_user` 准备 `paru` 构建与非交互安装测试权限；负向用例使用无此权限的账号。另设一个起初不存在的用户验证 `ensure_user`、`linger` 及用户级定时器。age 测试密钥在运行期生成；目标私钥只部署到对应测试客体。

## Git 与 `/data/dotm` 的边界

**生成测试环境的脚本应当提交到 dotm 的 Git 仓库，与代码、用例和镜像锁定清单一起评审。凡是项目产生、无需提交 Git 的过程性文件和测试产物，统一存放在 `/data/dotm`。** 目录按用途划分如下：

| 位置 | 保存内容 |
|---|---|
| Git：`scripts/kvm/` | 一个环境管理入口及其模板。实现初始化、启动、就绪检查、运行测试、收集结果、复位和销毁；保存 libvirt 网络/域模板、cloud-init 模板及镜像锁定清单。 |
| Git：`tests/e2e/` | 固定的 Ruby 配置、ERB 模板、故障注入用例、断言及预期结果。修改工作区的测试先复制用例到本轮运行目录。 |
| `/data/dotm/images/`、`/data/dotm/cache/` | 基础镜像、角色基线、包缓存、Cargo 下载缓存及其他可复用依赖。 |
| `/data/dotm/build/` | Cargo 编译输出、测试构建的二进制和 Arch 安装包。开发脚本设置 `CARGO_TARGET_DIR=/data/dotm/build/target`。 |
| `/data/dotm/runs/<run-id>/` | 本轮覆盖盘、种子盘、渲染后的 XML、测试仓库副本、SSH 配置与测试凭据、dotm 配置包、临时文件、标准输出、日志、报告和失败现场。临时路径如 `TMPDIR` 指向本轮子目录。 |

开发者工作树托管源代码、模板和文档；生成器直接把输出写入上述数据根目录。目录不可写时给出诊断，避免工具回落到仓库中的 `target/`、`tmp/` 或默认镜像池。客体中的应用仍使用产品真实路径，例如 `/var/lib/dotm/state.db`、`/run/dotm/apply.lock`、`/etc/dotm/age/keys.txt` 和目标账号的家目录；这些写入物理上保存在 `/data/dotm` 下的覆盖盘，取回宿主机的副本也归入对应运行目录。失败现场保存到本轮目录便于复现，清理操作以运行 ID 为边界，基础镜像和其他批次继续保留。

建议将未来的脚本接口统一为 `scripts/kvm/lab.sh up|test|collect|reset|down`，按运行 ID 区分批次。环境就绪检查应等待 SSH 和初始化实际完成，并记录镜像标识、dotm 构建标识和两个客体的角色检查结果。

<a id="two-vms"></a>

## 双机验收顺序

| 用例 | 设置与通过条件 |
|---|---|
| 同一份包在两端执行 | 使用两个全新、未绑定的覆盖盘。逻辑 host 固定为 `lab`，A 的 SSH 别名 `lab` 指向 B。在 A 上运行 `dotm config set host lab`，再用 `dotm plan` 和 `dotm apply` 在 A 本机执行。保持工作区不变，从 A 运行 `dotm apply --host lab`，确认即使 A 自己选用的配置也叫 `lab`，本次仍经 SSH 向 B 发送同一摘要的包。确认文件分别写入各自真实家目录，两个目标记录同一包摘要，B 全程不调用 Ruby。 |
| 多机批量与绑定 | 用另一组干净覆盖盘分别绑定 `node-a`、`node-b`。从 A 一次传两个 `--host` 选项。让 B 产生权限错误或冲突，A 应成功，B 需报告失败且成功记录不前移。另把错误的逻辑 host 路由至已绑定的 B，验证本机、SSH 均拒绝。各组之间复位覆盖盘，组内不删除 SQLite 来绕过绑定。 |
| 锁与两段式传输 | 同时向一个客体发起本机和 SSH 应用，检查两次操作借由 `/run/dotm/apply.lock` 串行且状态一致。验证两段式 stdin 帧的删除确认传递及传输截断或摘要错误时不得产生绑定、文件写入或新的成功记录。 |
| 文件故障、安全与恢复 | 在测试专用目录注入第二次写入失败，核对旧文件、成功版本和已完成记录。解除故障后用原覆盖盘再次应用，确认只补做未完成项；同时验证非交互删除候选、相对链接、非空目录保护、防符号链接越界写入和动作重试。 |
| 最新性、系统服务与敏感配置 | 在 A 预览后修改未提交模板或新建冲突入口，确认 B 收到新包。用真实 pacman（验证不 `-Sy`）、paru（验证降权构建 AUR 包及缺 `paru` 预检报错）、系统与用户 systemd 管理器验证补装、重载合并及 linger。用 `secret set`/`rekey` 及主机与用户分别持有的 age 私钥验证目标端解密与加密备份，并检查发起端输出不含测试明文。 |

每次运行保存可复现的输入标识、包摘要、逐主机退出码和结果；审批删除、账号权限及凭据相关用例只使用测试数据。宿主机的项目脚本在测试结束时检查源码工作树是否出现本轮意外生成的文件。测试环境的复位仅作用于测试夹具，与产品只应用当前工作区的语义相互独立。

配置依据：[Arch Linux 云镜像](https://geo.mirror.pkgbuild.com/images/latest/)、[Arch Linux Archive](https://archive.archlinux.org/repos/)、[QEMU 磁盘镜像文档](https://www.qemu.org/docs/master/tools/qemu-img.html)、[libvirt 网络定义](https://libvirt.org/formatnetwork.html)、[cloud-init NoCloud](https://docs.cloud-init.io/en/latest/reference/datasources/nocloud.html)。
