param :values, merge: :by_key
use_module "fixtures/leaf"
file "~/dotm-builtin/rendered", content: template("values.erb")
file "~/dotm-builtin/static", source: "plain.txt"
directory "~/dotm-builtin/tree", source: "tree", mode: 0o750, exclude: "excluded"
