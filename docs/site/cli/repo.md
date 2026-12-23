# dotm repo

管理配置仓库自身的 Git 状态查看、上游拉取与安全自动提交推送，沿用 dotm 的工作区查找顺序。

## 用法

```text
dotm repo [status] [--fetch] [--json]
dotm repo pull [--rebase] [--dry-run] [--json]
dotm repo push [-m|--message <MSG>] [--no-push] [--dry-run] [--json]
```

所有 `repo` 子命令均保护保留目录 `.current/`，并对 `/etc/dotm` 系统工作区自动处理 `safe.directory` 与组共享权限。

## 子命令

### `status` {#status}

省略子命令时执行状态查询。显示配置仓库来源、当前分支、上游跟踪分支、领先/落后提交数与本地改动，并提示进行中的 Git 操作、被跟踪的 `.current/` 以及疑似明文私钥路径。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--fetch` | 开关 | 先从当前分支配置的上游获取提交，再报告状态。 |
| `--json` | 开关 | 输出 `schema_version: 1` 的 JSON 报告。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制终端输出颜色。 |

### `pull` {#pull}

从当前分支的 Git 上游更新本地配置仓库。要求工作区干净且已配置上游跟踪分支，默认仅允许快进（fast-forward）。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `--rebase` | 开关 | 本地与上游分叉时使用变基重放本地提交。遇到冲突时按提示解决或运行 `git rebase --abort`。 |
| `--dry-run` | 开关 | 获取上游更新并预览文件差异，保持工作树、索引和 `HEAD` 不变。 |
| `--json` | 开关 | 输出 `schema_version: 1` 的 JSON 报告。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制终端输出颜色。 |

### `push` {#push}

在安全护栏通过后自动暂存、提交本地配置仓库改动，并默认推送到当前分支的上游跟踪分支。

- 始终排除 `.current/`；若 `.current/` 已被 Git 索引跟踪，返回退出码 `4`。
- 提交前扫描非删除的待提交普通文件，拦截疑似明文 age 私钥（`AGE-SECRET-KEY-[PQ-]1...`）并返回退出码 `4`（错误输出不泄露私钥内容）。
- 遇到嵌套父仓库、未完成合并/变基/拣选、合并冲突、游离 HEAD、未配置上游或本地落后上游时返回退出码 `4`，不做隐式 rebase 或 force push。
- 工作区干净但本地领先上游时直接推送；已完全同步时返回 `0`。

#### 选项

| 选项 | 取值与默认 | 说明 |
| --- | --- | --- |
| `-m, --message <MSG>` | 非空字符串 | 自定义提交消息。省略时按待提交文件自动生成摘要；空或纯空白消息返回退出码 `2`。 |
| `--no-push` | 开关 | 仅在本地提交，不推送到远程。 |
| `--dry-run` | 开关 | 仅预览待提交或待推送内容，保留索引、提交及远端。 |
| `--json` | 开关 | 输出 `command: "repo_push"` 的 JSON 报告，包含变更路径、提交摘要、推送结果和退出码。 |
| `--color <MODE>` | `auto`（默认）、`always`、`never` | 控制终端输出颜色。 |

## 使用示例

```bash
# 获取上游并查看仓库状态
dotm repo --fetch

# 预览并拉取上游更新
dotm repo pull --dry-run
dotm repo pull --rebase

# 预览并提交推送本地配置改动
dotm repo push --dry-run --json
dotm repo push -m "更新 lab 防火墙端口"
```

## 相关页面

- [命令行参考](../cli.md)
- [dotm sync pull（实机文件回收）](./sync.md#pull)
- [dotm init](./init.md)
