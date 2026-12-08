#!/usr/bin/env python3
"""Run offline authorization checks on Arch A and standalone key checks on Arch B."""

import hashlib
import json
import os
from pathlib import Path
import pwd
import shlex
import stat
import subprocess
import sys
import tempfile


DOTM = "/usr/bin/dotm"
HOST_VALUE = b"dotm-v1-fixture-host\x00\xff\n"
USER_VALUE = b"dotm-v1-fixture-user\x00\xfe\n"
EDITED = USER_VALUE + b"edited\n"
XDG_VALUE = b"dotm-v1-fixture-xdg\x00\xfd\n" * 4096
ORIGINAL = b"dotm-v1-fixture-original\x00\xfc\n"
MARKER = b"dotm-v1-fixture-"
IDENTITY = Path("dotm/age/keys.txt")
HOST_ITEM = ("--host", "lab", "--system", "token")
USER_ITEM = ("--host", "lab", "--user", "alice", "token")


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def digest(content):
    return hashlib.sha256(content).hexdigest()


def mode(path):
    return stat.S_IMODE(path.stat().st_mode)


def trace(**fields):
    print(json.dumps(fields, ensure_ascii=False), file=sys.stderr, flush=True)


def output_safe(data):
    return MARKER not in data and b"AGE-SECRET-KEY-" not in data


def check(*command, expected=0, data=None, env=None, diagnostics=(), plaintext=None):
    result = subprocess.run(command, input=data, env=env, capture_output=True, timeout=90)
    trace(command=[str(arg) for arg in command], cwd=os.getcwd(), expected=expected,
          actual=result.returncode)
    require(output_safe(result.stderr), "secret in diagnostics")
    if result.stderr:
        trace(stderr=result.stderr.decode(errors="replace"))
    if plaintext is None:
        require(output_safe(result.stdout), "secret in ordinary output")
    else:
        require(result.stdout == plaintext, "decrypted fixture bytes differ")
    require(result.returncode == expected, f"unexpected status for {command}")
    for diagnostic in diagnostics:
        require(diagnostic in result.stdout + result.stderr, f"missing diagnostic {diagnostic!r}")
    return result.stdout


def put(path, content):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)


def user_env(root, *, xdg=True, **extra):
    env = dict(os.environ, HOME=str(root / "fake-home"), XDG_CACHE_HOME=str(root / "cache"))
    env.pop("XDG_CONFIG_HOME", None)
    if xdg:
        env["XDG_CONFIG_HOME"] = str(root / "config")
    return dict(env, **extra)


