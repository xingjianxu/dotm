# KVM 测试环境及产物管理

<a id="kvm"></a>

**第一版用 1 台 KVM 宿主机运行 2 台 Arch Linux 虚拟机。** 单机冒烟可以只启动 VM-A。完整验收需要两个独立的目标系统，以便在同一批应用中让一台失败、另一台成功，并分别检查磁盘和 SQLite。VM-A 兼任发起端和一个目标端，因此两台虚拟机就够了。KVM 宿主机只负责构建、编排和取回结果，不作为 dotm 的应用目标。

## 角色与资源

| 节点 | 初始配额 | 安装与职责 |
|---|---|---|
| KVM 宿主机 | 建议可用内存至少 8 GiB；`/data/dotm` 初始预留 80 GiB，按实际镜像、缓存及失败现场占用扩容 | Linux x86_64，启用 KVM，安装支持 Unix socket SSH 转发与 stream 网卡的 QEMU（含 `qemu-img`）、Python 3.11+、OpenSSH、socat、curl、GnuPG、xorriso。脚本直接启动 QEMU。源码仍在开发者的 Git 工作树中；宿主机上的构建交付 Arch 可运行的包。 |
| VM-A：`dotm-control` | 4 vCPU、4 GiB RAM、32 GiB 虚拟磁盘 | 安装 dotm（含 `dotm` 系统组与 `tmpfiles` 配置）、Ruby 3.4.x 与 ERB、Git、OpenSSH 客户端与服务端、sudo、paru 及 `base-devel`。持有本轮配置工作区，执行离线构建、本机应用、SSH 分发和批量汇总。A 同时允许从 A 自身以 SSH 访问，以覆盖与 B 相同的远程入口。 |
| VM-B：`dotm-target` | 2 vCPU、2 GiB RAM、16 GiB 虚拟磁盘 | 精简 Arch、dotm 及其目标端运行依赖、OpenSSH 服务端、sudo（按用例可选预装 `paru` 以覆盖有/无 `paru` 场景）。验收开始和结束均确认找不到 `ruby`，无测试配置仓库，也未挂载宿主工作树。用于纯目标端、权限不足、故障和恢复用例。 |

## 建立可重建的环境

1. **固定镜像和软件来源。** 首次准备或升级本地模板时，从 Arch 官方镜像站取带版本的 x86_64 cloudimg，记录精确文件名、下载地址、SHA-256 和验证信息。用与基线匹配的固定日期 Arch 仓库快照安装依赖，记录快照日期。将这些小型锁定信息放入 Git，下载的镜像、签名、软件包及缓存放入 `/data/dotm`。基线升级单独更新锁定信息并重跑双机验收。
2. **用 QEMU 直接启用 KVM。** 只读基础 qcow2 派生 A、B 两份无 host 绑定、无应用记录的角色基线。准备角色基线时从固定快照安装系统依赖，封存前清除 cloud-init 实例缓存、机器标识与 SSH 主机密钥。每组端到端用例从角色基线建立独立的可写覆盖盘，通过 cloud-init NoCloud 注入独立的实例标识、SSH 公钥和测试账号。故障恢复用例在同一个覆盖盘上连续运行两次 `apply`，复位仅在关机后替换覆盖盘。
3. **区分系统主机名、SSH 地址和逻辑 host。** 每组 A/B 通过本轮目录内的 QEMU stream Unix socket 直接互访，独立分配测试网段，首组默认使用 `192.168.193.0/24`，A 为 `.10`，B 为 `.11`。每台客体另有一张使用 QEMU NAT/DHCP 的网卡，用于访问 Arch 快照。宿主 SSH 通过各客体私有的 Unix 转发 socket 接入。脚本无需配置宿主网桥、防火墙或监听 TCP 端口。脚本为客体生成 SSH 配置和 `known_hosts`，供 `hosts.rb` 验证显式 IP 与别名回退。
4. **准备可验证的账号和权限。** A、B 都建立 SSH 测试登录账号 `runner`，配置目标用户 `alice` 分别使用 `/home/alice` 与 `/srv/home/alice`。在 VM-A 上同时准备属于 `dotm` 组的测试账号与非 `dotm` 组的普通账号，以分别覆盖免 `sudo` 本地应用、免 `sudo` 只读 `plan` 和按需触发 `sudo` 的路径。正向远程用例允许 `runner` 非交互提权运行目标端 dotm，并为 `aur_user` 准备 `paru` 构建与非交互安装测试权限；负向用例使用无此权限的账号。另设一个起初不存在的用户验证 `account`、`linger` 及用户级定时器。age 测试密钥在运行期生成；目标私钥只部署到对应测试客体。

