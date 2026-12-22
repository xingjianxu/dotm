install do
  dotm_channel :latest
end
boot bootloader: :systemd_boot, kernel_params: %w[console=ttyS0,115200n8]

disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true,
       esp: { size: '1GiB', mountpoint: '/boot' },
       snapper: { root: { timeline: false }, home: { timeline: false } }
end

default_user 't2rust'
account 'root', password_hash: secret('@/secrets/t2-root-password.age')
account 't2rust', uid: 12345, primary_group: 982, create_home: true
packages 'jq', 'sudo'
aur_packages 'hello'
use_module 'dev/rust', mirror: :official, base_devel: false,
  default_toolchain: '1.100.1', profile: :minimal, components: 'rustfmt',
  targets: 'wasm32-unknown-unknown'
use_module 'network/nftables', role: :host

for_system do
  file '/etc/hostname', content: "t2offline\n"
  file '/etc/dotm-t2-offline', content: "offline acceptance\n", mode: 0o644
  systemd.enable 'serial-getty@ttyS0.service'
  systemd.service 'dotm-t2-offline.service', enabled: true do
    type 'oneshot'
    exec_start ['/usr/bin/touch', '/run/dotm-t2-offline-active']
    service 'RemainAfterExit' => true
    wanted_by 'multi-user.target'
  end

  action 'a-t2-initialize', watch: '/etc/dotm-t2-offline', on_install: :run,
    command: ['/usr/bin/bash', '-ec', 'test "$DOTM_INSTALL_MODE" = 1; test ! -S /run/systemd/private; printf "initialize\n" >> /var/tmp/dotm-t2-initialize']
  action 'z-t2-retry', watch: '/etc/dotm-t2-offline', on_install: :run,
    command: ['/usr/bin/bash', '-ec', 'if ! test -f /home/dotm-t2-retry; then printf "first attempt\n" > /home/dotm-t2-retry; exit 43; fi; printf "retry\n" >> /var/tmp/dotm-t2-retry']
  action 't2-skip', watch: '/etc/dotm-t2-offline', on_install: :skip,
    command: ['/usr/bin/touch', '/var/tmp/dotm-t2-skipped']
end
