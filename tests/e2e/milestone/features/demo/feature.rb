param :greeting, required: true
directory "~/.config/dotm-demo", mode: 0o700
file "~/.config/dotm-demo/config", content: template("config.erb"), mode: 0o600
