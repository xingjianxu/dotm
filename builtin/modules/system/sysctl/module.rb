scope :system

param :sysctl, merge: :by_key, default: {}
param :extra_config

if (rendered = Dotm::Sysctl.render(validate, params[:sysctl], params[:extra_config]))
  content, command = rendered
  file Dotm::Sysctl::PATH, content: content, owner: "root", group: "root", mode: 0o644
  action "apply-system-sysctl", watch: Dotm::Sysctl::PATH, on_install: :skip, command: command
end
