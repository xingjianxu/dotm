# 常见场景与示例

本页提供几个贴近真实使用场景的完整配置范例，你可以直接复制并改成自己的主机名、账号和路径。

## 场景 1：用 Feature 和 ERB 模板管理个人配置

最常见的用法是把可复用的配置写成 feature，按主机传入不同参数（例如深浅主题、邮箱地址）。

假设本机系统主机名是 `arch-laptop`，当前用户是 `alice`（操作时请替换成你的实际值）：

```text
dotfiles/
├── hosts/
│   └── arch-laptop.rb
└── features/
    └── editor/
        ├── feature.rb
        └── settings.erb
```

`hosts/arch-laptop.rb`：

```ruby
default_user "alice", nopasswd: false
use_feature "editor", theme: "dark"
```

`features/editor/feature.rb`：

```ruby
param :theme, default: "light"
file "~/dotm-editor.conf", content: template("settings.erb"), mode: 0o600
```

`features/editor/settings.erb`：

```erb
host=<%= host_id %>
user=<%= target_user %>
theme=<%= params[:theme] %>
```

在 `dotfiles/` 目录下预览并应用：

```bash
dotm plan
dotm apply
cat "$HOME/dotm-editor.conf"
```

输出应为：

```ini
host=arch-laptop
user=alice
theme=dark
```

再运行一次 `dotm plan` 会提示无变更；把 `theme: "dark"` 改成 `"light"` 后不提交 Git 直接跑 `dotm plan`，就能立即看到差异。

## 场景 2：整目录部署 Neovim 配置并单独收紧私密文件权限

像 `~/.config/nvim` 这样文件很多的配置目录，不需要逐个写 `file` 声明，直接用带 `source:` 的 `directory` 一次托管整棵树：

```ruby
# features/editor/feature.rb
directory "~/.config/nvim", source: "nvim", mode: 0o700, file_mode: 0o644,
          exclude: [".git", "*.swp"]

# 单独收紧其中一个文件的权限（内容仍然来自 features/editor/nvim/private.conf）
file "~/.config/nvim/private.conf", mode: 0o600
```

把整个目录放进 `features/editor/nvim/`：
- 里面的子目录、普通文件（如 `lua/options.lua`）和符号链接都会原样展开到 `~/.config/nvim/`。
- 所有普通文件默认权限为 `0644`，唯独 `private.conf` 会被设为 `0600`。
- 目标机 `~/.config/nvim/` 中原本存在的其他未受管文件（例如插件缓存）会被保留，不会被清空。

如果你想直接从当前电脑采集现成的 `~/.config/nvim`，一行命令就能自动生成上述目录和声明：

```bash
dotm import '~/.config/nvim' features/editor/feature.rb --user alice --exclude .git --exclude '*.swp'
```