def authorizations(root, target, nss_public, xdg_public, outside_net):
    root.mkdir(mode=0o700)
    workspace = root / "workspace"
    workspace.mkdir()
    os.chdir(workspace)
    env = user_env(root)
    interfaces = [link["ifname"] for link in json.loads(check("ip", "-j", "link", "show"))]
    inside_net = os.readlink("/proc/self/ns/net")
    require(inside_net != outside_net, "network namespace did not change")
    require(interfaces == ["lo"], "offline build has a network interface other than lo")
    require(check("ip", "route", "show") == b"", "offline build has a network route")
    trace(network_namespace=inside_net, outside_namespace=outside_net, interfaces=interfaces)

    def cli(*arguments, **options):
        return check(DOTM, *arguments, env=options.pop("env", env), **options)

    def identity(filename, public_path):
        public = cli("key", "init", "-i", root / filename)
        put(public_path, public)
        return public.decode().strip()

    entry = Path("hosts/lab.rb")
    erb = Path("hosts/lab/client.erb")
    host_public = Path("hosts/lab/keys/host.pub")
    user_public = Path("hosts/lab/keys/users/alice.pub")
    base = Path("hosts/lab/secrets")
    host_ciphertext = base / "host/token.age"
    user_ciphertext = base / "users/alice/token.age"
    metadata = base / "metadata.json"
    old = identity("old.key", host_public)
    ops = identity("ops.key", "keys/admins/ops.pub")
    audit = identity("audit.key", "keys/admins/audit.pub")
    identity("spare.key", "keys/admins/spare.pub")
    put(user_public, (nss_public + "\n").encode())
    put("keys/admins/alternate.pub", (ops + "\n").encode())
    grants = sorted(((ops, "ops"), (audit, "audit")), reverse=True)
    auth = b'host_age_key\nuser_age_key "alice"\n' + b"".join(
        f'grant_age_recipient "token", user: "alice", admin: "{name}"\n'.encode()
        for name in (grants[0][1], grants[1][1], "alternate")
    )
    declarations = b'''file "/var/tmp/dotm-v1-offline", content: secret("token")
for_user "alice" do
  file "~/.dotm-v1-offline", content: template("client.erb")
  file "~/.dotm-v1-shared", content: secret("token", scope: :host)
end
'''
    put(entry, auth + declarations)
    put(erb, b"user=<%= target_user %>;token=<%= secret('token') %>\n")

    def pair(ciphertext):
        return ciphertext.read_bytes(), metadata.read_bytes()

    def verify_record(ciphertext, recipients):
        record = json.loads(metadata.read_bytes())[str(ciphertext.relative_to(base))]
        expected = {"recipients": sorted(set(recipients)),
                    "ciphertext_sha256": digest(ciphertext.read_bytes())}
        require(record == expected, f"wrong recipient metadata for {ciphertext}")
        trace(ciphertext=str(ciphertext), **record)

    cli("secret", "set", *HOST_ITEM, data=HOST_VALUE)
    cli("build", "--host", "lab", expected=2,
        diagnostics=(b"referenced ciphertext is missing", b"hosts/lab/secrets/users/alice/token.age",
                     b"hosts/lab/client.erb:1"))
    require(not user_ciphertext.exists(), "user ciphertext appeared after failed build")
    put(root / "input", USER_VALUE)
    cli("secret", "set", *USER_ITEM, "--from-file", root / "input")
    (root / "input").unlink()
    verify_record(host_ciphertext, [old])
    verify_record(user_ciphertext, [nss_public, ops, audit])
    cli("decrypt", user_ciphertext, "-i", root / "ops.key", plaintext=USER_VALUE)
    cli("decrypt", user_ciphertext, "-i", root / "spare.key", expected=1, plaintext=b"")

    editor = root / "secret editor.py"
    put(editor, f"""import pathlib, stat, sys
path = pathlib.Path(sys.argv[1])
assert stat.S_IMODE(path.stat().st_mode) == 0o600
assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
assert path.read_bytes() == {USER_VALUE!r}
path.write_bytes({EDITED!r})
""".encode())
    before = user_ciphertext.read_bytes()
    cli("secret", "edit", *USER_ITEM, "-i", root / "ops.key",
        env=dict(env, VISUAL=shlex.join(["python3", str(editor)]), EDITOR="/missing-editor"))
    require(user_ciphertext.read_bytes() != before, "secret edit left ciphertext unchanged")
    require(not list(base.rglob(".dotm-*")), "secret edit left a temporary file")
    verify_record(user_ciphertext, [nss_public, ops, audit])
    cli("decrypt", user_ciphertext, "-i", root / "ops.key", plaintext=EDITED)
    cli("build", "--host", "lab")

    classic = pair(host_ciphertext)
    pq = root / "post-quantum.key"
    check("age-keygen", "-pq", "-o", pq)
    put("keys/admins/pq.pub", check("age-keygen", "-y", pq))
    put(entry, auth + b'grant_age_recipient "token", admin: "pq"\n' + declarations)
    cli("secret", "set", *HOST_ITEM, data=HOST_VALUE, expected=1,
        diagnostics=(b"classic X25519 and native post-quantum keys",))
    require(pair(host_ciphertext) == classic, "mixed recipients changed ciphertext or metadata")
    put(entry, auth + declarations)
    pq.unlink()

    saved_public = user_public.read_bytes()
    saved_pair = pair(user_ciphertext)
    user_public.unlink()
    cli("build", "--host", "lab", expected=4,
        diagnostics=(b"missing public key file", b"hosts/lab/keys/users/alice.pub"))
    cli("secret", "set", *USER_ITEM, data=USER_VALUE, expected=1,
        diagnostics=(b"missing public key file", b"hosts/lab/keys/users/alice.pub"))
    require(pair(user_ciphertext) == saved_pair, "missing explicit key changed ciphertext or metadata")
    put(user_public, saved_public)

    records = json.loads(metadata.read_bytes())
    records["host/token.age"]["ciphertext_sha256"] = "0" * 64
    put(metadata, json.dumps(records).encode())
    stale = pair(host_ciphertext)
    rekey = b"dotm secret rekey --host lab --system token"
    cli("build", "--host", "lab", expected=4,
        diagnostics=(b"ciphertext does not match secrets/metadata.json", rekey))
    require(pair(host_ciphertext) == stale, "build rewrote the mismatched ciphertext or metadata")
    cli("secret", "rekey", *HOST_ITEM, "-i", root / "old.key")
    verify_record(host_ciphertext, [old])
    cli("build", "--host", "lab")

    new = identity("new.key", host_public)
    old_pair = pair(host_ciphertext)
    for command in ("build", "plan", "apply"):
        cli(command, "--host", "lab", expected=4,
            diagnostics=(b"current recipients differ from secrets/metadata.json", rekey))
        require(pair(host_ciphertext) == old_pair, f"{command} rewrote obsolete authorization")
    cli("secret", "rekey", *HOST_ITEM, "-i", root / "new.key", expected=1)
    require(pair(host_ciphertext) == old_pair, "wrong rekey identity changed the encrypted pair")
    cli("secret", "rekey", *HOST_ITEM, "-i", root / "old.key")
    verify_record(host_ciphertext, [new])
    cli("decrypt", host_ciphertext, "-i", root / "new.key", plaintext=HOST_VALUE)
    cli("decrypt", host_ciphertext, "-i", root / "old.key", expected=1, plaintext=b"")
    cli("build", "--host", "lab")

    put(erb, b"line one\n<%= secret('token').strip %>\n")
    cli("build", "--host", "lab", expected=2, diagnostics=(b"hosts/lab/client.erb:2", b"opaque"))

    put(entry, auth + f"for_user 'alice' do\n  file {json.dumps(target)}, content: secret('token'), mode: 0o600\nend\n".encode())
    package = json.loads(cli("build", "--host", "lab"))
    require(digest(Path(package["path"]).read_bytes()) == package["sha256"], "bundle SHA-256 differs")
    check("age", "-r", xdg_public, "-o", root / "xdg.age", data=XDG_VALUE)
    print(json.dumps({"bundle": package, "user": str(user_ciphertext.resolve()),
                      "xdg": str(root / "xdg.age")}))


