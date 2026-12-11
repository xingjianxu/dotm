default_user "runner"
use_feature "group"
use_module "fixtures/sample", values: {short: "yes"}
use_module "fixtures/sample", values: {explicit: "yes"}
for_user "other" do
  use_module "fixtures/sample", values: {explicit: "other"}
end
use_module "system/base", locale: {lang: "C.UTF-8"}
use_module "system/sudo", package: nil, dropin: "fixture",
           rules: {fixture: {user: "runner", commands: ["/usr/bin/true"]}}
