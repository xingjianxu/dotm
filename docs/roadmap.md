# dotm v1 任务路线图

首个里程碑用同一份包在本机和远程 Arch 客体生成相同配置。其余任务扩展到文件撤回、软件包与服务、敏感配置和环境变量，最后在同一构建上运行整版验收。

从下表进入 GitHub Issue 查看任务正文和验收记录。直接前置按卡内所需结果放行；无依赖关系的任务可分别领取，领取前按 [AGENTS.md](../AGENTS.md) 核对共同写入点。

## 首个里程碑

| 任务卡 | 直接前置 |
| --- | --- |
| [#1 在 KVM 上重建两个隔离的 Arch 验收客体](https://github.com/xingjianxu/dotm/issues/1) | 无 |
| [#2 从主机与 feature 入口求值 Ruby 并渲染 ERB](https://github.com/xingjianxu/dotm/issues/2) | 无 |
| [#3 构建离线配置包并识别工作区缓存失效](https://github.com/xingjianxu/dotm/issues/3) | [#2](https://github.com/xingjianxu/dotm/issues/2) |
| [#4 读取 dotm 本地设置并按预设、绑定或 hostname 选择主机](https://github.com/xingjianxu/dotm/issues/4) | [#2](https://github.com/xingjianxu/dotm/issues/2) |
| [#5 按实机状态解析声明并输出只读 plan](https://github.com/xingjianxu/dotm/issues/5) | [#3](https://github.com/xingjianxu/dotm/issues/3)、[#4](https://github.com/xingjianxu/dotm/issues/4) |
| [#6 在锁内完成本机应用并从部分写入失败恢复](https://github.com/xingjianxu/dotm/issues/6) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#5](https://github.com/xingjianxu/dotm/issues/5) |
| [#7 安装 Arch 目标端并按本机资源权限选择 sudo](https://github.com/xingjianxu/dotm/issues/7) | [#6](https://github.com/xingjianxu/dotm/issues/6) |
| [#8 通过 SSH 校验并应用两段式标准输入中的配置包](https://github.com/xingjianxu/dotm/issues/8) | [#7](https://github.com/xingjianxu/dotm/issues/7) |
| [#9 验收同一份配置包在本机和远程 Arch 的完整应用](https://github.com/xingjianxu/dotm/issues/9) | [#8](https://github.com/xingjianxu/dotm/issues/8) |

## 文件与多机管理

| 任务卡 | 直接前置 |
| --- | --- |
| [#10 首次覆盖未受管普通文件时保存原位备份](https://github.com/xingjianxu/dotm/issues/10) | [#6](https://github.com/xingjianxu/dotm/issues/6) |
| [#11 撤回最后一条文件声明后处理保留、删除或延期](https://github.com/xingjianxu/dotm/issues/11) | [#8](https://github.com/xingjianxu/dotm/issues/8) |
| [#506 撤回文件声明时恢复接管前的原件](https://github.com/xingjianxu/dotm/issues/506) | [#10](https://github.com/xingjianxu/dotm/issues/10)、[#11](https://github.com/xingjianxu/dotm/issues/11)、[#20](https://github.com/xingjianxu/dotm/issues/20) |
| [#12 按 jobs 并行应用多台主机并汇总各自结果](https://github.com/xingjianxu/dotm/issues/12) | [#11](https://github.com/xingjianxu/dotm/issues/11) |
| [#13 从本机或 SSH 导入文件、目录和链接并维护 imports.rb](https://github.com/xingjianxu/dotm/issues/13) | [#8](https://github.com/xingjianxu/dotm/issues/8) |
| [#57 导入配置直接写入用户指定的 Ruby 文件](https://github.com/xingjianxu/dotm/issues/57) | [#13](https://github.com/xingjianxu/dotm/issues/13)、[#20](https://github.com/xingjianxu/dotm/issues/20) |
| [#59 递归部署目录并用一条声明导入目录树](https://github.com/xingjianxu/dotm/issues/59) | [#57](https://github.com/xingjianxu/dotm/issues/57) |
| [#61 整目录导入使用 Ruby 权限与 .keep](https://github.com/xingjianxu/dotm/issues/61) | [#59](https://github.com/xingjianxu/dotm/issues/59) |
| [#73 将 import 的配置来源简化为本机路径](https://github.com/xingjianxu/dotm/issues/73) | [#13](https://github.com/xingjianxu/dotm/issues/13) |
| [#75 为整目录导入与 Ruby directory 添加排除规则](https://github.com/xingjianxu/dotm/issues/75) | [#61](https://github.com/xingjianxu/dotm/issues/61)、[#73](https://github.com/xingjianxu/dotm/issues/73) |
| [#77 随 dotm 交付可按名称引用的内置 module 与 feature](https://github.com/xingjianxu/dotm/issues/77) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#3](https://github.com/xingjianxu/dotm/issues/3)、[#57](https://github.com/xingjianxu/dotm/issues/57)、[#65](https://github.com/xingjianxu/dotm/issues/65)、[#75](https://github.com/xingjianxu/dotm/issues/75) |
| [#79 统一并优化 Ruby DSL 设计与文档](https://github.com/xingjianxu/dotm/issues/79) | [#69](https://github.com/xingjianxu/dotm/issues/69)、[#70](https://github.com/xingjianxu/dotm/issues/70)、[#75](https://github.com/xingjianxu/dotm/issues/75)、[#77](https://github.com/xingjianxu/dotm/issues/77) |
| [#81 内置 SSH 客户端、账号授权公钥与 sshd 配置模块](https://github.com/xingjianxu/dotm/issues/81) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#77](https://github.com/xingjianxu/dotm/issues/77)、[#79](https://github.com/xingjianxu/dotm/issues/79) |
| [#83 将用户级 SSH 内置模块收拢为 builtin/ssh](https://github.com/xingjianxu/dotm/issues/83) | [#81](https://github.com/xingjianxu/dotm/issues/81) |
| [#86 支持为 module 与 feature 声明固有 scope 并统一系统专用 systemd 作用域推断](https://github.com/xingjianxu/dotm/issues/86) | [#79](https://github.com/xingjianxu/dotm/issues/79)、[#83](https://github.com/xingjianxu/dotm/issues/83) |
| [#96 内置 Xray 配置模块并支持 JSON 字符串敏感项拼接](https://github.com/xingjianxu/dotm/issues/96) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#69](https://github.com/xingjianxu/dotm/issues/69)、[#77](https://github.com/xingjianxu/dotm/issues/77)、[#86](https://github.com/xingjianxu/dotm/issues/86) |
| [#100 内置 sudo 配置模块并支持 file 落盘前校验](https://github.com/xingjianxu/dotm/issues/100) | [#6](https://github.com/xingjianxu/dotm/issues/6)、[#10](https://github.com/xingjianxu/dotm/issues/10)、[#17](https://github.com/xingjianxu/dotm/issues/17)、[#77](https://github.com/xingjianxu/dotm/issues/77)、[#86](https://github.com/xingjianxu/dotm/issues/86) |
| [#102 建立内置配置单元统一设计规范并增强 Core Ruby DSL 共享校验与 JSON 渲染能力](https://github.com/xingjianxu/dotm/issues/102) | [#77](https://github.com/xingjianxu/dotm/issues/77)、[#79](https://github.com/xingjianxu/dotm/issues/79)、[#86](https://github.com/xingjianxu/dotm/issues/86)、[#96](https://github.com/xingjianxu/dotm/issues/96)、[#100](https://github.com/xingjianxu/dotm/issues/100) |
| [#103 按内置配置单元统一规范收口 ssh、sshd、xray 与 sudo 模块](https://github.com/xingjianxu/dotm/issues/103) | [#102](https://github.com/xingjianxu/dotm/issues/102) |
| [#108 内置 smbd 管理 Samba 文件共享与局域网发现](https://github.com/xingjianxu/dotm/issues/108) | [#100](https://github.com/xingjianxu/dotm/issues/100)、[#103](https://github.com/xingjianxu/dotm/issues/103) |
| [#110 内置 system 管理系统主机名、sysctl 与时区](https://github.com/xingjianxu/dotm/issues/110) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#77](https://github.com/xingjianxu/dotm/issues/77)、[#100](https://github.com/xingjianxu/dotm/issues/100)、[#103](https://github.com/xingjianxu/dotm/issues/103) |
| [#112 内置 system 管理 locale、虚拟控制台、hosts 与开机内核模块](https://github.com/xingjianxu/dotm/issues/112) | [#110](https://github.com/xingjianxu/dotm/issues/110) |
| [#113 内置 timesyncd 管理 NTP 来源并保护已有授时服务](https://github.com/xingjianxu/dotm/issues/113) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#69](https://github.com/xingjianxu/dotm/issues/69)、[#102](https://github.com/xingjianxu/dotm/issues/102) |
| [#114 内置 journald 管理日志持久化、空间上限与保留期](https://github.com/xingjianxu/dotm/issues/114) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#102](https://github.com/xingjianxu/dotm/issues/102) |
| [#118 按目录命名内置模块并显式引用工作区模块](https://github.com/xingjianxu/dotm/issues/118) | [#77](https://github.com/xingjianxu/dotm/issues/77) |
| [#122 内置 EasyTier 模块管理 Arch 主机的私有组网](https://github.com/xingjianxu/dotm/issues/122) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#100](https://github.com/xingjianxu/dotm/issues/100)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#123 内置 Git 模块管理用户的全局 Git 配置](https://github.com/xingjianxu/dotm/issues/123) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#100](https://github.com/xingjianxu/dotm/issues/100)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#126 将 Git 模块改名为 dev/git 并支持加密凭据声明](https://github.com/xingjianxu/dotm/issues/126) | [#123](https://github.com/xingjianxu/dotm/issues/123) |
| [#128 内置 nftables 模块管理主机防火墙与 IPv4 NAT](https://github.com/xingjianxu/dotm/issues/128) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#17](https://github.com/xingjianxu/dotm/issues/17)、[#66](https://github.com/xingjianxu/dotm/issues/66)、[#100](https://github.com/xingjianxu/dotm/issues/100)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#110](https://github.com/xingjianxu/dotm/issues/110)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#129 内置 package-manager/arch 统一管理 pacman 与 paru 配置](https://github.com/xingjianxu/dotm/issues/129) | [#14](https://github.com/xingjianxu/dotm/issues/14)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#136 为用户提供 Fish Shell 内置配置模块](https://github.com/xingjianxu/dotm/issues/136) | 无 |
| [#142 提供统一端口表 DSL、跨主机 ports.rb、内置模块默认联动与 dotm ports 命令](https://github.com/xingjianxu/dotm/issues/142) | 无 |
| [#149 新增 dotm ports get 命令供外部读取单端口配置值](https://github.com/xingjianxu/dotm/issues/149) | [#142](https://github.com/xingjianxu/dotm/issues/142) |
| [#153 提供组合 Fish 与现代命令行工具的 shell 内置 feature](https://github.com/xingjianxu/dotm/issues/153) | [#136](https://github.com/xingjianxu/dotm/issues/136)、[#152](https://github.com/xingjianxu/dotm/issues/152) |
| [#156 扩展账号原语并内置 system/users 管理 Linux 用户信息](https://github.com/xingjianxu/dotm/issues/156) | [#15](https://github.com/xingjianxu/dotm/issues/15)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#152](https://github.com/xingjianxu/dotm/issues/152) |
| [#160 新增 GitHub CLI 内置模块并管理用户登录令牌](https://github.com/xingjianxu/dotm/issues/160) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#162 内置 network/ddns-go 模块管理 Cloudflare 动态 DNS](https://github.com/xingjianxu/dotm/issues/162) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#14](https://github.com/xingjianxu/dotm/issues/14)、[#100](https://github.com/xingjianxu/dotm/issues/100)、[#102](https://github.com/xingjianxu/dotm/issues/102)、[#118](https://github.com/xingjianxu/dotm/issues/118) |
| [#178 新增 dev 内置 feature，组合开发工具链并开放 Git 和 GitHub CLI 配置](https://github.com/xingjianxu/dotm/issues/178) | [#126](https://github.com/xingjianxu/dotm/issues/126)、[#160](https://github.com/xingjianxu/dotm/issues/160)、[#170](https://github.com/xingjianxu/dotm/issues/170)、[#176](https://github.com/xingjianxu/dotm/issues/176) |
| [#201 新增 NetworkManager 内置模块管理双栈、有线、Wi-Fi 与虚拟网络](https://github.com/xingjianxu/dotm/issues/201) | 无 |
| [#260 新增 network/pppoe 内置模块管理宽带拨号、PPP 参数与 IPv6 前缀委派](https://github.com/xingjianxu/dotm/issues/260) | 无 |
| [#266 扩展 network/pppoe 的运营商 DNS 处理与 IPv4 转发 MSS 调整](https://github.com/xingjianxu/dotm/issues/266) | [#260](https://github.com/xingjianxu/dotm/issues/260) |

## Arch 系统资源

| 任务卡 | 直接前置 |
| --- | --- |
| [#14 用 pacman 与非 root 的 paru 补装缺失软件包](https://github.com/xingjianxu/dotm/issues/14) | [#7](https://github.com/xingjianxu/dotm/issues/7) |
| [#15 创建显式声明的账号并校正 linger](https://github.com/xingjianxu/dotm/issues/15) | [#7](https://github.com/xingjianxu/dotm/issues/7) |
| [#16 按管理器应用 systemd 服务和定时器并合并重载](https://github.com/xingjianxu/dotm/issues/16) | [#15](https://github.com/xingjianxu/dotm/issues/15)、[#11](https://github.com/xingjianxu/dotm/issues/11) |
| [#66 支持用 Ruby DSL 定义和覆盖 systemd 服务](https://github.com/xingjianxu/dotm/issues/66) | [#16](https://github.com/xingjianxu/dotm/issues/16)、[#22](https://github.com/xingjianxu/dotm/issues/22) |
| [#69 用 systemd_enable/disable/env 替代 systemd_unit，并支持 systemd_timer、通用 drop-in 与 section 逃生舱](https://github.com/xingjianxu/dotm/issues/69) | [#66](https://github.com/xingjianxu/dotm/issues/66) |
| [#70 支持用 Ruby DSL 定义 systemd_mount、systemd_automount 与 systemd_tmpfiles](https://github.com/xingjianxu/dotm/issues/70) | [#69](https://github.com/xingjianxu/dotm/issues/69) |
| [#17 按最终路径执行变更动作并在中断后重试](https://github.com/xingjianxu/dotm/issues/17) | [#11](https://github.com/xingjianxu/dotm/issues/11)、[#15](https://github.com/xingjianxu/dotm/issues/15) |
| [#152 声明并预览本地账户的登录 shell](https://github.com/xingjianxu/dotm/issues/152) | [#1](https://github.com/xingjianxu/dotm/issues/1)、[#15](https://github.com/xingjianxu/dotm/issues/15) |
| [#367 通过 account 统一创建默认账号并配置免密 sudo](https://github.com/xingjianxu/dotm/issues/367) | [#100](https://github.com/xingjianxu/dotm/issues/100)、[#156](https://github.com/xingjianxu/dotm/issues/156) |

## 敏感配置

| 任务卡 | 直接前置 |
| --- | --- |
| [#18 在纯目标机管理 age 密钥并独立解密文件](https://github.com/xingjianxu/dotm/issues/18) | [#7](https://github.com/xingjianxu/dotm/issues/7) |
| [#19 创建、编辑和重新加密敏感项并离线检查授权](https://github.com/xingjianxu/dotm/issues/19) | [#18](https://github.com/xingjianxu/dotm/issues/18)、[#3](https://github.com/xingjianxu/dotm/issues/3) |
| [#20 在目标端应用敏感内容并验证加密备份与导入](https://github.com/xingjianxu/dotm/issues/20) | [#19](https://github.com/xingjianxu/dotm/issues/19)、[#10](https://github.com/xingjianxu/dotm/issues/10)、[#13](https://github.com/xingjianxu/dotm/issues/13) |

## 环境变量与整版验收

| 任务卡 | 直接前置 |
| --- | --- |
| [#21 合并系统与用户环境并通过 env exec 执行程序](https://github.com/xingjianxu/dotm/issues/21) | [#17](https://github.com/xingjianxu/dotm/issues/17)、[#3](https://github.com/xingjianxu/dotm/issues/3) |
| [#22 让系统服务与用户 systemd 服务读取各自的受管环境](https://github.com/xingjianxu/dotm/issues/22) | [#21](https://github.com/xingjianxu/dotm/issues/21)、[#16](https://github.com/xingjianxu/dotm/issues/16) |
| [#23 在 Arch 白名单 PAM 登录入口验证新会话环境](https://github.com/xingjianxu/dotm/issues/23) | [#21](https://github.com/xingjianxu/dotm/issues/21)、[#10](https://github.com/xingjianxu/dotm/issues/10) |
| [#24 撤回环境声明并恢复中断的写入、PAM 接入与重载](https://github.com/xingjianxu/dotm/issues/24) | [#22](https://github.com/xingjianxu/dotm/issues/22)、[#23](https://github.com/xingjianxu/dotm/issues/23)、[#11](https://github.com/xingjianxu/dotm/issues/11) |
| [#25 在同一 Arch 构建上完成 v1 双机集成验收](https://github.com/xingjianxu/dotm/issues/25) | [#9](https://github.com/xingjianxu/dotm/issues/9)、[#12](https://github.com/xingjianxu/dotm/issues/12)、[#14](https://github.com/xingjianxu/dotm/issues/14)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#24](https://github.com/xingjianxu/dotm/issues/24) |

## 跨卡验收

复用[实施顺序与验收](testing/acceptance.md)中的数据、命令和断言，按[KVM 双机验收顺序](testing/kvm.md#two-vms)分配覆盖盘。取得同一构建的实测证据后，在验收卡回写版本、运行记录、结果与完成日期。

| 验收场景 | 关联任务 |
| --- | --- |
| 首个里程碑六步、同一份包在两个真实家目录应用 | [#9](https://github.com/xingjianxu/dotm/issues/9) |
| 两种入口迁移、配置来源、绑定与缓存最新性 | [#2](https://github.com/xingjianxu/dotm/issues/2)、[#3](https://github.com/xingjianxu/dotm/issues/3)、[#4](https://github.com/xingjianxu/dotm/issues/4)、[#9](https://github.com/xingjianxu/dotm/issues/9) |
| 功能组合、属性合并、强制值与列表排序 | [#2](https://github.com/xingjianxu/dotm/issues/2)、[#5](https://github.com/xingjianxu/dotm/issues/5)、[#21](https://github.com/xingjianxu/dotm/issues/21) |
| 组权限与按需提权、安全写入、故障与恢复 | [#6](https://github.com/xingjianxu/dotm/issues/6)、[#7](https://github.com/xingjianxu/dotm/issues/7)、[#10](https://github.com/xingjianxu/dotm/issues/10) |
| 多机绑定、同机锁、两段式传输与交互删除 | [#8](https://github.com/xingjianxu/dotm/issues/8)、[#11](https://github.com/xingjianxu/dotm/issues/11)、[#12](https://github.com/xingjianxu/dotm/issues/12) |
| pacman、paru、账号、linger、系统与用户服务 | [#14](https://github.com/xingjianxu/dotm/issues/14)、[#15](https://github.com/xingjianxu/dotm/issues/15)、[#16](https://github.com/xingjianxu/dotm/issues/16) |
| 导入普通与敏感文件、递归目录、Ruby 声明及源冲突 | [#13](https://github.com/xingjianxu/dotm/issues/13)、[#20](https://github.com/xingjianxu/dotm/issues/20)、[#57](https://github.com/xingjianxu/dotm/issues/57)、[#59](https://github.com/xingjianxu/dotm/issues/59)、[#73](https://github.com/xingjianxu/dotm/issues/73) |
| 密钥与授权、纯目标机解密、首次覆盖及加密备份 | [#10](https://github.com/xingjianxu/dotm/issues/10)、[#18](https://github.com/xingjianxu/dotm/issues/18)、[#19](https://github.com/xingjianxu/dotm/issues/19)、[#20](https://github.com/xingjianxu/dotm/issues/20) |
| 删除决定、确认后变化、动作失败或未知结果的重试 | [#11](https://github.com/xingjianxu/dotm/issues/11)、[#12](https://github.com/xingjianxu/dotm/issues/12)、[#17](https://github.com/xingjianxu/dotm/issues/17) |
| 环境四步：显式执行、systemd、PAM、撤回与恢复 | [#21](https://github.com/xingjianxu/dotm/issues/21)、[#22](https://github.com/xingjianxu/dotm/issues/22)、[#23](https://github.com/xingjianxu/dotm/issues/23)、[#24](https://github.com/xingjianxu/dotm/issues/24) |
| 同一构建的整版回归与结果归档 | [#25](https://github.com/xingjianxu/dotm/issues/25) |

## 受管文件反向同步

[#254 比较并回收本机或 SSH 目标的手工修改](https://github.com/xingjianxu/dotm/issues/254) 依赖 [#5](https://github.com/xingjianxu/dotm/issues/5)、[#59](https://github.com/xingjianxu/dotm/issues/59) 和 [#203](https://github.com/xingjianxu/dotm/issues/203)。

## 离线安装盘

| 任务卡 | 直接前置 |
| --- | --- |
| [#199 按主机声明磁盘布局，生成离线分区、挂载与 Snapper 安装脚本](https://github.com/xingjianxu/dotm/issues/199) | 无 |

## Arch LiveCD 一键安装

[设计与选择](superpowers/specs/2026-12-13-arch-livecd-install-design.md) · [执行计划、13 张 Issue 及直接前置](superpowers/plans/2026-12-13-arch-livecd-install.md)

从同一份主机声明生成联网脚本或配套的离线资源包。每项能力和独立验收分别由计划索引中的 GitHub Issue 跟踪。[#215 联合验收](https://github.com/xingjianxu/dotm/issues/215) 使用同一发行构建复核在线、断网、重装和恢复。[验收命令与矩阵](testing/acceptance.md#livecd-acceptance) · [KVM 环境与输入](testing/kvm.md#livecd-acceptance-environment)

| 任务卡 | 直接前置 |
| --- | --- |
| [#378 安装器默认嵌入配置仓库并在装机后自动发现](https://github.com/xingjianxu/dotm/issues/378) | [#215](https://github.com/xingjianxu/dotm/issues/215)、[#336](https://github.com/xingjianxu/dotm/issues/336)、[#358](https://github.com/xingjianxu/dotm/issues/358)、[#375](https://github.com/xingjianxu/dotm/issues/375) |