def seed_target(root):
    root.mkdir(mode=0o700)
    os.chdir(root)
    account = pwd.getpwnam("alice")
    home = Path(account.pw_dir)
    require(os.geteuid() == account.pw_uid and home == Path("/srv/home/alice"), "wrong target NSS account")
    trace(uid=account.pw_uid, gid=account.pw_gid, nss_home=str(home),
          xdg_config_home=str(root / "config"), home_override=str(root / "fake-home"))
    nss = home / ".config" / IDENTITY
    xdg = root / "config" / IDENTITY
    env = user_env(root)
    nss_env = user_env(root, xdg=False)
    nss_public = check(DOTM, "key", "public" if nss.exists() else "init", env=nss_env)
    require(check(DOTM, "key", "public", env=dict(nss_env, XDG_CONFIG_HOME="")) == nss_public,
            "empty XDG_CONFIG_HOME did not use NSS home")
    public = check(DOTM, "key", "init", env=env)
    require(check(DOTM, "key", "public", env=env) == public, "XDG public key differs")
    before = xdg.read_bytes()
    check(DOTM, "key", "init", env=env, expected=1)
    require(xdg.read_bytes() == before, "repeated key init changed an existing key")

    extra = root / "explicit.key"
    extra_public = check(DOTM, "key", "init", "--identity", extra)
    require(check(DOTM, "key", "public", "-i", extra) == extra_public, "explicit public key differs")
    editor = root / "key editor.py"
    put(editor, b"""import pathlib, stat, sys
path = pathlib.Path(sys.argv[2])
assert stat.S_IMODE(path.stat().st_mode) == 0o600
assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
with path.open('ab') as file:
    file.write(pathlib.Path(sys.argv[1]).read_bytes())
""")
    check(DOTM, "key", "edit", env=dict(env, VISUAL=shlex.join(["python3", str(editor), str(extra)])))
    require(check(DOTM, "key", "public", env=env) == public + extra_public, "edited identity lost a public key")
    saved = xdg.read_bytes()
    put(root / "malformed", b"invalid key fixture\n")
    check(DOTM, "key", "edit", expected=1,
          env=dict(env, VISUAL=shlex.join(["python3", str(editor), str(root / "malformed")])))
    require(xdg.read_bytes() == saved, "rejected edit changed the key")
    for key in (nss, xdg, extra):
        require(mode(key) == 0o600 and key.stat().st_uid == account.pw_uid, f"wrong mode or owner for {key}")
        trace(identity=str(key), mode=oct(mode(key)), uid=key.stat().st_uid)
    require(not (root / "fake-home").exists(), "HOME overrode NSS or XDG")
    require(not list(root.rglob(".dotm-*")), "key edit left a temporary file")

    target = home / root.name
    put(target, ORIGINAL)
    put(Path(str(target) + ".bak"), b"existing backup fixture\n")
    print(json.dumps({"nss_public": nss_public.decode().strip(),
                      "xdg_public": public.decode().strip(), "target": str(target)}))


