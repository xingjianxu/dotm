default_user "runner"
feature "group"
use_module "sample", values: {short: "yes"}
use_module "builtin/sample", values: {explicit: "yes"}
for_user "other" do
  use_module "builtin/sample", values: {explicit: "other"}
end
