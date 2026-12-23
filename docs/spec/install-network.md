# Arch LiveCD 安装网络

联网安装先检查安装材料的实际 HTTP 或 HTTPS 来源。现有连接能访问全部来源时直接复用。否则尝试具备载波的有线接口及尚未启用的有线接口，再通过控制终端选择主机声明、有线 DHCP、静态地址、扫描 Wi-Fi、临时 Shell、切换离线或退出。临时 Shell 退出后重新检查来源。探测检查最终的 HTTP 成功状态，安装编排继续核对下载文件的签名和摘要。

## 安装脚本接口

脚本将 `network.sh`、`network.py` 和提供 Arch 镜像源规则的 `resources.py` 展开到同一目录，再从 Bash 加载 `network.sh`。以 LiveCD 的 root 身份调用 `live_network_connect DIR WORK`。`WORK` 由调用方创建，归当前用户所有，组和其他用户无访问权限。

`DIR/network.json` 为 UTF-8 JSON。

```json
{
  "schema": 1,
  "arch_mirror": "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch",
  "sources": ["https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db"],
  "connections": {
    "uplink": {"type": "ethernet", "interface": "enp1s0"}
  }
}
```

- `sources` 至少含一个无内嵌凭据的 HTTP 或 HTTPS URL。生成器应列出安装预检所需的来源。模块先发送 HEAD，遇到 405 或 501 时改用限定范围的 GET。对每个请求设置连接与传输时限，HTTPS 请求只跟随 HTTPS 重定向。
- 生成器在 `network.json` 中记录默认 Arch 镜像源（`arch_mirror`，默认 TUNA `https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch`），并在默认镜像为 HTTPS 时将其 `core.db` 写入 `sources`。LiveCD 按软件事务的镜像规则解析 `DOTM_ARCH_MIRROR`（脚本 `--mirror` 也会设置该变量）与默认 `arch_mirror`，探测最终 HTTPS 镜像源对应的 `core.db`。选择合法的本地 `file:///` 镜像时，只略过这个网络探测，软件准备阶段继续核对本地仓库。无效的镜像地址在尝试接入前报错。[Arch 软件事务](install-resources.md#arch-软件事务)
- `latest` 探测发布索引所在路径。`stable` 和固定正式标签探测 GitHub 仓库端点，具体 Release 的存在性、清单字段和包摘要由发布校验入口核对。[发布渠道](install-release.md#渠道)
- Rust 只探测本机各账号所请求工具链的实际 TOML 清单。清单地址采用资源准备阶段的镜像和版本规则，包含固定版本和带日期的渠道。多个账号共用同一清单地址时只探测一次，同一工具链使用不同镜像时分别探测。资源准备阶段继续下载并核对清单摘要。[Rust 安装资源](install-resources.md#准备输入)
- `connections` 是 [NetworkManager 内置模块](network/networkmanager.md)中合并后的 `connections:`，Ruby Symbol 按字符串序列化，已取消的连接可省略或写成 `null`。未声明目标网络时可传空对象。
- WPA-PSK 连接的 `psk_secret` 是配置包内密文 blob 的 SHA-256。调用方按该摘要把对应的已解密字节放在 `DIR/secrets/<blob SHA-256>`。敏感目录须位于 tmpfs，目录和文件归当前用户所有且禁止组和其他用户访问。模块按目标端规则检查整个文件，去掉尾随 CR/LF 后接受 8–63 字节 ASCII 口令或 64 字节十六进制密钥。

| 状态 | 返回值 | 编排要求 |
| --- | --- | --- |
| 全部来源可达 | 0 | 可继续联网预检。 |
| 在菜单中切换离线 | 20 | 重新执行离线材料检查。直接从离线入口运行时跳过本模块。 |
| 退出、缺少交互终端或无法恢复暂态 | 1 | 停止安装并完成清理。 |

安装预检和下载所需的临时连接在成功后保留。编排在结束、异常退出和从此前的中断恢复时调用 `live_network_cleanup WORK`，然后清理自己的暂存目录与解密材料。工作目录记录本轮资源标识及接口原状态。清理成功或没有本轮状态时返回 0，清理失败时返回 1 并保留记录以便重试。模块的菜单和诊断走控制终端或标准错误，标准输出留给调用方。模块的 Bash 入口可以在调用者开启跟踪时使用，口令和密钥数据只在 Python 和关联进程中处理。

## LiveCD 环境与临时连接

标准 Arch 安装介质上的 `systemd-networkd` 管理临时地址、路由及向 `systemd-resolved` 提供的 DNS。已运行其他网络管理器或无法确认其状态时，自动配置拒绝接管相关接口。识别不了的硬件或管理方式可在临时 Shell 现场处理，由操作者管理 Shell 内的变更。自动配置尝试失败后撤回本轮临时接口、网络配置及无线关联，再返回选择。

- 有线 DHCP 使用 IPv4 DHCP 和 IPv6 自动配置。静态地址可独立为 IPv4、IPv6 设置地址及可选网关、DNS。
- 使用主机声明时，按依赖准备有线端口、Bond、VLAN 和网桥。在控制器端口和默认禁用地址的 VLAN 父连接上只准备链路。尝试有线拓扑后，按 `autoconnect_priority:` 从高到低试用 Wi-Fi 候选。一条可用路径足以完成接入。LiveCD 的显式试用与目标端的 `activate:`、`autoconnect:` 相互独立。 预览和安装报告列出目标声明中明确设置 `autoconnect: false` 的连接名。
- 使用 `iwctl` 或 `iw` 扫描，再由本轮临时 `wpa_supplicant` 单元关联。支持开放网络、RSN WPA-PSK 和隐藏 SSID。连接前检查已有无线关联，必要时暂停空闲的 iwd。如果 iwd 随之注销站点接口，就在原无线设备上创建同名临时站点接口。清理时撤回临时接口，确认临时单元已经停止后再恢复 iwd。Wi-Fi 口令从无回显的终端读取。PSK 仅写入 `/run` tmpfs 内归 root 所有的私有配置，退出或失败时移除该配置。
- 各接口使用 `/run/systemd/network/` 内仅匹配该接口的临时文件。清理时移除文件并重载原规则，删除本轮创建的虚拟设备。已有的目标 NetworkManager 连接仍由原模块负责生成和部署。

## 验证入口

在专用 Arch 客体内运行 `bash tests/e2e/install-network.sh`，用隔离的网络、临时接口和伪终端验证探测、选择及恢复。替换命令的用例应按模拟覆盖记录。无线芯片、实际接入点及目标首次开机的联网场景须另行观察。
