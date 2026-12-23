#!/usr/bin/env python3
"""Verify offline workspace key management and target-only backup recovery."""

import hashlib
import importlib.util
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
SHARED = b"dotm-k1-fixture-shared\x00\xff\n"
EDITED = SHARED + b"edited\n"
LARGE = b"dotm-k1-fixture-large\x00\xfd\n" * 4096
ORIGINAL = b"dotm-k1-fixture-original\x00\xfc\n"
MARKER = b"dotm-k1-fixture-"
TARGET_KEY = Path("/etc/dotm/.current/age.txt")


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
    return all(value not in data for value in (MARKER, b"AGE-SECRET-KEY-", b"dotm-lab-passphrase-fixture"))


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


def offline(root, target, outside_net):
    spec = importlib.util.spec_from_file_location("age_pty", Path(__file__).with_name("age-pty.py"))
    driver = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(driver)
    workspace = root / "workspace"
    workspace.mkdir(mode=0o700)
    os.chdir(workspace)
    env = dict(os.environ, HOME=str(root / "home"), XDG_CACHE_HOME=str(root / "cache"),
               XDG_CONFIG_HOME=str(root / "config"), XDG_DATA_HOME=str(root / "data"))
    interfaces = [link["ifname"] for link in json.loads(check("ip", "-j", "link", "show"))]
    network = os.readlink("/proc/self/ns/net")
    require(network != outside_net and interfaces == ["lo"], "expected isolated loopback")
    require(check("ip", "route", "show") == b"", "offline workspace has an IP route")
    trace(network_namespace=network, outside_namespace=outside_net, interfaces=interfaces)

    def cli(*arguments, **options):
        return check(DOTM, *arguments, env=options.pop("env", env), **options)

    def interactive(*command, prompts=1, expected=0, answers=None, environment=env):
        replies = [driver.PASSPHRASE] * prompts if answers is None else answers
        code, transcript = driver.run(list(map(str, command)), replies, env=environment)
        trace(command=[str(arg) for arg in command], expected=expected, actual=code)
        require(output_safe(transcript), "secret in terminal transcript")
        require(code == expected, f"unexpected terminal status: {transcript!r}")
        return transcript

    host = Path("hosts/lab.rb")
    erb = Path("hosts/lab/client.erb")
    put(host, f"""for_user "alice" do
  file {json.dumps(target)}, content: secret("@/secrets/token.age"), mode: 0o600
  file "~/.{root.name}-rendered", content: template("client.erb"), mode: 0o600
end
""".encode())
    put("hosts/desktop.rb", b'file "/var/tmp/dotm-workspace-fixture", content: secret("@/secrets/token.age")\n')
    put(erb, b"user=<%= target_user %>;token=<%= secret('@/secrets/token.age') %>\n")
    identity = root / "active.txt"
    cli("secret", "key", "init", "--identity", identity)
    require(not (root / "data/dotm/identity.age").exists(), "init created the former XDG identity")
    public_path = Path("keys/dotm.pub")
    public = cli("secret", "key", "public")
    require(public_path.read_bytes() == public and mode(identity) == 0o600, "wrong workspace key")
    saved_identity = identity.read_bytes()
    cli("secret", "key", "init", "--identity", identity, expected=1)
    require(identity.read_bytes() == saved_identity, "repeated init changed the identity")

    exported = root / "old.age"
    interactive(DOTM, "secret", "key", "export", exported, "--identity", identity, prompts=2)
    require(mode(exported) == 0o600 and exported.read_bytes() != saved_identity, "wrong encrypted export")
    old_key = root / "old.txt"
    interactive("age", "-d", "-o", old_key, exported)
    old_key.chmod(0o600)
    require(old_key.read_bytes() == saved_identity, "exported identity bytes differ")
    require(check("age-keygen", "-y", old_key) == public, "exported recipient differs")
    wrong = root / "wrong.txt"
    check("age-keygen", "-o", wrong)
    multiple = root / "multiple.txt"
    put(multiple, old_key.read_bytes() + b"\n" + wrong.read_bytes())
    imported = root / "imported.txt"
    cli("secret", "key", "import", wrong, "--identity", imported, expected=1,
        diagnostics=("私钥与 keys/dotm.pub 不匹配".encode(),))
    cli("secret", "key", "import", multiple, "--identity", imported, expected=1,
        diagnostics=(b"exactly one native age private key",))
    require(not imported.exists(), "failed import published an identity")
    interactive(DOTM, "secret", "key", "import", exported, "--identity", imported)
    require(mode(imported) == 0o600 and imported.read_bytes() == saved_identity,
            "imported identity differs or has the wrong mode")

    token = Path("secrets/token.age")
    unused = Path("hosts/lab/unreferenced/unused.age")
    metadata = Path("secrets/metadata.json")
    cli("build", "--host", "lab", expected=4,
        diagnostics=(b"referenced ciphertext is missing", b"secrets/token.age"))
    require(not token.exists(), "failed build created ciphertext")
    put(root / "input", SHARED)
    cli("secret", "encrypt", token, "--from-file", root / "input")
    (root / "input").unlink()
    cli("secret", "encrypt", unused, data=LARGE)
    require(cli("__complete", "secrets").splitlines() == [os.fsencode(unused), os.fsencode(token)], "wrong ciphertext paths")

    def snapshot():
        return [path.read_bytes() for path in (public_path, token, unused, identity)]

    require(not metadata.exists(), "setting ciphertext created a metadata file")
    put(metadata, b"obsolete")
    cli("secret", "decrypt", token, "-i", old_key, plaintext=SHARED)
    cli("secret", "decrypt", token, "-i", wrong, expected=1, plaintext=b"")
    editor = root / "secret editor.py"
    put(editor, f"""import pathlib, stat, sys
path = pathlib.Path(sys.argv[1])
assert stat.S_IMODE(path.stat().st_mode) == 0o600
assert stat.S_IMODE(path.parent.stat().st_mode) == 0o700
assert path.read_bytes() == {SHARED!r}
path.write_bytes({EDITED!r})
""".encode())
    before = token.read_bytes()
    cli("secret", "edit", token, "--identity", identity,
        env=dict(env, EDITOR=shlex.join(["python3", str(editor)]), VISUAL="/missing"))
    require(token.read_bytes() != before, "editing left ciphertext unchanged")
    require(not list(workspace.rglob(".dotm-*")), "editing left a staging file")
    require(metadata.read_bytes() == b"obsolete", "rewrote obsolete metadata")
    cli("secret", "decrypt", token, "-i", old_key, plaintext=EDITED)

    before = snapshot()
    put(token, b"not an age file")
    invalid = snapshot()
    cli("build", "--host", "lab", expected=4, diagnostics=("age 密文无效".encode(),))
    require(snapshot() == invalid, "ciphertext validation altered workspace files")
    put(token, before[1])
    public_path.unlink()
    cli("build", "--host", "lab", expected=4, diagnostics=(b"keys/dotm.pub",))
    require(not public_path.exists(), "missing public key was recreated")
    put(public_path, before[0])

    build = json.loads(cli("build", "--json", "--host", "lab"))["hosts"][0]
    desktop = json.loads(cli("build", "--json", "--host", "desktop"))["hosts"][0]
    for report in (build, desktop):
        contents = check("zstd", "-dc", report["path"])
        require(digest(Path(report["path"]).read_bytes()) == report["sha256"], "bundle hash differs")
        require(token.read_bytes() in contents and unused.read_bytes() not in contents,
                "bundle did not select only referenced ciphertext")

    cli("secret", "key", "rotate", "--identity", wrong, expected=1,
        diagnostics=("私钥与 keys/dotm.pub 不匹配".encode(),))
    require(snapshot() == before, "wrong key changed workspace files")
    put(root / "historical.age", token.read_bytes())
    require(cli("secret", "key", "rotate", "--identity", identity) != before[0],
            "rotation reported the old recipient")
    require(all(left != right for left, right in zip(before, snapshot())),
            "rotation did not update all files")
    require(metadata.read_bytes() == b"obsolete", "rewrote obsolete metadata")
    active_key = identity
    cli("secret", "decrypt", root / "historical.age", "-i", old_key, plaintext=EDITED)
    cli("secret", "decrypt", token, "-i", old_key, expected=1, plaintext=b"")
    cli("secret", "decrypt", token, "-i", active_key, plaintext=EDITED)
    cli("secret", "decrypt", unused, "-i", active_key, plaintext=LARGE)

    original_template = erb.read_bytes()
    put(erb, b"line one\n<%= secret('@/secrets/token.age').strip %>\n")
    cli("build", "--host", "lab", expected=2, diagnostics=(b"hosts/lab/client.erb:2", b"opaque"))
    put(erb, original_template)
    bundle = json.loads(cli("build", "--json", "--host", "lab"))["hosts"][0]
    require(bundle["sha256"] != build["sha256"], "rotation reused the stale cached bundle")
    print(json.dumps({"bundle": bundle, "token": str(token.resolve()), "large": str(unused.resolve()),
                      "active": str(active_key), "wrong": str(wrong)}))


