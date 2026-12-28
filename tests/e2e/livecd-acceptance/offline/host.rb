dsl 2
install do
  dotm_channel :latest
end
boot do
  params 'console=ttyS0,115200n8'
end

disks do
  disk :system, device: :runtime, preset: :gpt_btrfs, home: true,
       esp: { size: '1GiB', mountpoint: '/boot' },
       snapshots: { root: { timeline: false }, home: { timeline: false } }
end

default_user 't2rust'
account 'root', password_hash: '__T2_ROOT_PASSWORD_HASH__'
account 't2rust', admin: :passwordless, uid: 12345, primary_group: 982, create_home: true
packages :json_query
use_module '@/offline'
use_module 'dev/rust', mirror: :official, base_devel: false,
  default_toolchain: '1.100.1', profile: :minimal, components: 'rustfmt',
  targets: 'wasm32-unknown-unknown'
use_module 'network/nftables', role: :host
