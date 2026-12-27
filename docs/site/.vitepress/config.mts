import { defineConfig } from 'vitepress'

export default defineConfig({
  lang: 'zh-CN',
  title: 'dotm',
  description: 'dotm 的 Arch Linux 配置管理文档',
  base: '/dotm/',
  themeConfig: {
    nav: [
      { text: '快速上手', link: '/quickstart' },
      { text: '内置配置单元', link: '/builtin/', activeMatch: '/builtin/' },
      { text: '命令行参考', link: '/cli', activeMatch: '/cli' },
    ],
    sidebar: [
      {
        text: '入门与概念',
        items: [
          { text: '文档首页', link: '/' },
          { text: '快速上手', link: '/quickstart' },
          { text: '安装与部署', link: '/usage' },
          { text: '核心机制与安全保护', link: '/how-it-works' },
        ],
      },
      {
        text: '编写与管理配置',
        items: [
          { text: '顶层 DSL 与迁移', link: '/top-level-dsl' },
          { text: 'Ruby DSL 编写指南', link: '/ruby-api' },
          { text: '常见场景与示例', link: '/examples' },
          { text: '从 Arch LiveCD 安装', link: '/install' },
          { text: '离线分区与 Snapper', link: '/disks' },
          { text: '网络声明 DSL', link: '/networks' },
          { text: '导入现有配置', link: '/import' },
          { text: '敏感配置与密钥管理', link: '/secrets' },
        ],
      },
      {
        text: '内置配置单元',
        items: [
          { text: '总览与调用规则', link: '/builtin/' },
          {
            text: '内置 Feature',
            collapsed: false,
            items: [
              { text: 'base', link: '/builtin/features/base' },
              { text: 'dev', link: '/builtin/features/dev' },
              { text: 'shell', link: '/builtin/features/shell' },
            ],
          },
          {
            text: '内置 Module',
            collapsed: false,
            items: [
              { text: 'ai/antigravity', link: '/builtin/modules/ai/antigravity' },
              { text: 'ai/codex', link: '/builtin/modules/ai/codex' },
              { text: 'ai/pi', link: '/builtin/modules/ai/pi' },
              { text: 'dev/gh', link: '/builtin/modules/dev/gh' },
              { text: 'dev/git', link: '/builtin/modules/dev/git' },
              { text: 'dev/js', link: '/builtin/modules/dev/js' },
              { text: 'dev/rust', link: '/builtin/modules/dev/rust' },
              { text: 'dev/tools', link: '/builtin/modules/dev/tools' },
              { text: 'editor/neovim', link: '/builtin/modules/editor/neovim' },
              { text: 'network/caddy', link: '/builtin/modules/network/caddy' },
              { text: 'network/dae', link: '/builtin/modules/network/dae' },
              { text: 'network/ddns-go', link: '/builtin/modules/network/ddns-go' },
              { text: 'network/dnsmasq', link: '/builtin/modules/network/dnsmasq' },
              { text: 'network/easytier', link: '/builtin/modules/network/easytier' },
              { text: 'network/fail2ban', link: '/builtin/modules/network/fail2ban' },
              { text: 'network/imnulogin', link: '/builtin/modules/network/imnulogin' },
              { text: 'network/networkmanager', link: '/builtin/modules/network/networkmanager' },
              { text: 'network/nftables', link: '/builtin/modules/network/nftables' },
              { text: 'network/pppoe', link: '/builtin/modules/network/pppoe' },
              { text: 'network/smbd', link: '/builtin/modules/network/smbd' },
              { text: 'network/ssh', link: '/builtin/modules/network/ssh' },
              { text: 'network/sshd', link: '/builtin/modules/network/sshd' },
              { text: 'network/xray', link: '/builtin/modules/network/xray' },
              { text: 'package-manager/arch', link: '/builtin/modules/package-manager/arch' },
              { text: 'shell/fish', link: '/builtin/modules/shell/fish' },
              { text: 'shell/tools', link: '/builtin/modules/shell/tools' },
              { text: 'system/base', link: '/builtin/modules/system/base' },
              { text: 'system/sudo', link: '/builtin/modules/system/sudo' },
              { text: 'system/sysctl', link: '/builtin/modules/system/sysctl' },
              { text: 'system/users', link: '/builtin/modules/system/users' },
              { text: 'systemd/journald', link: '/builtin/modules/systemd/journald' },
              { text: 'systemd/timesyncd', link: '/builtin/modules/systemd/timesyncd' },
            ],
          },
        ],
      },
      {
        text: '查询与排错',
        items: [
          {
            text: '命令行参考',
            link: '/cli',
            collapsed: false,
            items: [
              { text: 'apply', link: '/cli/apply' },
              { text: 'build', link: '/cli/build' },
              { text: 'builtin', link: '/cli/builtin' },
              { text: 'check', link: '/cli/check' },
              { text: 'config', link: '/cli/config' },
              { text: 'disk', link: '/cli/disk' },
              { text: 'doctor', link: '/cli/doctor' },
              { text: 'env', link: '/cli/env' },
              { text: 'import', link: '/cli/import' },
              { text: 'init', link: '/cli/init' },
              { text: 'installer', link: '/cli/installer' },
              { text: 'plan', link: '/cli/plan' },
              { text: 'ports', link: '/cli/ports' },
              { text: 'repo', link: '/cli/repo' },
              { text: 'secret', link: '/cli/secret' },
              { text: 'status', link: '/cli/status' },
              { text: 'sync', link: '/cli/sync' },
            ],
          },
          { text: '常见问题与故障排查', link: '/troubleshooting' },
        ],
      },
    ],
    outline: { level: [2, 3], label: '本页目录' },
    docFooter: { prev: '上一页', next: '下一页' },
    returnToTopLabel: '回到顶部',
    sidebarMenuLabel: '文档导航',
    darkModeSwitchLabel: '外观',
    editLink: {
      pattern: 'https://github.com/xingjianxu/dotm/edit/master/docs/site/:path',
      text: '在 GitHub 上编辑此页',
    },
    socialLinks: [{ icon: 'github', link: 'https://github.com/xingjianxu/dotm' }],
    search: {
      provider: 'local',
      options: {
        miniSearch: {
          options: {
            // VitePress serializes this function for the browser as well.
            tokenize: (text) => {
              const segmenter = new Intl.Segmenter('zh-CN', { granularity: 'word' })
              return Array.from(segmenter.segment(text))
                .filter((part) => part.isWordLike)
                .map((part) => part.segment)
            },
          },
          searchOptions: { combineWith: 'AND' },
        },
        translations: {
          button: { buttonText: '搜索文档', buttonAriaLabel: '搜索文档' },
          modal: {
            displayDetails: '显示详细结果',
            resetButtonTitle: '清空搜索',
            backButtonTitle: '关闭搜索',
            noResultsText: '找不到结果',
            footer: {
              selectText: '选择',
              navigateText: '切换',
              closeText: '关闭',
            },
          },
        },
      },
    },
  },
})
