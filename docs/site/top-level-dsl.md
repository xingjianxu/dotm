# 按主机需求编写 DSL 2

在 `hosts/<主机名>.rb` 或 `hosts/<主机名>/host.rb` 的第一条有效语句写 `dsl 2`。当前后端为 Arch Linux，也可写成 `dsl 2, platform: :arch`。发起端可以运行其他系统。一个仓库可以同时管理有版本标记和无标记的主机。

## 从一个站点开始

下面的主机需要把两个请求入口分别交给反向代理和静态目录。请替换域名、上游和目录，确保目标端能读取文件并访问上游。

```ruby
# hosts/edge.rb
dsl 2

web do
  site "api.example.org" do
    reverse_proxy "127.0.0.1:3000"
  end
  site "docs.example.org" do
    file_server "/srv/docs"
  end
end
```

Arch 后端把两个站点交给同一个 [Caddy 模块](./builtin/modules/network/caddy.md)。防火墙放行与证书签发所需的外部连通性仍需单独确认。若需修改 Caddy 的重载方式，在同一个主机文件追加以下声明。

```ruby
use_module "network/caddy", on_change: :restart
```

也可以把 `web` 块放进 feature。来自不同 feature 的站点按地址合并。两个同址站点的配置不一致时，构建错误会指出来源。要裁决某个地址，用主机直接调用的 `hosts:` 指定该项。其他地址保持原值。

## 选择过程与预览

```bash
dotm check --all --build --json
dotm build -H edge --json
dotm ports -H edge --json
dotm plan -H edge
```

前三条命令离线运行。最后一条使用 SSH 访问 `edge`。要预览本机，运行 `dotm plan`。

在 [build 报告](./cli/build.md) 的 `hosts[].resolution.selections` 查看所选实现、作用域和来源。主机显式指定的已登记实现标记为 `explicit`，平台默认实现标记为 `default`，推导出的依赖标记为 `dependency`。`overrides` 记录主机裁决的参数和位置，参数值不会进入说明。

同一份声明的解析与发起端安装了哪些软件无关。缺少实现或出现歧义时，构建停止并报告来源。预览和应用都会检查目标系统的 Arch 标识。应用时还会在锁内重新检查。发布新配置前请先升级接收端。

## 选择合适的入口

| 希望管理的内容 | 主机或 feature 声明 | 专用配置入口 |
| --- | --- | --- |
| 网卡、DHCP、DNS、路由、防火墙 | [networks](./networks.md) | NetworkManager、dnsmasq、nftables 等 module |
| 组网、代理、动态域名 | `mesh`、`proxy`、`ddns` | 网络名、凭据、节点、订阅交给对应 module |
| 逻辑软件需求 | `packages :http_client, :archive, :json_query` | 指定确切包名或 AUR 来源时用 module |
| 自定义程序和周期任务 | `service`、`schedule` | 发行版自带服务、原生 unit 和动作由 module 管理 |
| 账号与登录 | `default_user`、`account`，主机顶层的 `login_env` | 登录 shell 和专用 sudo 规则交给 module |
| 引导与存储 | 主机的 [boot 与 install](./install.md)、[disks 与 snapshots](./disks.md) | Arch 负责引导程序、内核包、快照工具和安装事务 |

例如在同一台主机上管理系统任务和用户任务。示例使用的程序需由你提供。

```ruby
dsl 2
packages :json_query
service :collector, command: ["/opt/lab/collect"], enabled: true

default_user "alice"
account "alice", keep_user_services: true
schedule :rotate, command: ["/opt/lab/rotate"], every: :daily
```

`collector` 在系统作用域运行。`rotate` 由 alice 的用户管理器每天执行。`keep_user_services: true` 允许用户退出登录后继续运行任务。两个任务都可以用 `enabled: false` 停用。

## 迁移已有主机 {#migration}

1. 保存原来的构建结果、端口和预览。先检查共享的 feature 与 `include_file` 文件，它们沿用调用主机的 DSL 版本。
2. 将软件专属声明移到 module。原有 `caddy.host` 可以改为 `web` 或 `use_module "network/caddy", hosts: ...`。原生 `systemd`、`action`、`login_shell` 和具体包名可在 module 内继续使用。
3. 确认管理权限。新版 `default_user "alice"` 只确保账号存在并改变后续作用域。保留旧版的免密 sudo 需要显式声明 `account "alice", admin: :passwordless`。原来的 `nopasswd: false` 可改为 `admin: :none`。先保留独立的管理通道，再撤回旧授权。
4. 在主机文件开头加入 `dsl 2`。把登录场景换成 `:console`、`:ssh` 或 `:desktop`，磁盘快照改用 `snapshots:`。仅开启路由不会附带安装基础工具。
5. 再次构建并预览，逐项核对包、服务、权限与删除候选。保留原有主机、克隆和导入时，dotm 不会自动改写版本。需要回到旧版时，恢复原声明、重新构建并预览撤回范围。

参见 [Ruby API](./ruby-api.md)、[部署示例](./examples.md)与[完整的适配及合并规则](https://github.com/xingjianxu/dotm/blob/master/docs/spec/top-level-dsl.md)。
