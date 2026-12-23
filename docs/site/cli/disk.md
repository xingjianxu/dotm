# dotm disk

按主机磁盘声明在本机预览或重建整盘、生成独立的离线磁盘配置脚本，或为离线安装准备签名的 Snapper 软件包集合。

## 用法

```text
dotm disk provision <DISK> --host <HOST> [--device <DISK=PATH>] [--plan]
dotm disk generate --host <NAME> [--output <FILE>] [--arch-packages <DIR>]
dotm disk prepare-packages --arch-root <DIR> --output <DIR>
```

## 子命令

### `provision` {#provision}

按工作区中指定主机的磁盘声明，在本机预览或经控制终端确认后重建一块整盘。成功后会更新已有安装器绑定。

#### 参数与选项

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `<DISK>` | 必填参数 | 要初始化的逻辑盘名。 |
| `--host <HOST>` | 必填选项 | 选择本机工作区中的逻辑主机声明（设备路径始终在本机解析）。 |
| `--device <DISK=PATH>` | 选项 | 将选中的动态盘绑定到本机整盘设备路径。 |
| `--plan` | 开关 | 只读预览所选设备、分区和格式化布局，不执行写入。 |

### `generate` {#generate}

从主机磁盘声明生成可带到离线安装环境运行的独立 Bash 脚本，默认输出为当前目录的 `disk-<NAME>.sh`。

#### 选项

| 选项 | 说明 |
| --- | --- |
| `--host <NAME>` | 必填。选择逻辑主机名。 |
| `--output <FILE>` | 指定输出脚本路径，默认为 `disk-<NAME>.sh`。 |
| `--arch-packages <DIR>` | 指定离线软件包目录。 |

### `prepare-packages` {#prepare-packages}

从匹配的 Arch 根目录读取并准备签名的 Snapper 离线软件包集合。

#### 选项

| 选项 | 说明 |
| --- | --- |
| `--arch-root <DIR>` | 必填。从此 Arch 根目录读取软件包。 |
| `--output <DIR>` | 必填。指定离线软件包集合输出目录。 |

## 使用示例

```bash
# 只读预览本机磁盘重建计划
dotm disk provision data --host lab --device data=/dev/sdb --plan

# 生成离线磁盘配置脚本
dotm disk generate --host lab --output ./disk-lab.sh

# 准备离线 Snapper 软件包集合
dotm disk prepare-packages --arch-root /mnt/arch --output ./arch-packages
```

## 相关页面

- [命令行参考](../cli.md)
- [离线分区与 Snapper](../disks.md)
- [dotm installer](./installer.md)
