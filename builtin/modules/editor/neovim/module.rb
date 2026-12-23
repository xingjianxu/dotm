scope :system

param :package, default: "neovim", values: ["neovim", nil]
param :vi_alias, default: true, values: [true, false]
param :vim_alias, default: true, values: [true, false]
param :extra_config, default: nil, values: [nil]

packages params[:package] if params[:package]

check_executable = <<~'SH'
  if ! test -f "$1" || ! test -x "$1"; then
    printf '%s\n' '/usr/bin/nvim must be an executable regular file' >&2
    exit 1
  fi
SH

options = {
  to: "/usr/bin/nvim", owner: "root", group: "root",
  validate: ["/usr/bin/sh", "-eu", "-c", check_executable, "dotm-neovim", "%s"]
}
symlink "/usr/local/bin/vi", **options if params[:vi_alias]
symlink "/usr/local/bin/vim", **options if params[:vim_alias]