def decrypt_target(root, target, phase):
    os.chdir(root)
    ordinary = root / "token.age"
    xdg = root / "xdg.age"
    output = root / "recovered.bin"
    plain_backup = Path(str(target) + ".bak")
    env = user_env(root)
    nss_env = user_env(root, xdg=False)
    if phase == "backup":
        backup = Path(str(target) + ".bak.1")
        check(DOTM, "decrypt", backup, "-i", Path(pwd.getpwuid(os.geteuid()).pw_dir) / ".config" / IDENTITY,
              "-o", output, env=env)
        require(output.read_bytes() == ORIGINAL, "encrypted .bak.1 yielded different bytes")
        require(mode(backup) == 0o600 and mode(output) == 0o600, "encrypted backup or output mode is not 0600")
        require(target.read_bytes() == EDITED and mode(target) == 0o600, "target materialization differs")
        require(plain_backup.read_bytes() == b"existing backup fixture\n", "preexisting backup changed")
        trace(backup=str(backup), backup_mode=oct(mode(backup)), output_mode=oct(mode(output)))
        output.unlink()
        return

    check(DOTM, "decrypt", ordinary, env=nss_env, plaintext=EDITED)
    check(DOTM, "decrypt", xdg, env=env, plaintext=XDG_VALUE)
    check(DOTM, "decrypt", ordinary, "-o", output, env=env, expected=1, plaintext=b"")
    require(not output.exists(), "wrong default identity published plaintext")
    check(DOTM, "decrypt", xdg, "-o", output, env=env)
    require(output.read_bytes() == XDG_VALUE and mode(output) == 0o600, "decryption output bytes or mode differ")
    check(DOTM, "decrypt", xdg, "-o", output, env=env, expected=1, plaintext=b"")
    require(output.read_bytes() == XDG_VALUE, "decrypt overwrote an existing output")
    output.unlink()
    damaged = root / "truncated.age"
    put(damaged, xdg.read_bytes()[:-1])
    for invalid, environment in ((damaged, env), (plain_backup, nss_env)):
        check(DOTM, "decrypt", invalid, "-o", output, env=environment, expected=1, plaintext=b"")
        require(not output.exists(), f"failed decrypt published {output}")
        trace(invalid=str(invalid), output_exists=output.exists())
    require(not list(root.rglob(".dotm-*")), "decrypt left staging files")


