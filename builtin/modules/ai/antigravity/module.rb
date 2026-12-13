scope :system

param :package, default: "antigravity-cli", values: ["antigravity-cli", nil]

aur_packages params[:package] unless params[:package].nil?
