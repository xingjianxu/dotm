# dotm installer

根据主机的磁盘与配置声明生成 Arch LiveCD 安装脚本、构建可直接 `dd` 写入新硬盘的 GPT 裸盘镜像，或通过 SSH 将裸盘镜像写入远端救援环境的整盘。

## 用法

```text
dotm installer build --host <NAME> [--output <FILE>] [--offline] [--mirror <URL>]
                     [--identity <PATH> | --no-identities]
dotm installer build-image --host <NAME> [--output <FILE>] [--mirror <URL>]
                           [--identity <PATH> | --no-identities]
dotm installer write-image --image <FILE> --ssh <DEST> --device <PATH>
                           [--compression zstd|openssh|none] [--plan | --yes]
```

## 子命令

### `build` {#build}

在管理机为指定逻辑主机生成 Arch LiveCD 安装脚本（默认 `install-<NAME>.sh`）及可选离线安装资源。

#### 选项

| 选项 | 说明 |
| --- | --- |
| `--host <NAME>` | 必填。选择要构建安装器的逻辑主机名。 |
| `--output <FILE>` | 指定输出脚本路径，默认为当前目录下的 `install-<NAME>.sh`。 |
| `--offline` | 同时打包离线安装资源。需在原生 Arch Linux x86_64 管理机执行。 |
| `--mirror <URL>` | 指定 pacman 官方镜像源地址（默认 TUNA 镜像源）。 |
| `--identity <PATH>` | 指定用于嵌入安装器的 age 私钥文件（默认 `/etc/dotm/.current/age.txt`）。与 `--no-identities` 互斥。 |
| `--no-identities` | 不将工作区私钥嵌入安装器（需在 LiveCD 上手动提供）。 |

### `build-image` {#build-image}

在原生 Arch Linux x86_64 管理机构建可直接 `dd` 写入新硬盘、首次启动由 `systemd-repart` 自动扩容的未压缩 GPT 裸盘镜像（默认 `install-<NAME>.raw`，归调用者所有且权限 `0600`）。本机启用 `dotm.socket` 且当前账号属于 `dotm` 组时免 `sudo` 自动经 `/run/dotm/dotm.sock` 构建，否则需使用 `sudo`。

#### 选项

| 选项 | 说明 |
| --- | --- |
| `--host <NAME>` | 必填。选择要构建裸盘镜像的逻辑主机名。 |
| `--output <FILE>` | 指定输出镜像路径，默认为当前目录下的 `install-<NAME>.raw`。 |
| `--mirror <URL>` | 指定 pacman 官方镜像源地址（默认 TUNA 镜像源）。 |
| `--identity <PATH>` | 指定用于写入镜像的 age 私钥文件（默认 `/etc/dotm/.current/age.txt`）。与 `--no-identities` 互斥。 |
| `--no-identities` | 不将工作区私钥写入镜像。 |

### `write-image` {#write-image}

在任意目录通过 SSH 预检或将本地裸盘镜像写入远端救援环境中的整块磁盘。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--image <FILE>` | 必填 | 本地 512 字节扇区的 GPT 裸盘镜像路径。 |
| `--ssh <DEST>` | 必填 | OpenSSH 别名或 IP 地址，可带 `user@` 前缀。 |
| `--device <PATH>` | 必填 | 目标救援环境中 `/dev` 下的整盘路径。 |
| `--compression <MODE>` | `zstd`（默认）、`openssh`、`none` | 传输压缩模式。 |
| `--plan` | 开关 | 仅检查并展示远端磁盘信息，不执行写入。与 `--yes` 互斥。 |
| `--yes` | 开关 | 跳过交互确认，直接覆盖远端磁盘开头的镜像区域。 |

## 使用示例

```bash
# 生成 LiveCD 安装脚本
dotm installer build --host lab --offline

# 构建裸盘镜像
dotm installer build-image --host lab --output ./install-lab.raw

# 先预检再通过 SSH 写入远端救援盘
dotm installer write-image --image ./install-lab.raw --ssh root@192.0.2.10 --device /dev/nvme0n1 --plan
dotm installer write-image --image ./install-lab.raw --ssh root@192.0.2.10 --device /dev/nvme0n1 --yes
```

## 相关页面

- [命令行参考](../cli.md)
- [从 Arch LiveCD 安装](../install.md)
- [裸盘镜像与 systemd-repart](../install.md#build-image)
- [通过 SSH 写入裸盘镜像](../install.md#write-image)
