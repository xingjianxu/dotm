# Arch 安装包发布渠道

`scripts/release/channel.sh` 提供 Arch Linux x86_64 发行包的解析与校验入口。联网安装在现场预检时解析一次渠道，离线安装在联网生成配对资源时解析一次渠道。这次解析固定所选包的版本、提交、架构、能力、下载地址和摘要。

## 包内文件

pacman 从同一个 Arch 包安装 `/usr/bin/dotm` 和 `/usr/share/dotm/`。资源根下包含完整的 `builtin/` 树及 [运行时脚本清单](../../packaging/arch/runtime-files)所列的 Ruby、Shell 和 Python 文件，沿用仓库相对路径。目录和文件归 `root:root` 所有。目录为 `0755`，普通文件按源码的属主执行位安装为 `0644` 或 `0755`，符号链接保留链接文本。

Arch 包还在 `/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat/` 放入 [network/dae](network/dae.md) 首次离线部署可用的两份初始数据。[PKGBUILD](../../packaging/arch/PKGBUILD) 固定上游发布版本和 SHA-256，`makepkg` 校验发布文件和许可证。发布冒烟检查再次核对数据摘要、许可文件、权限和软件包归属。

Arch 构建固定使用 `/usr/share/dotm/` 作为资源根。普通 Cargo 开发构建和测试使用编译时的 dotm 源码目录。磁盘和 LiveCD 生成器把运行所需的脚本素材写入产物，供独立安装环境使用。

## 渠道

| 选择 | 版本来源 | 签名约束 |
| --- | --- | --- |
| `latest` | `install-release-index` 分支指向的最新通过测试并发布的 `master` 提交。包位于 `arch-master-<完整 Git SHA>` 预发布。 | 源引用是 `refs/heads/master`，清单提交与证书源提交一致。 |
| `stable` | GitHub 标为最新的正式 Release。发布流水线按 `X.Y.Z` 数值顺序推进该标记。先固定正式标签，再读该标签的索引。 | 源引用是 `refs/tags/<标签>`，清单提交与证书源提交一致。 |
| `vX.Y.Z` | 指定标签的正式 Release。`X`、`Y`、`Z` 是非负整数，采用规范十进制写法。 | 与 `stable` 相同，并要求标签等于指定值。 |

`stable` 和固定标签要求 GitHub Release 存在并已正式发布。缺少正式版、索引、有效认证或所需能力时，解析失败。`latest` 缺失时同样失败。预发布、草稿和源码构建都不参与回退。

## 清单与身份

每条渠道返回 `dotm-install-channel.json`。外层 JSON 有 `manifest` 与 `bundle` 两个字符串，分别保存清单及 GitHub Artifact Attestation 的原始字节。对清单验签时保留原始字节。返回给调用者的 JSON 包含以下字段。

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
| `capabilities` | 二进制宣告的能力集合。`bundle-v1` 与 `bundle-v2` 对应配置包读写能力，`install-apply-v1` 对应 chroot 安装接收入口及动作策略，`installed-workspace` 表示支持 `/etc/dotm` 工作区和 `.current` 本机文件布局。`workspace-age-key` 对应工作区 age 密钥和加密配置包。`secret-paths` 表示可接收使用工作区相对密文路径的配置包。`account_sudoers` 表示可接收并应用账号免密授权。`disks_fstab` 表示可接收主机磁盘布局并管理持久挂载配置。 |

发布签名由 GitHub Actions 短期身份与 Sigstore 生成，独立于工作区的 age 密钥。验证器固定发行仓库 `xingjianxu/dotm`、不可变仓库 ID `1488475180`、GitHub 托管运行器、`refs/heads/master` 上的 `.github/workflows/install-release.yml` 签名身份，以及清单规定的来源引用和提交。包字节由已认证清单中的摘要绑定。

## 手工调用与离线验证

```bash
scripts/release/channel.sh trusted-root > trusted-root.jsonl
scripts/release/channel.sh resolve latest --require bundle-v2 \
  --trusted-root trusted-root.jsonl --index-out dotm-install-channel.json > resolved.json

# 下载 resolved.json 中 URL 指向的包到独立预检目录，再校验该文件。
scripts/release/channel.sh verify latest dotm-install-channel.json \
  --trusted-root trusted-root.jsonl --require bundle-v2 --package "$package_path"
```

`resolve` 输出已认证清单。`--require` 可重复，所有要求都需满足。`--index-out` 保存已验证的原始索引，供包摘要复核或离线携带。联网时省略 `--trusted-root` 会用 GitHub CLI 的 TUF 信任链取得 Sigstore 根材料。`verify` 要求显式提供根材料，全程使用本地文件。断网校验正式版时，传入先前解析得到的具体标签可继续要求标签相符。

