# 从 Arch LiveCD 安装

在工作区的主机入口声明磁盘和可选的安装选项。

```ruby
install do
  bootloader :auto
  kernel :linux
  dotm_channel :latest
end

disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true
end
```

省略安装选项时使用上例设置。多个内核按声明顺序保存，例如 `kernel :linux, :linux_lts`，第一个作为默认启动项。磁盘配置见[离线分区与 Snapper](./disks.md)。

## 在管理机上生成

生成需要普通构建使用的 Ruby，以及 Bash 和 Python 3。需要下载 age 组件或安装资源时使用 curl。

```bash
dotm install generate --host lab
dotm install generate --host lab --output /media/usb/node.sh --no-identities
```

默认文件 `install-lab.sh` 输出到当前目录。已有输出会使生成失败。如果工作区已初始化密钥，默认在控制终端解锁管理身份，再为脚本内的私钥单独设置安装口令。选择 `--no-identities` 时，在 LiveCD 上通过 `--identity` 提供工作区私钥。完全未初始化密钥的工作区可以直接生成无敏感项的脚本。

在原生 Arch Linux x86_64 管理机上可准备离线材料。选一个尚无同名产物的输出目录。

```bash
dotm install generate --host lab --offline
```

生成后，将脚本和 `install-lab.tar.zst` 一起复制到 LiveCD 能访问的介质。生成器输出两个文件的 SHA-256，可经可信渠道复核。配套文件包含软件和安装材料，密钥保存在脚本的口令加密载荷里，或由操作者单独带到现场。

## 在 LiveCD 上预览

```bash
bash install-lab.sh plan
bash install-lab.sh plan --offline --resources /usb/install-lab.tar.zst
bash install-lab.sh plan --identity /usb/identity.txt --device system=/dev/vda
```

有同名归档时先检查配对，否则预览联网方案。可以用 `--online` 忽略同目录归档，或用 `--offline` 要求资源在现场可读。配对错误会终止预览。预览展示选盘、启动模式、软件来源和待确认项，不联网或修改目标盘。加 `--unlock` 可以提前验证脚本内置密钥及该主机的全部引用密文。

本阶段提供生成和预检。完整安装写入入口待安装流程接通后开放。
