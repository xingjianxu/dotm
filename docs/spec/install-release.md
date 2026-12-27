# Arch 安装包发布渠道

`scripts/release/channel.sh` 提供 Arch Linux x86_64 发行包的解析与校验入口。联网安装在现场预检时解析一次渠道，离线安装在联网生成配对资源时解析一次渠道。这次解析固定所选包的版本、提交、架构、能力、下载地址和 SHA-256 摘要。

## 包内文件

Arch 包将 `jq`、`ruby` 和 `ruby-erb` 声明为必需依赖，由 pacman 在安装时解析。`curl` 是本机更新所用的可选依赖。

pacman 从同一个 Arch 包安装 `/usr/bin/dotm` 和 `/usr/share/dotm/`。资源根下包含完整的 `builtin/` 树及 [运行时脚本清单](../../packaging/arch/runtime-files)所列的 Ruby、Shell 和 Python 文件，沿用仓库相对路径。目录和文件归 `root:root` 所有。目录为 `0755`，普通文件按源码的属主执行位安装为 `0644` 或 `0755`，符号链接保留链接文本。

Arch 包还在 `/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat/` 放入 [network/dae](network/dae.md) 首次离线部署可用的两份初始数据。[PKGBUILD](../../packaging/arch/PKGBUILD) 固定上游发布版本和 SHA-256，`makepkg` 校验发布文件和许可证。发布冒烟检查再次核对数据摘要、许可文件、权限和软件包归属。

Arch 构建固定使用 `/usr/share/dotm/` 作为资源根。普通 Cargo 开发构建和测试使用编译时的 dotm 源码目录。磁盘和 LiveCD 生成器把运行所需的脚本素材写入产物，供独立安装环境使用。

## 渠道

