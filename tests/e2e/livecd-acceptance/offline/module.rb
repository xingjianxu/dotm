scope :system
packages 'sudo'
aur_packages 'hello'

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