详见 [导入现有配置](./import.md#导入整棵目录)。

## 场景 3：同一套配置通过 SSH 部署到多台 Arch 主机

在场景 1 的仓库里新增一台远程主机 `lab`，复用同一个 `editor` feature，只是把主题换成 `light`。

先确保：
1. 远程机 `lab` 已安装同一版本的 `dotm` Arch 包，并且存在 `alice` 账号。
2. 管理机的 `~/.ssh/config` 已配置好别名 `lab`（用户、端口、密钥等）。

新增 `hosts/lab.rb`：

```ruby
default_user "alice"
use_feature "editor", theme: "light"
```

检查连通性并部署。需要特权时，SSH 登录账号须能访问目标机的 `dotm.socket`。 [远程部署权限](./usage.md#通过-ssh-部署到远程主机)

```bash
ssh -n lab dotm --version
dotm plan --host lab
dotm apply --host lab
```

部署完成后，在 `lab` 上以 `alice` 查看 `~/dotm-editor.conf`，内容会自动渲染成 `host=lab`、`user=alice`、`theme=light`——即使管理机和远程机的家目录路径不同（比如 `/home/alice` 与 `/srv/home/alice`），`~/` 也会按目标机上的真实家目录展开。

可重复指定 `-H`，或在同一个选项中用逗号分隔主机名。

```bash
dotm plan -H lab,workstation
dotm apply -H lab -H workstation
```

## 场景 4：安装软件 + 配置服务 + 改配置后自动重载

这个例子展示如何用 `packages`、`file`、`systemd.enable` 和 `action` 组合管理一个系统服务（以 Nginx 为例）：

```ruby
# features/nginx/feature.rb
scope :system

packages "nginx"

file "/etc/nginx/nginx.conf",
     source: "nginx.conf",
     owner: "root",
     group: "root",
     mode: 0o644

file "/etc/nginx/conf.d/site.conf",
     content: template("site.conf.erb"),
     owner: "root",
     group: "root",
     mode: 0o644

# 在 scope :system 单元内，systemd 与 action 默认均为系统作用域
systemd.enable "nginx.service"

# 当任一配置文件内容变化时，自动重载 nginx
action "reload-nginx",
       watch: ["/etc/nginx/nginx.conf", "/etc/nginx/conf.d/site.conf"],
       command: ["systemctl", "reload", "nginx.service"]
```

因为 `features/nginx/feature.rb` 在顶层声明了 `scope :system`，主机入口在设置了 `default_user` 后可直接启用它，无需外层包裹 `for_system`：

```ruby
# hosts/lab.rb
default_user "alice"
use_feature "editor", theme: "dark"
use_feature "nginx"
```

## 场景 5：管理环境变量、`PATH` 与登录会话

希望系统有一个默认编辑器 `vim`、所有用户共享 `/opt/lab/bin`，同时让 `alice` 自己的编辑器覆盖为 `nvim` 并把 `~/.local/bin` 放到 `PATH` 最前面：

```ruby
# hosts/lab.rb
default_user "alice"

# 声明要接入登录环境的白名单 PAM 服务（主机顶层任意位置均可调用）
login_env "login", "sshd"

env "EDITOR", "vim", scope: :system
env "PATH", prepend: "/opt/lab/bin", scope: :system

env "EDITOR", "nvim"
env "PATH", prepend: [first("~/.local/bin")], append: "/opt/alice/tools"
```

应用后：
- 已接入的 SSH 和 TTY 登录会话会在 PAM 阶段加载变量。登录程序或 shell 启动脚本仍可能改写 `PATH`。用户服务管理器加载新配置后，新启动的服务会继承这些值。
- 在当前已有终端里，可以用 `dotm env` 查看已部署状态，再在该环境下启动程序。

```bash
dotm env
dotm env -- printenv EDITOR PATH
```

## 场景 6：新建专用账号并运行 systemd 定时任务

下面演示一个可以直接在本机试跑的完整例子：安装 `git`、创建一个自定义 systemd 定时器，并检查它是否生效。

新建 `features/systemd-demo.rb`：

```ruby
packages "git"

systemd scope: :system do
  service "dotm-demo.service" do
    description "dotm demo task"
    type "oneshot"
    exec_start ["/usr/bin/true"]
  end

  timer "dotm-demo.timer", enabled: true do
    description "Run the dotm demo task"
    on_calendar "hourly"
    target_unit "dotm-demo.service"
    wanted_by "timers.target"
  end
end
```

在主机入口加入 `use_feature "systemd-demo"` 后执行：

```bash
dotm plan
dotm apply
```

验证结果：

```bash
pacman -Q git
systemctl is-enabled dotm-demo.timer   # 预期输出 enabled
systemctl is-active dotm-demo.timer    # 预期输出 active
```

如果你想为某个专用后台账号创建**用户级**定时任务，只需搭配 `account` 和 `for_user`：

```ruby
account "backup", linger: true

for_user "backup" do
  systemd.service "backup.service" do
    type "oneshot"
    exec_start ["/usr/local/bin/backup"]
  end

  systemd.timer "backup.timer", enabled: true do
    on_calendar "daily"
    persistent true
    wanted_by "timers.target"
  end
end
```

> [!TIP]
> 演示结束后想彻底停掉 `dotm-demo.timer`，记得先改用 `systemd.disable "dotm-demo.timer", scope: :system`（或将 `enabled:` 改为 `false`）运行一次 `dotm apply`，然后再从主机配置中移除 `use_feature "systemd-demo"` 并在下一次 `apply` 时确认删除两个 unit 文件。

### 为系统级服务指定运行账号 {#systemd-service-users}

下面的两个服务使用不同的身份。将程序和参数替换成目标机上的实际入口。

```ruby
systemd.service "cache-worker.service", scope: :system, enabled: true do
  dynamic_user true
  exec_start ["/usr/local/bin/cache-worker"]
  wanted_by "multi-user.target"
end

for_system do
  file "/etc/report-worker.conf", content: "format=json\n", mode: 0o600,
    owner: "report-worker", group: "report-worker"
end

systemd.service "report-worker.service", scope: :system, enabled: true do
  sysuser "report-worker"
  exec_start ["/usr/local/bin/report-worker", "--config", "/etc/report-worker.conf"]
  wanted_by "multi-user.target"
end
```

先运行 `dotm plan` 确认创建计划，再运行 `dotm apply`。systemd 为 `cache-worker.service` 分配临时账号。dotm 为 `report-worker.service` 创建静态账号及同名组，再用该身份设置配置文件的属主与属组。可以用 `systemctl show cache-worker.service -p DynamicUser` 和 `stat -c '%U:%G' /etc/report-worker.conf` 核对。[Ruby DSL 参考](./ruby-api.md#service-users)

## 场景 7：两个 feature 共用 Git module {#shared-git-module}

开发环境与运维环境都需要 Git。把软件包和配置模板放在 module，两个 feature 分别提供参数。

```ruby
# hosts/lab.rb
default_user "alice"
use_feature "development"
use_feature "operations"
use_module "@/git", editor: "hx"

# features/development.rb
use_module "@/git", email: "alice@example.org", editor: "nvim", aliases: { st: "status" }

# features/operations.rb
use_module "@/git", editor: "vim", aliases: { lg: "log --oneline" }

# modules/git.rb
param :email, required: true
param :editor
param :aliases, merge: :by_key, default: {}
packages "git"
file "~/.gitconfig", content: template("gitconfig.erb")
```

在 `modules/git/gitconfig.erb` 中使用合并后的参数。

```erb
[user]
    email = <%= params[:email] %>
[core]
    editor = <%= params[:editor] %>
[alias]
<% params[:aliases].each do |name, command| %>
    <%= name %> = <%= command %>
<% end %>
```

用 `dotm plan --host lab` 预览。Git 得到两个别名、开发 feature 提供的邮箱，以及主机指定的编辑器 `hx`。

## 场景 8：配置 OpenSSH 客户端和服务端 {#openssh-modules}

让工作站通过 `2222` 连接构建机。先把供其他主机查询的端口写在仓库根目录：

```ruby
# ports.rb
for_host "build" do
  port :sshd, 2222
end
```

工作站用构建机的逻辑名称查询端口，生成整机 SSH 别名，并为 Alice 部署客户端私钥。

```ruby
# hosts/workstation.rb
default_user "alice", identity_secret: "@/secrets/alice.age"
use_module "network/ssh",
  hosts: {build: {hostname: "build.example.org", user: "alice", port: port(:sshd, host: "build")}},
  extra_config: ["Host *", "  ServerAliveInterval 60"]
```

应用后用 `ssh build` 连接。私钥默认写入 `~/.ssh/id_rsa`。部署前用 `dotm secret encrypt` 创建 [age 敏感项](./secrets.md)。可在账号声明指定自定义部署路径，并通过别名下的 `identity_file:` 引用该路径。

迁移期间，构建机仍需接受旧端口 `22` 上的连接。在主机入口覆写本机监听集合，让防火墙和 sshd 同时启用新旧端口。把 Alice 的公钥放在工作区根目录下的 `keys/ssh/alice.pub`。

```ruby
# hosts/build.rb
default_user "alice", authorized_keys_files: "keys/ssh/alice.pub"
ports sshd: [22, 2222]
use_module "network/nftables", role: :host,
  allow_input: {ssh: {protocol: :tcp, ports: port(:sshd)}}
use_module "network/sshd", extra_config: "ClientAliveInterval 60"
```

```bash
dotm ports -H build,workstation
dotm ports get sshd --host build
```

`build` 下的 `sshd` 应为 `22,2222`、状态为 `active`。工作站跨主机查询只读 `ports.rb` 中的 `2222`，不会占用工作站的监听端口。验证新连接后，删除 `hosts/build.rb` 中的 `ports sshd: [22, 2222]`，再次查表应只剩 `2222`，防火墙和 sshd 会一同更新。

`ssh` 和 `sshd` 默认声明安装 `openssh`，目标机已提供所需程序时可传 `package: nil`。也可以用 `authorized_keys:` 直接提供公钥字符串，或传 `authorized_keys: []` 接管并清空授权文件。系统级 `sshd` 可直接在 `default_user` 下调用，主配置通过 `sshd -t -f` 校验后才会替换。首次安装且没有默认主机密钥时，校验只使用退出后会清理的临时密钥。

要切换到 CA 签发的用户证书，在 `sshd` 的调用中加 `authentication: :certificate, trusted_user_ca_keys: resource_text("keys/ssh/user-ca.pub").strip`。先准备 principal 为登录账号名的证书，并保留已有会话，用新连接验证后再退出。完整参数与行为见 [`network/ssh`](./builtin/modules/network/ssh.md)、[`network/sshd`](./builtin/modules/network/sshd.md) 与 [内置配置单元总览](./builtin/index.md)。

## 场景 9：部署 Xray 服务端、客户端与网关透明代理 {#xray-module}

将服务端命名为 `edge`，将客户端的连接参数放进共享 feature。示例中的 `example.com` 代指服务端地址，`ops` 代指各目标机上已有的 AUR 构建账号。

```ruby
# hosts/edge.rb
default_user "ops"
use_module "network/xray", role: :server,
  uuid_secret: "@/secrets/xray.uuid.age",
  private_key_secret: "@/secrets/xray.private_key.age",
  flow: :xtls_rprx_vision,
  log_level: :warning,
  extra_config: {stats: {}, log: {dnsLog: false}}
```

```ruby
# features/xray-client.rb
use_module "network/xray", role: :client, server: "example.com",
  uuid_secret: "@/secrets/xray.uuid.age",
  public_key_secret: "@/secrets/xray.public_key.age"
```

桌面主机只启用共享 feature，沿用 `127.0.0.1:6464` 的 SOCKS 和 `127.0.0.1:6465` 的 HTTP 入口。

```ruby
# hosts/desktop.rb
default_user "ops"
use_feature "xray-client"
```

网关使用相同的远端参数，将 SOCKS 和 HTTP 切换到 LAN 地址，并增加 TPROXY 入口。防火墙、流量转发和策略路由由网关的系统配置另行提供。

```ruby
# hosts/ros.rb
default_user "ops"
use_feature "xray-client"
use_module "network/xray", listen: "10.0.0.1", tproxy_port: 5200, tproxy_network: :tcp_udp
```

配置仓库共用一对 age 密钥，三台主机引用同一个 UUID 条目。另录入供服务端使用的 Reality 私钥和供桌面及网关使用的配对公钥。默认服务端端口为 `443`，网关透明代理监听 `0.0.0.0:5200`。从发起端部署时，用 OpenSSH 配置解析远程主机的逻辑名称。[密钥与敏感项录入步骤](./builtin/modules/network/xray.md#xray-age) · [通过 SSH 部署到远程主机](./usage.md#通过-ssh-部署到远程主机)

```bash
dotm plan --host edge --host desktop --host ros
dotm apply --host edge
dotm apply --host desktop --host ros
```

预览显示敏感配置是否变化。服务端的扩展配置新增 `stats` 和 `log.dnsLog`，并保留 `log.loglevel`。扩展配置不能覆盖模块的 `inbounds` 或 `outbounds`，包括其大小写变体。两端默认使用 `flow: :xtls_rprx_vision`，可用 `:none` 省略生成的 `flow` 字段。应用时先校验暂存 JSON，按目标机继承的属性发布到 `/etc/xray/config.json`，由软件包自带的 `xray.service` 直接读取。[参数、受管资源与撤回](./builtin/modules/network/xray.md)

## 场景 10：为运维组声明 sudo 权限 {#sudo-module}

```ruby
use_module "system/sudo",
  defaults: {env_keep: "EDITOR"},
  rules: {
    status: {
      group: "ops", hosts: :all, run_as: "root",
      commands: {path: "/usr/bin/systemctl", args: ["status", "sshd.service"]}
    }
  },
  extra_config: ["Defaults lecture=never"]
```

生成的 `/etc/sudoers.d/50-dotm` 允许 `ops` 组以 root 查看 SSH 服务状态，保留 `EDITOR` 环境变量，并在规则末尾追加 `Defaults lecture=never`。dotm 用目标机的 `visudo -cf` 校验后才替换该文件。[sudo 参数与应用](./builtin/modules/system/sudo.md)

## 场景 11：为 PPPoE 网关配置 DHCP 和 DNS {#gateway-dns}

网关和 DHCP 客户端都查询 `10.0.0.1:53`。dnsmasq 在 LAN 和回环接口上提供本地解析，并将公网域名转发给显式声明的上游 DNS。

各模块使用一致的网关地址和上游策略。

| 内置模块 | 配置 |
| --- | --- |
| [`network/pppoe`](./builtin/modules/network/pppoe.md) | 设置 `use_peer_dns: :file`，将运营商下发的 IPv4 DNS 原子写入 `/run/dotm-<name>-dns.conf`（默认 `/run/dotm-pppoe-dns.conf`），并导出 `:dns_resolv_file`，不改写网关的 `/etc/resolv.conf`；若改用固定上游则保持默认 `:none`。 |
| [`network/dnsmasq`](./builtin/modules/network/dnsmasq.md) | 使用 `role: :router` 在 LAN 池发布网关和 DNS 地址。用 `resolv_file: module_output("network/pppoe", :dns_resolv_file)` 自动跟随 PPPoE 连接（包括自定义 `name:`）的动态上游 DNS。固定上游使用 `upstreams:`。 |
| [`network/networkmanager`](./builtin/modules/network/networkmanager.md) | 用 `static_nameservers: "10.0.0.1"` 让网关本机也使用这条 DNS 路径。 |
| [`network/nftables`](./builtin/modules/network/nftables.md) | 按 PPPoE 的虚拟接口名 `ifname:` 设置 `mss_clamp:`，例如默认接口可用 `mss_clamp: "ppp0"`，按路由 MTU 钳制转发 TCP MSS。启用 `input_policy: :drop` 时，在 LAN 接口放行 TCP 和 UDP 53，以及 DHCPv4 使用的 UDP 67。 |

网关同时使用 [dae](./builtin/modules/network/dae.md) 做透明代理时，在 dae 流量规则中为发往网关 DNS 地址的查询和 dnsmasq 发出的上游查询设置 `must_direct`。这些查询由 dnsmasq 和直连上游 DNS 处理。

首次向已运行的目标机应用时，先应用 LAN 连接及 sysctl，再启用 dae。核对 LAN 地址、`net.ipv4.ip_forward` 及 LAN 接口的 IPv6 转发状态，并关闭全局和 LAN 接口的 IPv4 ICMP 重定向（`send_redirects`）。dae 2.1.3 在绑定 LAN 时检查这些设置。

从 LAN 客户端确认 DHCP 下发了网关和 DNS 地址。分别在客户端和网关本机用 TCP、UDP 查询本地及公网域名，并在 PPPoE 重拨后验证公网查询与出网转发恢复正常。


## 场景 12：通过 PPPoE 向 LAN 委派 IPv6 前缀 {#gateway-ipv6-pd}

这是一份 ros 风格的网关配置。将 `enp1s0` 换成实际 PPPoE 承载口。拨号接口为 `ppp0`，已由现有网络配置拉起的 LAN 接口为 `eno3`。LAN 须保留 IPv6 链路本地地址。若使用 NetworkManager，继续用它管理 LAN 链路和原有 IPv4 配置。将 PPP 虚拟接口交给 pppd，LAN 的现有 NetworkManager 连接可使用 `ipv6.method=ignore` 让 PD 客户端维护委派地址。 [NetworkManager IPv6 配置](https://networkmanager.dev/docs/api/latest/settings-ipv6.html)

```ruby
# hosts/ros.rb
use_module "network/pppoe",
  interface: "enp1s0", ifname: "ppp0",
  username_secret: "@/secrets/pppoe-user.age",
  password_secret: "@/secrets/pppoe-password.age",
  ipv6: true,
  dhcpv6_pd: { downstream: { "eno3" => 0 } }

use_module "network/dnsmasq",
  role: :router,
  pools: {
    lan: { interface: "eno3", ipv6: { prefix: :interface, mode: :ra_only } }
  }

use_module "network/nftables",
  role: :gateway,
  input_policy: :drop,
  allow_input: {
    pd_reply: { interface: "ppp0", source: "::/0", protocol: :udp, ports: 546 },
    lan_dns: { interface: "eno3", protocol: :tcp_udp, ports: 53 }
  },
  ipv6_forward_policy: :drop,
  ipv6_forward: {
    lan_to_wan: { in_interface: "eno3", out_interface: "ppp0" }
  }

use_module "system/base",
  sysctl: { "net.ipv6.conf.all.forwarding" => true },
  extra_config: "-net/ipv6/conf/ppp0/accept_ra = 2"
```

`accept_ra = 2` 使内核在转发开启时仍从 `ppp0` 上的运营商 RA 学习 WAN 地址和默认路由。行首 `-` 允许首次在线应用时接口尚未出现，systemd 会在新接口出现时应用该设置。dhcpcd 向运营商请求前缀，取第 0 个 /64 并把其中的 `::1` 配给 `eno3`。当运营商委派的是单个 /64 时同一声明也有效。dnsmasq 根据 `eno3` 上的地址发送 RA，客户端通过 SLAAC 生成公网地址并学习默认路由。[Linux IPv6 参数](https://www.kernel.org/doc/html/latest/networking/ip-sysctl.html) · [systemd sysctl.d](https://man.archlinux.org/man/sysctl.d.5.en)

接管现有网关时，将已有的 SSH 管理端口、DHCPv4 及其他入站服务规则保留在原 `allow_input:` 中。将本例的 IPv6 池设置并入原 LAN 池的 `ipv6:` 字段，并保留已有的 IPv4 池及 NAT 声明。先确认 IPv6 防火墙生效，再开启 IPv6 转发。若原规则由其他管理器加载，通过该管理器管理链并核对生效顺序。[PPPoE 网关 DHCP 与 DNS](#gateway-dns) · [nftables 迁移与撤回](./builtin/modules/network/nftables.md#安全边界、迁移与撤回)

### 显式放行公网访问 LAN 服务

上例只允许从 LAN 出网，以及已建立和关联的 IPv6 流量。要让公网访问 LAN 主机的 HTTPS，可用第二条模块声明补充规则，dotm 会按规则名合并到同一个 `ipv6_forward:` 映射。将示例地址换成服务器稳定使用的公网 IPv6 地址，并在服务器自己的防火墙允许该服务。前缀变化后按服务器的新地址更新规则。

```ruby
use_module "network/nftables", ipv6_forward: {
  public_https: {
    in_interface: "ppp0", out_interface: "eno3",
    destination: "2001:db8:1234:5670::20", protocol: :tcp, ports: 443
  }
}
```

### 核对地址、路由和过滤

1. 在网关上用 `ip -6 addr show dev eno3` 和 `ip -6 route show dev eno3` 核对 `::1/64` 和直连路由。用 `ip -6 route show default` 检查经 `ppp0` 学到的默认路由。
2. 在 LAN 客户端确认经 SLAAC 获得该 /64 内的地址，并从网关的链路本地地址学习默认路由。从 LAN 发起 IPv6 连接。
3. 从 WAN 发起新的连接，验证显式配置的目标和端口可达，其他目标或端口被拦截。入站到网关自身的 UDP 546 用于接收运营商 DHCPv6 回复。
4. 若 LAN 前缀缺失，检查 PPP IPv6CP、WAN RA 及 PD 服务日志。若拨号后获得另一前缀，在网关上对照新地址和路由，并核对 LAN 客户端已开始使用新前缀。原客户端地址的弃用和移除按收到的 RA 与客户端计时器处理。

[PPPoE 参数与日志](./builtin/modules/network/pppoe.md) · [dnsmasq 通告](./builtin/modules/network/dnsmasq.md) · [IPv6 转发白名单](./builtin/modules/network/nftables.md)
