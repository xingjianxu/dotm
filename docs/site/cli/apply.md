# dotm apply

在目标机上自动准备配置包、加锁重算计划、执行预检并应用配置变更。这是日常部署的主要入口。

## 用法

```text
dotm apply [-H <NAME> ... | --all] [--confirm | --no-confirm] [--remount always|never] [--json]
           [--color auto|always|never] [--icons auto|unicode|emoji|ascii|never] [--verbose]
           [--bundle <SHA256-OR-PATH> [--strict-bundle]]
```

## 功能说明

- 自动为每台目标主机准备配置包（存在有效缓存时直接复用）。
- 在目标机获取独占锁后重算计划，预检通过后展示本轮变更并执行。新版 DSL 包要求目标根是 Arch Linux，平台不符时在写入资源和建立绑定前返回 `4`。 [新版顶层 DSL](../top-level-dsl.md)
- 默认自动应用常规变更。在交互终端中逐项询问撤回决定，可选择保留、删除、稍后决定或恢复有效原件。非交互模式默认稍后决定。
- 省略主机选择时操作本机，特权操作经由本机 `dotm.socket` 执行。显式指定主机或使用 `--all` 时通过 SSH 连接，即使选中的名称与本机相同。

## 参数与选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-H, --host <NAME>` | 可重复或逗号分隔 | 指定要部署的主机。并发上限由用户级 `jobs` 控制，默认 `4`。 |
| `--all` | 与主机选项互斥 | 通过 SSH 部署到工作区中的全部主机。 |
| `--json` | 开关 | 将无色机器可读 JSON 报告写入标准输出，诊断仍写入标准错误。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制文本报告颜色。也可通过非空 `NO_COLOR` 环境变量关闭自动着色。 |
| `--icons <MODE>` | `auto`（默认）、`unicode`、`emoji`、`ascii`、`never` | 控制文本报告的标题图标。 |
| `--confirm` | 开关 | 先预览本轮目标，等待一次确认后应用。与 `--no-confirm` 和 `--json` 互斥。 |
| `--no-confirm` | 开关 | 本次覆盖用户级 `confirm = true`，可与 `--json` 同用。 |
| `--remount <MODE>` | `always`、`never`（可选） | 已挂载受管文件系统的挂载选项变更时预先指定是否执行 remount。省略时在交互终端询问；无交互终端或 `--json` 默认跳过。 |
| `--verbose` | 开关 | 在文本报告中展开未变更资源、差异详情和声明来源。 |
| `--bundle <SHA256-OR-PATH>` | 摘要或路径 | 发起端按当前工作区校验指定包。指定包缺失或过期时，新版 DSL 主机返回 `4`。无版本标记的主机默认提示并选用当前工作区的包。 |
| `--strict-bundle` | 开关 | 必须与 `--bundle <SHA256-OR-PATH>` 同用。指定包缺失或不再匹配时返回 `4` 并停止该主机部署。 |

## 应用前确认 {#confirm}

传入 `--confirm`，或使用 `dotm config set confirm true`，可在应用前查看完整预览。多主机只请求一次确认。任一主机预检失败时整批停止，全部主机无待处理项时直接返回 `0`。拒绝或取消也返回 `0`。确认后使用已预览的包，目标在锁内重新检查状态。撤回候选继续单独询问。新版 DSL 主机在交互结束后还会按当前工作区复核摘要。摘要变化的主机须重新预览与确认。

确认模式缺少可交互终端时返回 `3`。默认开启确认的机器上，自动化调用须显式使用 `dotm apply --no-confirm --json`，否则返回 `2`。

## 重新挂载选项变更 {#remount}

当 `disks` 声明仅修改了已挂载受管文件系统的挂载选项时，dotm 会列出受影响的挂载点和选项差异：

- 省略 `--remount` 且处于交互终端时，逐主机询问是否在新配置写入并重载完成后执行 remount。选择跳过时仍会保存 `/etc/fstab`，并报告待重新挂载的挂载点。
- 无交互终端（含 `--json`）且省略 `--remount` 时跳过 remount 并报告待生效挂载点。
- `--remount=always` 跳过询问直接执行 remount 并核对实际挂载状态；失败时在结果中报告具体挂载点与错误并返回 `1`。
- `--remount=never` 跳过询问与 remount，仅保存持久配置并报告待生效挂载点。
- 首次挂载继续走原有激活流程；设备来源、文件系统类型或 Btrfs 子卷发生变化时不自动 remount，仅提示单独处理。

## 输出与退出码

- 文本报告在终端自动启用彩色中文输出。详见[颜色、图标与输出模式](../cli.md#report-output)。
- `--json` 输出包含 `schema_version`、`command`（`"apply"`）和 `hosts` 数组；若发生撤回处置，对应主机条目还包含 `withdrawal_results`。
- 批量执行部分失败时，返回最严重的非零退出码，同时输出每台主机的结果。详见[退出码与 `--json` 输出](../cli.md#退出码与-json-输出)。

## 使用示例

```bash
# 部署当前本机
dotm apply

# 通过 SSH 部署单台主机并展开详情
dotm apply --host lab --verbose

# 先预览两台主机，确认后使用预览过的包应用
dotm apply -H lab,workstation --confirm

# 批量部署多台主机并输出 JSON
dotm apply -H lab,workstation --no-confirm --json

# 自动重新挂载选项发生变更的已挂载文件系统
dotm apply --remount=always

# 仅更新 /etc/fstab，跳过重新挂载询问
dotm apply --remount=never --json

# 严格使用预先构建的配置包
sha=$(dotm build -H lab --json | jq -er ".hosts[0].sha256")
dotm apply --host lab --bundle "$sha" --strict-bundle
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm plan](./plan.md)
- [dotm build](./build.md)
- [安装与部署](../usage.md)