| 选择 | 版本来源 | 校验约束 |
| --- | --- | --- |
| `latest` | 从 [GitHub Pages 发行索引](https://xingjianxu.github.io/dotm/dotm-install-channel.json) 获取最新通过本地检查并发布的 `master` 提交。包位于 `arch-master-<完整 Git SHA>` 预发布。 | `tag` 为 `arch-master-<git_sha>`，`version` 符合 `.r<提交数>.g<前 12 位 SHA>`，`url` 指向对应 Release 资产。 |
| `stable` | GitHub 标为最新的正式 Release。发布脚本按 `X.Y.Z` 数值顺序推进该标记。先固定正式标签，再读该标签的索引。 | `tag` 为 `v<version>`，`url` 指向对应 Release 资产。 |
| `vX.Y.Z` | 指定标签的正式 Release。`X`、`Y`、`Z` 是非负整数，采用规范十进制写法。 | 与 `stable` 相同，并要求标签等于指定值。 |

`stable` 和固定标签要求 GitHub Release 存在并已正式发布。缺少正式版、索引、有效字段或所需能力时，解析失败。`latest` 缺失时同样失败。预发布、草稿和源码构建都不参与回退。

## 清单与校验模型

每条渠道返回 `dotm-install-channel.json`，其内容直接为单个平铺的清单 JSON 对象（不再使用外层 `manifest` / `bundle` 包装）。返回给调用者的 JSON 包含以下字段。

| 字段 | 规则 |
| --- | --- |
| `schema` | 当前为 `1`。 |
| `version` | Arch `pkgver`。正式版为 Cargo 版本 `X.Y.Z`。`master` 包的后缀为 `.r<提交数>.g<Git SHA 前 12 位>`。 |
| `pkgrel` | PKGBUILD 的 Arch 包修订号。 |
| `git_sha` | 完整 Git 提交 SHA，小写十六进制。 |
| `tag` | 托管包的 GitHub Release 标签。 |
| `url` | 指向固定 Release 标签及固定包文件名的 GitHub HTTPS 下载地址。 |
| `sha256` | Arch 包原始字节的 SHA-256，小写十六进制。 |
| `arch` | 当前为 `x86_64`。 |
| `capabilities` | 二进制宣告的能力集合。`bundle-v1` 与 `bundle-v2` 对应配置包读写能力，`install-apply-v1` 对应 chroot 安装接收入口及动作策略，`installed-workspace` 表示支持 `/etc/dotm` 工作区和 `.current` 本机文件布局。`workspace-age-key` 对应工作区 age 密钥和加密配置包。`secret-paths` 表示可接收使用工作区相对密文路径的配置包。`account_sudoers` 表示可接收并应用账号免密授权。`disks_fstab` 表示可接收主机磁盘布局并管理持久挂载配置。`disks_directories` 表示可在确认挂载后管理目录，并在裸盘镜像中记录延迟分区的目录任务。`target_platform` 表示接收端能在写入前按包核对目标根的发行版。`login_scenarios` 表示接收端能按 Arch 登录场景接入 PAM。 |

发布链路不依赖 GitHub Actions OIDC 或 Sigstore attestation。校验基于 GitHub HTTPS 传输、仓库与 Release 的写入权限控制、清单字段约束以及包原始字节的 SHA-256 摘要比对。

## 本机更新

`dotm update` 在已安装 dotm 的 Arch Linux x86_64 主机上调用包内的 `scripts/release/channel.sh install-latest`，无需加载 dotm 工作区或设置。脚本使用 `curl` 和 `jq` 解析并校验 GitHub Pages 上的 `latest` 清单一次，再通过 `pacman -Q dotm` 查询本机包版本。如果本机版本和清单中的 `version-pkgrel` 一致，命令提示已是最新版本并成功退出，只下载发行索引，无需提权。

版本不同时或无法查询本机版本时，脚本通过 HTTPS 下载清单指定的包到私有临时目录，使用同一份清单验证 SHA-256，再执行 `/usr/bin/pacman -U --needed -- <包路径>`。普通用户只在安装阶段通过 `/usr/bin/sudo` 提权。pacman 保留本机配置和确认交互，并可在事务阶段跳过同一版本。索引和包的下载均限定超时和文件大小。下载、校验或安装失败时命令以非零状态退出，临时目录随命令结束清理。

## 手工调用与离线验证

```bash
scripts/release/channel.sh resolve latest --require bundle-v2 \
  --index-out dotm-install-channel.json > resolved.json

# 下载 resolved.json 中 URL 指向的包到独立预检目录，再校验该文件。
scripts/release/channel.sh verify latest dotm-install-channel.json \
  --require bundle-v2 --package "$package_path"
```

`resolve` 输出校验通过的清单。`--require` 可重复，所有要求都需满足。`--index-out` 保存原始索引，供包摘要复核或离线携带。`verify` 全程使用本地文件，不发起任何网络请求，仅需 `jq`（指定 `--package` 时另需 `sha256sum`）。断网校验正式版时，传入先前解析得到的具体标签可继续要求标签相符。

## LiveCD 安装

联网安装时，LiveCD 直接使用系统自带的 `curl`、`jq` 和 `scripts/release/channel.sh` 解析发行索引，核对清单字段与全部所需能力，再核对下载包的 SHA-256，无需临时下载 `github-cli`。随后将校验通过的包交给本地软件事务准备流程。配置包包含 `target_platform` 或 `login_scenarios` 时，联网及离线安装均要求发行清单声明相应能力。[联网预取](install-resources.md#联网预取)

生成配对离线资源时，联网发起端完成同样的清单、能力和包摘要校验。生成器将通过校验的发行清单和包纳入资源，绑定整个归档和资源清单的 SHA-256 到配对脚本。断网现场凭受信脚本和配对归档校验资源。解包时核对固定摘要、脚本需求和每项文件内容。授权擦除前，使用 LiveCD 的 pacman 和 Arch 信任材料复核官方包签名、清单绑定的 dotm 与 AUR 事务签名、包元数据及空包数据库事务。校验失败即终止安装。[清单、归档与调用](install-resources.md#清单归档与调用)

## 本地发布与故障恢复

- 项目不依赖 GitHub Actions。`scripts/release/publish.sh [REF] [--skip-checks] [--dry-run]` 在本地从已推送到 `origin` 的提交执行完整发布流程：默认发布 `refs/heads/master`，正式版传入 `vX.Y.Z`（要求该标签位于 `origin/master` 历史中且与 Cargo 版本一致）。
- 脚本在独立克隆的临时检出目录先运行 `scripts/check.sh --skip-docs`（Ruby 3.4.x 环境），再在固定摘要的 Arch 容器（`podman` 或 `docker`）内以非 root 账号和现有 `PKGBUILD` 调用 `build-arch.sh build SOURCE_REF OUTPUT_DIR` 构建锁定依赖。随后以容器内 root 在全新无 `dotm` 状态环境中调用 `build-arch.sh smoke PACKAGE MANIFEST`，核对 pacman 包版本、`dotm --version` 中的 Cargo 版本、清单完整 `git_sha`、资源内容与 pacman 归属、系统组、tmpfiles 路径、文件权限和已初始化的空 SQLite 数据库。
- 校验通过后，将 `manifest.json` 原样作为 `dotm-install-channel.json`：先创建草稿 Release 并上传包和索引，再从 GitHub 回拉两份资产并重新运行 `channel.sh verify` 核对 `git_sha` 与包 SHA-256。重跑时会复核已经公开的文件，草稿则可覆盖重传。
- 正式版在回拉校验通过后执行 `channel.sh publish-stable TAG`。它读取 GitHub 的全部公开正式版并逐段比较版本号：首个正式版本或高于所有现有正式版本的草稿公开时设置 GitHub Latest；较旧标签照常公开，现有 Latest 保持原版本。
- `master` 包在公开预发行资产后执行 `channel.sh advance-latest origin INDEX`。它读取并校验旧索引（首次从旧版 `{"manifest", "bundle"}` 外壳切换时自动解包前序 `git_sha`），要求候选位于 `master` 上且是当前已发布提交的后继。同一提交或更旧祖先保持原索引，分叉停止。通过 `git push --atomic` 同时快进 `gh-pages` 和供旧客户端使用的 `install-release-index`，两处分发同一份清单。并发推送冲突时重新读取站点和索引，验证后重试。
- 发布索引只替换 `gh-pages` 根目录的 `dotm-install-channel.json`。发布文档时，`scripts/release/deploy-docs.sh` 保留远端的这份文件，拒绝文档构建产物占用同名路径。更新和安装预检都直接请求 Pages 地址，失败时不回退到 GitHub Raw。