def seed_target(root):
    root.mkdir(mode=0o700)
    os.chdir(root)
    account = pwd.getpwnam("alice")
    home = Path(account.pw_dir)
    require(os.geteuid() == account.pw_uid and home == Path("/srv/home/alice"), "wrong target NSS account")
    trace(uid=account.pw_uid, gid=account.pw_gid, nss_home=str(home),
          xdg_config_home=str(root / "config"), home_override=str(root / "fake-home"))
    target = home / root.name
    put(target, ORIGINAL)
    put(Path(f"{target}.bak"), b"existing backup fixture\n")
    print(str(target))


def decrypt_target(root, target, phase):
    os.chdir(root)
    token = root / "token.age"
    large = root / "large.age"
    output = root / "recovered.bin"
    plain_backup = Path(f"{target}.bak")
    env = dict(os.environ, HOME=str(root / "fake-home"), XDG_DATA_HOME=str(root / "foreign"),
               XDG_CONFIG_HOME=str(root / "foreign"))
    require(mode(TARGET_KEY) == 0o600 and TARGET_KEY.stat().st_uid == TARGET_KEY.stat().st_gid == 0,
            "wrong target key ownership or mode")
    if phase == "backup":
        backup = Path(f"{target}.bak.1")
        check(DOTM, "secret", "decrypt", backup, "-o", output, env=env)
        require(output.read_bytes() == ORIGINAL, "encrypted .bak.1 yielded different bytes")
        require(mode(backup) == 0o600 and mode(output) == 0o600, "backup or output mode is not 0600")
        require(target.read_bytes() == EDITED and mode(target) == 0o600, "materialized bytes differ")
        require(plain_backup.read_bytes() == b"existing backup fixture\n", "preexisting backup changed")
        trace(backup=str(backup), backup_mode=oct(mode(backup)), output_mode=oct(mode(output)))
        output.unlink()
        return

    check(DOTM, "secret", "decrypt", token, env=env, plaintext=EDITED)
    check(DOTM, "secret", "decrypt", large, env=env, plaintext=LARGE)
    check(DOTM, "secret", "decrypt", large, "-i", root / "wrong.txt", "-o", output,
          env=env, expected=1, plaintext=b"")
    require(not output.exists(), "wrong explicit identity published plaintext")
    check(DOTM, "secret", "decrypt", large, "-o", output, env=env)
    require(output.read_bytes() == LARGE and mode(output) == 0o600, "decrypted bytes or mode differ")
    check(DOTM, "secret", "decrypt", large, "-o", output, env=env, expected=1, plaintext=b"")
    require(output.read_bytes() == LARGE, "decrypt overwrote an existing output")
    output.unlink()
    damaged = root / "truncated.age"
    put(damaged, large.read_bytes()[:-1])
    for invalid in (damaged, plain_backup):
        check(DOTM, "secret", "decrypt", invalid, "-o", output, env=env, expected=1, plaintext=b"")
        require(not output.exists(), f"failed decrypt published {output}")
    require(not list(root.rglob(".dotm-*")), "decrypt left staging files")