手工在断网环境校验单个发行包时，先在联网机器上使用可信的 GitHub CLI 刷新信任根，并通过受保护的清单固定其摘要。将受信验签脚本、根材料、原始索引和选定的 Arch 包一同传输。断网环境使用可信的 `github-cli` 和 `jq` 执行上面的 `verify` 命令。原始索引证明保存时所选的包，获取渠道的新版本需要重新联网解析。

## LiveCD 安装

联网安装时，LiveCD 从本轮选定的 Arch pacman 镜像源取得临时 `github-cli` 及其依赖，在运行前核对官方包签名。发布验证器使用临时工具取得 Sigstore 信任根，核对发行索引的发布者和全部所需能力，再核对下载包的 SHA-256。随后将已验证的包交给本地软件事务准备流程。[联网预取](install-resources.md#联网预取)

生成配对离线资源时，联网发起端完成同样的发布证明、能力和包摘要校验。生成器将通过校验的发行清单和包纳入资源，绑定整个归档和资源清单的 SHA-256 到配对脚本。断网现场凭受信脚本和配对归档校验资源。解包时核对固定摘要、脚本需求和每项文件内容。授权擦除前，使用 LiveCD 的 pacman 和 Arch 信任材料复核官方包签名、清单绑定的 dotm 与 AUR 事务签名、包元数据及空包数据库事务。校验失败即终止安装。[清单、归档与调用](install-resources.md#清单归档与调用)

## 发布与故障恢复

- 公开发行仓库收到 `master` 或正式版标签的 push 时调用 `master` 上的可复用发布工作流。工作流要求来源提交属于 `master` 历史，正式标签须与 Cargo 版本相同。仓库须允许这两个工作流和其中固定版本的操作，并向发布 job 提供可写入 Release 的 `GITHUB_TOKEN`、`attestations: write` 和 OIDC。保留 `master` 作为工作流的唯一同名引用，保护正式标签及 `master`、`install-release-index` 的历史。更新索引分支需要允许工作流创建分支和快进推送。
- 在 Ruby 3.4.x 环境检查 Rust 工程，以 Arch 非 root 账号和现有 PKGBUILD 构建锁定依赖。签名前在全新 Arch 环境用 `pacman -U` 安装产物，核对 pacman 包版本、`dotm --version` 中的 Cargo 版本及待签清单中的完整 `git_sha`。同时检查资源内容与 pacman 归属、系统组、tmpfiles 路径、文件权限和已初始化的空 SQLite 数据库。`build-arch.sh build SOURCE_REF OUTPUT_DIR` 产出包及待签清单。`build-arch.sh smoke PACKAGE MANIFEST` 从对应的源码检出在一次性 Arch 环境内实际安装、检查并打印证据。
- 生成认证后先在草稿中放入包和完整索引，再下载并验签包。发布 job 使用可复用工作流所在提交的发布脚本，构建和认证仍绑定触发事件的源提交。重跑复核已经公开的文件，草稿的文件则可重新准备。工作流无法获得签名或发布权限时会停止。已有公开版本保持原字节。正式标签创建前，仓库可启用 GitHub 的不可变 Release 设置来约束后续更改。
- 所有正式标签共用一个发布队列。GitHub Actions 的 `queue: max` 允许最多 100 个等待任务，超出容量的任务可重新运行。`channel.sh publish-stable TAG` 在队列中的 job 验签草稿资产后执行。它读取 GitHub 的全部公开正式版并逐段比较版本号。首个正式版本或高于所有现有正式版本的草稿公开时设置 GitHub Latest。迟到的较旧标签照常公开，供固定标签下载，现有 Latest 保持原版本。读取失败或正式标签格式不符时，草稿继续保留。正式版发布和 Latest 标记由同一队列控制。
- `channel.sh advance-latest REMOTE INDEX --trusted-root FILE` 在发布预发行资产之后执行。它读取并认证旧索引，比较两份清单所记载的 Git 提交。候选必须位于 `master` 上并是当前已发布提交的后继。同一提交或更旧的祖先保持原索引，分叉停止。通过独立分支的一次 Git 快进提交原子切换完整索引。并发推送冲突时重新读取并验证当前索引后判断。保留已发布的版本资产，供已经固定下载地址的消费者使用。

GitHub 离线认证协议见[离线验证证明](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/verify-attestations-offline)。