def lab(run):
    source = Path(__file__).read_bytes()
    checkout = Path(__file__).resolve().parents[2]
    snapshot = json.loads((checkout / "scripts/kvm/image.lock.json").read_bytes())["archive_server"]
    evidence = Path(tempfile.mkdtemp(prefix="v1-keys.", dir=run))
    root = Path("/var/tmp") / evidence.name
    config = run / "current/ssh_config"
    print(f"Evidence directory {evidence}", flush=True)

    def ssh(label, node, command, *, data=None, binary=False):
        arguments = ["ssh", "-T", "-F", str(config), node, command]
        result = subprocess.run(arguments, input=data, capture_output=True, timeout=180)
        with (evidence / "commands.jsonl").open("a") as log:
            print(json.dumps({"label": label, "command": arguments,
                              "expected": 0, "actual": result.returncode}), file=log)
        require(output_safe(result.stderr), f"{label} exposed secret bytes on stderr")
        (evidence / f"{label}.stderr").write_bytes(result.stderr)
        if not binary:
            require(output_safe(result.stdout), f"{label} exposed secret bytes on stdout")
            (evidence / f"{label}.stdout").write_bytes(result.stdout)
        if result.returncode != 0:
            sys.stderr.buffer.write(result.stderr)
        require(result.returncode == 0, f"{label} failed, see {evidence}")
        return result.stdout

    build_identity = "set -eu; sha256sum /usr/bin/dotm; pacman -Q dotm; dotm --version"
    target_role = """set -eu
for program in ruby git age age-keygen; do
    if command -v "$program"; then exit 1; fi
done
if findmnt -rn -t 9p,virtiofs; then exit 1; fi
[[ ! -e .git && ! -e hosts && ! -e hosts.rb ]]
printf 'ruby, git, age, config repository and host filesystem mounts absent\n'
"""
    require(ssh("build-a", "a", build_identity) == ssh("build-b", "b", build_identity), "A/B builds differ")
    mirror = shlex.join(["grep", "-Fx", f"Server = {snapshot}", "/etc/pacman.d/mirrorlist"])
    ssh("tools-a", "admin-a", f"set -eu; {mirror}; "
        "pacman -Q age || sudo -n pacman -Sy --needed --noconfirm age; python3 --version; pacman -Q age")
    ssh("role-a", "a", "ruby --disable-gems -rerb -e 'puts ERB.new(RUBY_VERSION).result' && age --version")
    ssh("role-b-before", "b", target_role)
    state = "sudo -n sha256sum /var/lib/dotm/state.db && sudo -n ls -A /var/lib/dotm"
    state_before = ssh("state-before-keys", "admin-b", state)
    sudo_alice = ["sudo", "-n", "runuser", "-u", "alice", "--"]
    seed = json.loads(ssh("key-management", "admin-b", shlex.join([
        *sudo_alice, "python3", "-", "seed", str(root),
    ]), data=source))
    target = seed["target"]
    vim = 'if command -v vim >/dev/null; then set -- --vim /usr/bin/vim; else set --; fi; '
    ssh("job-control", "admin-b", vim + shlex.join([*sudo_alice, "python3", "-", DOTM]) + ' "$@"',
        data=Path(__file__).with_name("key-job-control.py").read_bytes())
    require(state_before == ssh("state-after-keys", "admin-b", state), "standalone key management altered dotm state")

    offline = shlex.join(["sudo", "-n", "unshare", "--net", "--", "runuser", "-u", "runner", "--",
                          "python3", "-", "authorize", str(root), target,
                          seed["nss_public"], seed["xdg_public"]])
    result = json.loads(ssh("authorization-offline", "admin-a", offline + ' "$(readlink /proc/self/ns/net)"', data=source))
    for key, name in (("user", "token.age"), ("xdg", "xdg.age")):
        ciphertext = ssh(f"fetch-{name}", "a", shlex.join(["cat", result[key]]), binary=True)
        write = shlex.join([*sudo_alice, "sh", "-c", 'umask 077; cat > "$1"', "sh", str(root / name)])
        ssh(f"transfer-{name}", "admin-b", write, data=ciphertext)

    decrypt = shlex.join([*sudo_alice, "python3", "-", "decrypt", str(root), target])
    ssh("standalone-decrypt", "admin-b", decrypt + " ordinary", data=source)
    require(state_before == ssh("state-after-standalone", "admin-b", state), "standalone decryption altered dotm state")

    bundle = result["bundle"]
    payload = ssh("fetch-bundle", "a", shlex.join(["cat", bundle["path"]]), binary=True)
    require(digest(payload) == bundle["sha256"], "transferred bundle SHA-256 differs")
    frame = json.dumps({"frame_version": 1, "expect_sha256": bundle["sha256"],
                        "bundle_size": len(payload), "delete_decisions": []}).encode() + b"\n" + payload
    receive = ["sudo", "-n", "env", f"HOME={root / 'fake-home'}", f"XDG_CONFIG_HOME={root / 'config'}", DOTM]
    plan = json.loads(ssh("target-plan", "admin-b", shlex.join([*receive, "plan", "--bundle", "-", "--json"]), data=frame))
    preview = plan["hosts"][0]
    require(preview["bundle_sha256"] == bundle["sha256"], "target planned a different bundle")
    change = next(item for item in preview["changes"] if item["path"] == target)
    require(change["encrypted_backup"] is True and change["backup_path"] == target + ".bak.1",
            "plan did not reserve an encrypted numbered backup")
    require({"attribute": "content", "before": "redacted", "after": "redacted"} in change["diff"],
            "sensitive plan diff was not redacted")
    apply = json.loads(ssh("target-apply", "admin-b", shlex.join([*receive, "apply", "--bundle", "-", "--json"]), data=frame))
    applied = apply["hosts"][0]
    require(applied["bundle_sha256"] == bundle["sha256"] and applied["status"] == "succeeded",
            "target did not apply the planned bundle")
    after_apply = ssh("state-after-apply", "admin-b", state)
    require(after_apply != state_before, "target apply did not update state")
    ssh("numbered-backup-decrypt", "admin-b", decrypt + " backup", data=source)
    require(after_apply == ssh("state-after-backup-decrypt", "admin-b", state), "backup decryption altered dotm state")
    ssh("role-b-after", "b", target_role)
    print(f"Offline authorization, standalone keys and encrypted backup passed. Bundle {bundle['sha256']}")


if __name__ == "__main__":
    os.umask(0o077)
    stage, directory, *arguments = sys.argv[1:]
    root = Path(directory)
    if stage == "lab":
        lab(root.resolve())
    elif stage == "authorize":
        authorizations(root, *arguments)
    elif stage == "seed":
        seed_target(root)
    elif stage == "decrypt":
        decrypt_target(root, Path(arguments[0]), arguments[1])
