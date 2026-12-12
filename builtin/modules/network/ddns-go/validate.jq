def allowed($keys): type == "object" and (keys - $keys | length == 0);
def nonempty: type == "string" and length > 0;
def source:
  allowed(["enable", "domains", "gettype", "netinterface", "url"]) and .enable == true
  and (.domains | type == "array" and length > 0 and all(.[]; nonempty))
  and (if .gettype == "url" then
    (has("netinterface") | not) and (.url | nonempty and startswith("https://"))
  elif .gettype == "netInterface" then
    (has("url") | not) and (.netinterface | nonempty)
  else false end);
def update:
  allowed(["name", "dns", "ttl", "ipv4", "ipv6"]) and (.name | nonempty)
  and (.dns | allowed(["name", "secret"]) and .name == "cloudflare"
    and (.secret | type == "string" and test("\\A[A-Za-z0-9._~+/-]+=*\\z")))
  and (.ttl | type == "string" and (. == "1" or (test("\\A[0-9]{2,5}\\z") and (tonumber | . >= 60 and . <= 86400))))
  and (has("ipv4") or has("ipv6"))
  and (if has("ipv4") then .ipv4 | source else true end)
  and (if has("ipv6") then .ipv6 | source else true end);
utf8bytelength <= 1048576 and (fromjson |
  allowed(["dnsconf", "notallowwanaccess", "lang"]) and .notallowwanaccess == true
  and (if has("lang") then .lang | nonempty else true end)
  and (.dnsconf | type == "array" and length > 0 and all(.[]; update)))