def lab(run):
    this = Path(__file__)
    source = this.read_bytes()
    checkout = Path(__file__).resolve().parents[2]
    snapshot = json.loads((checkout / "scripts/kvm/image.lock.json").read_bytes())["archive_server"]
    evidence = Path(tempfile.mkdtemp(prefix="v1-keys.", dir=run))
    root = Path("/var/tmp") / evidence.name
    config = run / "current/ssh_config"
    print(f"Evidence directory {evidence}", flush=True)

    def ssh(label, node, command, *, data=None, binary=False):
        arguments = ["ssh", "-T", "-F", str(config), node, command]
        result = subprocess.run(arguments, input=data, capture_output=True, timeout=300)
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
    ruby = ssh("role-a", "a", "ruby --disable-gems -rerb -e 'puts ERB.new(RUBY_VERSION).result'")
    require(ruby.startswith(b"3.4."), "Ruby 3.4 is required")
    ssh("role-b-before", "b", target_role)
    state = "sudo -n sha256sum /var/lib/dotm/state/state.db && sudo -n ls -A /var/lib/dotm"
    state_before = ssh("state-before-keys", "admin-b", state)
    sudo_alice = ["sudo", "-n", "runuser", "-u", "alice", "--"]
    target = ssh("target-fixture", "admin-b", shlex.join([
        *sudo_alice, "python3", "-", "seed", str(root),
    ]), data=source).decode().strip()

    ssh("workspace-dir", "a", f"umask 077; mkdir '{root}'")
    for filename in (this.name, "age-pty.py", "key-job-control.py"):
        ssh("upload-" + filename, "a", f"umask 077; cat > '{root / filename}'",
            data=this.with_name(filename).read_bytes())
    ssh("terminal-job-control", "a", f"cd '{root}'; "
        "if command -v vim >/dev/null; then set -- --vim /usr/bin/vim; else set --; fi; "
        'python3 key-job-control.py /usr/bin/dotm "$@"')
    offline_command = shlex.join([
        "sudo", "-n", "unshare", "--net", "--", "runuser", "-u", "runner", "--",
        "python3", str(root / this.name), "offline", str(root), target,
    ])
    result = json.loads(ssh("key-management-offline", "admin-a",
                            offline_command + ' "$(readlink /proc/self/ns/net)"'))
    require(state_before == ssh("state-after-keys", "admin-b", state),
            "key management altered target state")

    for key, name in (("token", "token.age"), ("large", "large.age"),
                      ("wrong", "wrong.txt"), ("active", str(TARGET_KEY))):
        contents = ssh(f"fetch-{key}", "a", shlex.join(["cat", result[key]]), binary=True)
        destination = root / name
        install = ["sudo", "-n", "install", "-D", "-o", "root", "-g", "root",
                   "-m", "0600", "/dev/stdin", str(destination)]
        ssh(f"transfer-{key}", "admin-b", shlex.join(install), data=contents)
    ssh("private-a-cleanup", "a", shlex.join(["rm", "-f", result["active"], result["wrong"],
                                            str(root / "old.txt"), str(root / "multiple.txt"),
                                            str(root / "imported.txt")]))
    decrypt = shlex.join(["sudo", "-n", "python3", "-", "decrypt", str(root), target])
    ssh("standalone-decrypt", "admin-b", decrypt + " ordinary", data=source)
    require(state_before == ssh("state-after-standalone", "admin-b", state),
            "standalone decryption altered dotm state")

    bundle = result["bundle"]
    payload = ssh("fetch-bundle", "a", shlex.join(["cat", bundle["path"]]), binary=True)
    require(digest(payload) == bundle["sha256"], "transferred bundle SHA-256 differs")
    frame = json.dumps({"frame_version": 1, "expect_sha256": bundle["sha256"],
                        "bundle_size": len(payload), "delete_decisions": []}).encode() + b"\n" + payload
    receive = ["sudo", "-n", "env", f"HOME={root / 'fake-home'}", f"XDG_DATA_HOME={root / 'foreign'}", DOTM]
    plan = json.loads(ssh("target-plan", "admin-b", shlex.join([*receive, "__target", "--mode", "plan", "--json"]), data=frame))
    preview = plan["hosts"][0]
    require(preview["bundle_sha256"] == bundle["sha256"], "target planned a different bundle")
    change = next(item for item in preview["changes"] if item["path"] == target)
    require(change["encrypted_backup"] is True and change["backup_path"] == target + ".bak.1",
            "plan did not reserve an encrypted numbered backup")
    require({"attribute": "content", "before": "redacted", "after": "redacted"} in change["diff"],
            "sensitive plan diff was not redacted")
    apply = json.loads(ssh("target-apply", "admin-b", shlex.join([*receive, "__target", "--mode", "apply", "--json"]), data=frame))
    applied = apply["hosts"][0]
    require(applied["bundle_sha256"] == bundle["sha256"] and applied["status"] == "succeeded",
            "target did not apply the planned bundle")
    after_apply = ssh("state-after-apply", "admin-b", state)
    require(after_apply != state_before, "target apply did not update state")
    ssh("numbered-backup-decrypt", "admin-b", decrypt + " backup", data=source)
    require(after_apply == ssh("state-after-backup-decrypt", "admin-b", state), "backup decryption altered dotm state")
    ssh("role-b-after", "b", target_role)
    print(f"Offline single-key management, target decryption and encrypted backup passed. Bundle {bundle['sha256']}")


if __name__ == "__main__":
    os.umask(0o077)
    stage, directory, *arguments = sys.argv[1:]
    root = Path(directory)
    if stage == "lab":
        lab(root.resolve())
    elif stage == "offline":
        offline(root, *arguments)
    elif stage == "seed":
        seed_target(root)
    elif stage == "decrypt":
        decrypt_target(root, Path(arguments[0]), arguments[1])