## Git 与 `/data/dotm` 的边界

**生成测试环境的脚本应当提交到 dotm 的 Git 仓库，与代码、用例和镜像锁定清单一起评审。凡是项目产生、无需提交 Git 的过程性文件和测试产物，统一存放在 `/data/dotm`。** 目录按用途划分如下：

| 位置 | 保存内容 |
|---|---|
| Git：`scripts/kvm/` | 双机及安装环境管理入口，包含 QEMU 编排、cloud-init 模板及镜像锁定清单。 |
| Git：`tests/e2e/` | 固定的 Ruby 配置、ERB 模板、故障注入用例、断言及预期结果。修改工作区的测试先复制用例到本轮运行目录。 |
| `/data/dotm/images/`、`/data/dotm/cache/` | 基础镜像、角色基线、包缓存、Cargo 下载缓存及其他可复用依赖。 |
| `/data/dotm/build/` | Cargo 编译输出、测试构建的二进制和 Arch 安装包。开发脚本设置 `CARGO_TARGET_DIR=/data/dotm/build/target`。 |
| `/data/dotm/runs/<run-id>/` | 本轮覆盖盘、种子盘、QEMU/NoCloud 配置和日志、测试仓库副本、SSH 配置与测试凭据、dotm 配置包、临时文件、标准输出、日志、报告和失败现场。临时路径如 `TMPDIR` 指向本轮子目录。 |

