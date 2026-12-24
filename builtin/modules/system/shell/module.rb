scope :system

tools = %w[bind btop inetutils iperf3 nmap usbutils wget]
param :package, default: tools
param :extra_config, default: nil, values: [nil]

unless params[:package].nil?
  selected = validate.list(params[:package], "package", allow_single: true) do |name, label|
    validate.enum(name, tools, label)
  end
  packages selected.sort
end
