boot bootloader: :systemd_boot,
     kernel_params: %w[console=ttyS0,115200n8 loglevel=4]
account "dotm511owner", uid: 29151, primary_group: "users", create_home: false
file "/etc/hostname", content: "dotm511install\n"
systemd.enable "serial-getty@ttyS0.service"