开发者工作树托管源代码、模板和文档；生成器直接把输出写入上述数据根目录。目录不可写时给出诊断，避免工具回落到仓库中的 `target/`、`tmp/` 或默认镜像池。客体中的应用仍使用产品真实路径，例如 `/var/lib/dotm/state.db`、`/run/dotm/apply.lock`、`/etc/dotm/age/keys.txt` 和目标账号的家目录；这些写入物理上保存在 `/data/dotm` 下的覆盖盘，取回宿主机的副本也归入对应运行目录。任务期间可用同一覆盖盘复验故障。相关任务结束后，按运行 ID [清理虚拟机](#task-vm-cleanup)。

## 实验室入口

<a id="local-vm-templates"></a>

### 从本地模板创建测试虚拟机

新建或复位测试虚拟机时，必须从宿主机 `/data/dotm/images/roles/<基线标识>/` 下已有的只读角色基线派生独立的可写覆盖盘。VM-A 使用 `a.qcow2`，VM-B 使用 `b.qcow2`。禁止为新建或复位测试虚拟机从网络下载镜像。

运行会创建覆盖盘的命令前，先确认当前工作树所需角色的本地模板及其镜像链齐全。缺少角色基线时，`up` 和 `reset` 会尝试构建基线，可能触发联网下载。若所需模板或镜像链有缺项，暂停创建或复位并报告缺项。

```bash
scripts/kvm/lab.sh check
scripts/kvm/lab.sh up milestone-1
scripts/kvm/lab.sh test milestone-1
scripts/kvm/lab.sh collect milestone-1
ssh -F /data/dotm/runs/milestone-1/current/ssh_config a
ssh -F /data/dotm/runs/milestone-1/current/ssh_config admin-b
scripts/kvm/lab.sh down milestone-1
```

模板构建流程从 [image.lock.json](../../scripts/kvm/image.lock.json) 读取精确镜像、签名密钥、SHA-256 与 Arch 快照日期。脚本校验 Arch 签署的摘要，再构建只读的角色基线。从模板派生的虚拟机启动后，A 有 Ruby/ERB、Git 与 `base-devel`，B 有 OpenSSH 和 sudo。产品用例通过 `admin-a`、`admin-b` 安装本轮 dotm Arch 包，并按需要准备 `paru` 和测试包。

### 验证 LiveCD 安装

`scripts/kvm/install-lab.sh` 使用和双机实验室相同的 VM-A 与 VM-B 本地模板。创建运行前验证两份模板的完整 qcow2 链，缺项时立即退出。该入口只读取本地模板与介质。准备 QEMU 自带的 `qemu-img` 和 `qemu-io`、xorriso、socat 及 KVM。UEFI 默认查找 QEMU 附带的 x86_64 非 Secure Boot EDK II 固件，其他本地 OVMF 配对可同时通过 `DOTM_LAB_OVMF_CODE` 和 `DOTM_LAB_OVMF_VARS` 指定。固件代码以只读方式挂接，每批单独复制可写的变量文件。

每批使用全新的运行 ID。默认配额来自 VM-B，可用 `--role a` 选择 VM-A。系统盘 `DOTM-SYSTEM` 是选定角色的独立覆盖盘，其中零簇覆盖整个虚拟容量，初始没有分区或文件系统。另有一块独立 4 GiB 数据盘 `DOTM-DATA`，初始 1 MiB 偏移处放置 4096 字节的 `0x5a` 标记。用客体的 `lsblk -o NAME,SIZE,TYPE,SERIAL` 核对盘的角色，再在安装器中选择目标。系统盘与数据盘通常分别对应 `/dev/vda` 和 `/dev/vdb`。

VM-A 默认分配 4096 MiB 内存，VM-B 默认分配 2048 MiB。用 `up --memory-mib N` 可为大型离线包解包和 LiveCD 临时文件分配更多空间，取值为 1024 至 131072 的整数。后续 `boot` 沿用该批配置，报告的 `memory_mib` 记录分配值。

使用本地制作或预先核验的安装 ISO，保留输入路径、摘要及制作或来源信息。有离线包、脚本和其他输入时，可把它们放进另一张只读 ISO，并在 `up` 增加 `--resources-iso <路径> --resources-iso-sha256 <摘要>`。固件可选 `--firmware bios` 或 `--firmware uefi`。默认接入 QEMU NAT，指定 `--offline` 后省略客体网卡，串口和 VNC 仍经本机 Unix socket 接入。

```bash
# 在宿主机设置 INSTALL_ISO 和 INSTALL_SHA256 后运行
scripts/kvm/lab.sh check
scripts/kvm/install-lab.sh check --firmware uefi \
  --iso "$INSTALL_ISO" --iso-sha256 "$INSTALL_SHA256"
scripts/kvm/install-lab.sh up install-uefi --firmware uefi --offline --memory-mib 6144 \
  --iso "$INSTALL_ISO" --iso-sha256 "$INSTALL_SHA256"
socat STDIO,rawer,escape=0x1d UNIX-CONNECT:/data/dotm/runs/install-uefi/install/serial.sock
scripts/kvm/install-lab.sh collect install-uefi

# 在客体完成安装并关机后，可以先采集关机磁盘快照
scripts/kvm/install-lab.sh collect install-uefi --snapshot before-first-boot
scripts/kvm/install-lab.sh boot install-uefi --offline
socat STDIO,rawer,escape=0x1d UNIX-CONNECT:/data/dotm/runs/install-uefi/install/serial.sock
scripts/kvm/install-lab.sh collect install-uefi
scripts/kvm/install-lab.sh down install-uefi
```

用 Ctrl-] 退出宿主机上的 socat 会话。对需要在固件界面编辑启动项的 ISO，先通过同目录的 `vnc.sock` 进入客体，再用该 ISO 支持的方式启用 `console=ttyS0,115200n8`。安装后的系统也需配置串口控制台，才能记录其引导和登录。 `boot` 只挂接本批系统盘和数据盘，并沿用固件、变量和此前的联网设置，可用 `--offline` 或 `--online` 改变联网设置。

缺少本地安装介质时，可运行 `up <运行 ID> --simulated-system`。此时先用额外的角色覆盖盘与 cloud-init 种子模拟安装环境，空白目标盘仍独立。随后 `boot <运行 ID>` 只挂接预装的角色覆盖盘和数据盘，以验收拆除介质后的启动路径。模拟安装阶段的 cloud-init 完成后可在串口用测试账号 `install-lab` 和同名密码登录。角色基线的网络和时钟服务可能在断网时等待。模拟结果写入报告的 `simulation` 字段，使用本地安装 ISO 时输入写入 `real_iso` 字段。

`/data/dotm/runs/<运行 ID>/install/` 保存累计串口日志 `serial.log`、初始零簇范围 `blank-system-map.json`、最新的 `report.json` 及各阶段最后一次在线采集的报告。在线报告用 QMP 记录网卡和挂接的介质。关机后核对数据盘标记，可用 `collect --snapshot <名称>` 同时对系统盘和数据盘创建 qcow2 快照，并归档快照元数据。`down` 停止本批客体、采集关机报告并删除本批覆盖盘、种子盘、OVMF 变量与连接文件，保留日志和报告。同一运行 ID 随后可回读报告，重新测试时使用新 ID。独立夹具可通过 `DOTM_LAB_ROOT` 指向不同的绝对数据根，根目录内保持相同的 `images/` 和 `runs/` 结构。

<a id="livecd-acceptance-environment"></a>

#### LiveCD 联合验收环境

在宿主机用 `scripts/kvm/lab.sh check` 核对 KVM、工具和数据根。另准备 Bash、Python 3.11+、Git、SSH、`gh`、`jq`、GNU coreutils、tar 和 `zstd`，供验签、取包、介质准备和串口编排使用。检查本地 VM-A/B 模板和完整镜像链、UEFI 固件，以及足够容纳 LiveCD 临时空间的内存和磁盘资源。VM-A 使用已有本地基线派生的测试客体，准备 Ruby 3.4.x 与 ERB、本地暂存空间、Arch/AUR 构建工具和安装资源。仅 VM-A 制作输入。联合验收依次启动独立 VM-B，每例分配 32768 MiB 内存，写盘操作限于当例的客体测试盘。

| 环境变量 | 填写要求 |
| --- | --- |
| `INSTALL_ISO`、`INSTALL_SHA256` | 已有本地 Arch x86_64 安装 ISO 的绝对路径和 SHA-256。可使用预先核验的 ISO，或从现有 Arch 客体用 `archiso` 的 `releng` 配置制作，记录来源、配置和内核版本。UEFI 和 BIOS 均应引导至主机名 `archiso` 的测试 LiveCD，启用 `console=ttyS0,115200n8` 和 `ttyS0` 上的 root 自动登录。介质提供 `jq` 和 Python 3，起始无 dotm、Ruby、age 和 `gh`。 |
| `DOTM_LIVECD_SSH_CONFIG` | 宿主机可读的 VM-A SSH 配置绝对路径。别名 `admin-a` 使用普通用户并可非交互 `sudo`，以便从本轮 Arch 工具链准备实际安装材料。 |
| `DOTM_LIVECD_RELEASE_DIR` | 宿主机上的只读发行输入目录，包含 `trusted-root.jsonl`、`verified-index.json`、`verified.json` 和单个匹配的 `dotm-*.pkg.tar.zst`。按下文保存真实 `latest` 认证结果。 |
| `DOTM_LIVECD_PRODUCT_SHA` | 上述发行包对应的完整 Git SHA，应在本地 `origin/master` 的历史上。检出相同的产品源码。若测试或文档另有改动，确认产品源码和构建输入仍与该发行提交一致，并记录验收脚本所在提交或差异。 |
| `DOTM_LIVECD_KERNEL` | 用于在线场景升级的 Arch `linux-*.pkg.tar.zst` 绝对路径，旁边应有同名追加 `.sig` 的官方包签名。选择比安装镜像源中内核更新且可在同一客体启动的版本。 |
| `DOTM_ARCH_MIRROR` | 可选。Arch pacman 官方镜像源地址（HTTPS 或本地 `file:///`），未设置时默认使用 TUNA 镜像源 `https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch`。 |
| `DOTM_ARCH_AUR_CACHE` | `offline` 场景必需。VM-A 内事先准备的 root 专用 `0700` 缓存目录的绝对路径，供构建离线资源。该目录不挂入测试目标。 |
| `DOTM_LAB_ROOT` | 可选。已存在的绝对数据根，默认为 `/data/dotm`，包含同一套 `images/` 和 `runs/` 结构。数据根使用实际路径，数据根和 `runs/` 均由当前用户拥有。 |

在选定的发行输入目录中，使用 [发布渠道校验入口](../spec/install-release.md#手工调用与离线验证)生成 `trusted-root.jsonl`，用 `resolve latest --index-out` 保存 `verified-index.json`。按解析出的固定 URL 取得软件包，再用 `verify latest` 对照索引、信任根和软件包，传入 `--require install-apply-v1`，将验证输出保存为 `verified.json`。核对 `git_sha` 与 `DOTM_LIVECD_PRODUCT_SHA` 一致，记录包的 SHA-256。同轮准备和目标安装须使用这个提交的构建。如果 `latest` 在运行中切换，记录不匹配并用当前版本的匹配源码和发行材料重新准备。完成环境后运行 [LiveCD 联合验收](acceptance.md#livecd-acceptance)。

测试入口为每例派生独立的 VM-B 角色覆盖盘，先确认空白 `DOTM-SYSTEM`、带标记的 `DOTM-DATA` 及要保护的光盘。原生 Arch LiveCD 与 `DOTMINPUT` 分别只读挂接。`DOTMINPUT` 含生成的安装脚本与适用的配对归档、验证脚本、`expected-sha`、`expected-version` 和 `fixtures.sha256`，在线例另附 `kernel/`。断网场景完全省略客体网卡。首次开机前拔除两张光盘，冷启动前后通过 QMP 和客体报告回读设备。`report.json` 的 `real_iso` 应有输入摘要，`simulation` 应为空。`--simulated-system` 只覆盖实验室生命周期和预装系统引导，真实安装仍须用 ISO、生成脚本和配套材料走完写盘与开机。

联合运行目录 `runs/<run-id>/` 保存 `preflight.log`、`environment.txt`、`release.json` 和 `results.tsv`。各场景子目录的 `guest.txt` 指向独立客体运行 ID，`fixtures.sha256` 和 `resources.iso.sha256` 保存材料摘要，`prepare.log`、`exercise.log`、`verify.log` 和在线例的 `updated.log` 保存各阶段脱敏输出。`installer-running.json`、`first-boot-running.json` 和在线例的 `updated-boot-running.json` 记录 QMP 设备与网络。底层客体运行目录的 `install/` 另存串口和模板、设备、数据标记报告。

清理前核对 `templates_unchanged` 和关机报告的 `data_marker.preserved`。所有测试凭据均为临时合成数据，用受限文件传递，归档只保留脱敏证据。测试入口清理本轮 QEMU、覆盖盘、固件变量、资源 ISO 和 VM-A 私有准备目录，确认本轮连接文件和凭据没有残留，保留本地模板、发行输入与验收记录。检查 `results.tsv` 的清理状态，若需手动收尾，使用 `guest.txt` 中的客体运行 ID 执行 `scripts/kvm/install-lab.sh down <客体运行 ID>`，并按该例的 `cleanup.log` 核对其他残留。[虚拟机清理约定](#task-vm-cleanup)

### 构建和安装 dotm Arch 包

将待验收的 Git 树复制到 VM-A，由非 root 构建账号使用快照里的 Rust 和 `base-devel` 打包。从检出的 `packaging/arch` 目录运行 `makepkg`。用 `BUILDDIR` 和 `PKGDEST` 指定客体内的构建及产物目录，并记录 Git 提交与包的 SHA-256。在 A、B 上分别用 `sudo pacman -U <dotm 包路径>` 安装同一份包。包安装后，可在全新 A 上用 root 运行 `tests/e2e/arch-sudo.sh`，验证本机权限与两段式收包并生成供 B 使用的帧。运行脚本需要 `sqlite` 和 `python`。

`up` 等待 SSH 和 cloud-init 完成。生成的宿主 SSH 配置中，`a`、`b` 使用 `runner`，`admin-a`、`admin-b` 用于测试环境管理。从 A 可运行 `ssh lab` 访问 B，`dotm-control` 与 `dotm-target` 别名对应各自的测试 IP。使用 `up <run-id> --a-only` 运行单机冒烟。使用 `up <run-id> --subnet <私有 IPv4 /24>` 指定测试网段。需要真实桌面会话时，新建运行时指定 `up <run-id> --desktop b`。角色的 VNC 仅监听 `current/b/vnc.sock`，QMP 可在同目录接入键盘和截图。

`test` 校验角色、主机密钥、家目录、网络和 SSH。 `collect` 在本轮目录写入 `report.json`，包含镜像与覆盖盘链、QEMU/KVM 状态、可用的客体日志和已安装的 dotm 版本。启动失败时，先查看本轮 `bootstrap/` 或 `current/` 内的 QEMU、串口和初始化日志。

`down` 先请求客体关机。如果 QMP 失去响应，脚本核对进程身份，再通过 Linux pidfd 停止对应的 QEMU。成功停止后保留覆盖盘和日志。再次运行 `up` 可复用该覆盖盘。 `reset` 先关机，将旧覆盖盘和日志归档到本轮的 `previous/`，再从角色基线启动新覆盖盘。不同批次可并行执行，复位或关闭只影响指定批次。

<a id="task-vm-cleanup"></a>

### 清理已结束任务的虚拟机

虚拟机所服务的任务全部结束后，收集验收所需的日志和报告，再执行 `scripts/kvm/lab.sh down <run-id>`，确认该批次的 QEMU 进程已退出。删除该运行目录下 `current/`、`previous/`、`bootstrap/` 中的覆盖盘、种子盘、临时凭据和连接配置，最后删除 `run.json` 以释放网段。保留验收日志和报告、基础镜像、角色基线及继续服务其他任务的虚拟机。后续运行使用新的运行 ID，从角色基线建立覆盖盘。

<a id="two-vms"></a>

## 双机验收顺序

| 用例 | 设置与通过条件 |
|---|---|
| 同一份包在两端执行 | 使用两个全新、未绑定的覆盖盘。逻辑 host 固定为 `lab`，A 的 SSH 别名 `lab` 指向 B。在 A 上运行 `dotm config set host lab`，再用 `dotm plan` 和 `dotm apply` 在 A 本机执行。保持工作区不变，从 A 运行 `dotm apply --host lab`，确认即使 A 自己选用的配置也叫 `lab`，本次仍经 SSH 向 B 发送同一摘要的包。确认文件分别写入各自真实家目录，两个目标记录同一包摘要，B 全程不调用 Ruby。 |
| 多机批量与绑定 | 用另一组干净覆盖盘分别绑定 `node-a`、`node-b`。从 A 一次传两个 `--host` 选项。让 B 产生权限错误或冲突，A 应成功，B 需报告失败且成功记录不前移。另把错误的逻辑 host 路由至已绑定的 B，验证本机、SSH 均拒绝。各组之间复位覆盖盘，组内不删除 SQLite 来绕过绑定。 |
| 锁与两段式传输 | 同时向一个客体发起本机和 SSH 应用，检查两次操作借由 `/run/dotm/apply.lock` 串行且状态一致。验证两段式 stdin 帧的删除确认传递及传输截断或摘要错误时不得产生绑定、文件写入或新的成功记录。 |
| 文件故障、安全与恢复 | 在测试专用目录注入第二次写入失败，核对旧文件、成功版本和已完成记录。解除故障后用原覆盖盘再次应用，确认只补做未完成项；同时验证非交互删除候选、相对链接、非空目录保护、防符号链接越界写入和动作重试。 |
| 最新性、系统服务与敏感配置 | 在 A 预览后修改未提交模板或新建冲突入口，确认 B 收到新包。用真实 pacman（验证不 `-Sy`）、paru（验证降权构建 AUR 包及缺 `paru` 预检报错）、系统与用户 systemd 管理器验证补装、重载合并及 linger。用 `secret set` 与工作区级 `key rotate` 验证目标端解密与加密备份，每台安装同一把工作区私钥，并检查发起端输出不含测试明文。 |

每次运行保存可复现的输入标识、包摘要、逐主机退出码和结果；审批删除、账号权限及凭据相关用例只使用测试数据。宿主机的项目脚本在测试结束时检查源码工作树是否出现本轮意外生成的文件。测试环境的复位仅作用于测试夹具，与产品只应用当前工作区的语义相互独立。

配置依据：[Arch Linux 云镜像](https://geo.mirror.pkgbuild.com/images/latest/)、[Arch Linux Archive](https://archive.archlinux.org/repos/)、[QEMU 磁盘镜像文档](https://www.qemu.org/docs/master/tools/qemu-img.html)、[QEMU 系统调用与网络选项](https://www.qemu.org/docs/master/system/qemu-manpage.html)、[cloud-init NoCloud](https://docs.cloud-init.io/en/latest/reference/datasources/nocloud.html)。
