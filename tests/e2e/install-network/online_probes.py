"""Generated installer source selection with isolated curl and pacman responses."""

import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest

from pty_run import run as run_pty


DOTM = Path(sys.argv[1]).resolve(strict=True)
REPOSITORY = "https://github.com/xingjianxu/dotm"
RELEASE_API = "https://api.github.com/repos/xingjianxu/dotm"
LATEST_INDEX = (
    "https://raw.githubusercontent.com/xingjianxu/dotm/"
    "install-release-index/dotm-install-channel.json"
)
TUNA_MIRROR = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch"
TUNA_CORE_DB = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db"
CORE_DB = "/core/os/x86_64/core.db"
RUST_OFFICIAL = "https://static.rust-lang.org"
RUST_TUNA = "https://mirrors.tuna.tsinghua.edu.cn/rustup"

RUST_FIXED = """
default_user "alice"
use_module "dev/rust", mirror: :official, default_toolchain: "1.100.1",
  base_devel: false, profile: :minimal, components: nil
"""

RUST_MULTI = RUST_FIXED + """
use_module "dev/rust", toolchains: {"nightly-2026-11-29" => {}, "beta" => {}}
for_user "bob" do
  use_module "dev/rust", mirror: :official, default_toolchain: "1.100.1",
    toolchains: {"nightly-2026-11-29" => {}},
    base_devel: false, profile: :minimal, components: nil
end
for_user "carol" do
  use_module "dev/rust", mirror: :tuna, default_toolchain: "1.100",
    toolchains: {"1.100.1" => {}, "stable-2026-12-01" => {}, "beta-2026-11-25" => {}},
    base_devel: false, profile: :minimal, components: nil
end
"""

TOOL = """
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["DOTM_TEST_PROBES"])
tool = Path(sys.argv[0]).name
args = sys.argv[1:]
with (root / "events.jsonl").open("a") as log:
    print(json.dumps([tool, args]), file=log)

if tool == "curl":
    url = args[-1]
    responses = json.loads((root / "responses.json").read_text())
    method = "HEAD" if "--head" in args else "GET"
    response = responses.get(url, {}).get(method, 503)
    if not response:
        if "--show-error" in args:
            print("curl: (7) Failed to connect", file=sys.stderr)
        sys.exit(7)
    if response >= 400 and "--fail" in args:
        if "--write-out" in args:
            print(response, end="")
        if "--show-error" in args:
            print(f"curl: (22) The requested URL returned error: {response}", file=sys.stderr)
        sys.exit(22)
    output = args[args.index("--output") + 1]
    if output != "/dev/null":
        Path(output).write_text("{}")
    if "--write-out" in args:
        print(response, end="")
    sys.exit(0)
if tool == "pacman":
    assert args[-1] == "-Sy", args
    config = Path(args[args.index("--config") + 1])
    assert config.is_relative_to(root), config
    (root / "mirror.conf").write_bytes(config.read_bytes())
    sys.exit(0)
if tool == "ip" and args == ["-json", "-details", "link", "show"]:
    print("[]")
    sys.exit(0)
sys.exit(98)
"""


def payload(script, name):
    match = re.search(
        rf"^\s*install_payload_file '{re.escape(name)}' '([a-f0-9]{{64}})' [^\n]+\n"
        r"([A-Za-z0-9+/=\n]+)^DOTM_INSTALL_FILE$",
        script, re.MULTILINE,
    )
    assert match, f"missing generated {name}"
    digest, encoded = match.groups()
    content = base64.b64decode(encoded.replace("\n", ""), validate=True)
    assert hashlib.sha256(content).hexdigest() == digest, name
    return content


def rust_distribution():
    host = "x86_64-unknown-linux-gnu"
    packages = ("cargo", "rust-std", "rustc")
    components = ", ".join(
        f'{{pkg = "{name}", target = "{host}"}}' for name in packages
    )
    archive = b"isolated Rust distribution archive"
    digest = hashlib.sha256(archive).hexdigest()
    manifest = [
        'manifest-version = "2"',
        'date = "2026-11-25"',
        '[pkg.rust]',
        'version = "fixture"',
        f'[pkg.rust.target."{host}"]',
        'available = true',
        f'components = [{components}]',
    ]
    for name in packages:
        manifest.extend((
            f'[pkg.{name}]',
            'version = "fixture"',
            f'[pkg.{name}.target."{host}"]',
            'available = true',
            f'url = "{RUST_OFFICIAL}/dist/{name}-fixture.tar.xz"',
            f'hash = "{digest}"',
        ))
    files = {
        f"{base}/dist/{name}-fixture.tar.xz": archive
        for base in (RUST_OFFICIAL, RUST_TUNA)
        for name in packages
    }
    return ("\n".join(manifest) + "\n").encode(), files


def generate(root, selector, *, extra_sources=False, declarations=""):
    root.mkdir(mode=0o700)
    (root / "hosts").mkdir()
    channel = f":{selector}" if selector in ("latest", "stable") else json.dumps(selector)
    declaration = f'''
disks do
  disk :system, device: :runtime, preset: :gpt_btrfs
end
install do
  dotm_channel {channel}
end
'''
    if extra_sources:
        declaration += '''
default_user "alice"
aur_packages "dotm-test-aur"
use_module "dev/rust", mirror: :official, base_devel: false, profile: :minimal, components: nil
'''
    (root / "hosts/lab.rb").write_text(declaration + declarations)
    env = {**os.environ, **{key: str(root / key.lower()) for key in (
        "HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME",
    )}}
    (root / "home").mkdir()
    result = subprocess.run(
        [DOTM, "installer", "build", "--host", "lab", "--no-identities"],
        cwd=root, env=env, capture_output=True, text=True, timeout=30,
    )
    assert result.returncode == 0, result.stderr
    script = (root / "install-lab.sh").read_text()
    inputs = root / "inputs"
    inputs.mkdir(mode=0o700)
    for name in ("install.json", "network.json", "requirements.json", "network.sh", "network.py",
                 "resources.py", "channel.sh"):
        (inputs / name).write_bytes(payload(script, name))
    request = json.loads((inputs / "requirements.json").read_bytes())
    assert request["dotm_channel"] == selector, request
    return inputs


class OnlineProbes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        scratch = tempfile.TemporaryDirectory(prefix="dotm-online-probes-")
        cls.addClassCleanup(scratch.cleanup)
        cls.root = Path(scratch.name)
        ruby = subprocess.check_output(
            ["ruby", "--disable-gems", "-rerb", "-e", "puts RUBY_VERSION"], text=True,
        ).strip()
        assert ruby.startswith("3.4."), f"use Ruby 3.4.x, observed {ruby}"
        cls.installers = {
            selector: generate(cls.root / selector, selector)
            for selector in ("latest", "stable", "v9.9.9")
        }
        cls.extra = generate(cls.root / "extra", "latest", extra_sources=True)
        cls.bin = cls.root / "bin"
        cls.bin.mkdir()
        fake = cls.bin / "fixture-command"
        fake.write_text(f"#!{sys.executable}\n" + TOOL)
        fake.chmod(0o700)
        for name in ("curl", "pacman", "ip", "iw", "iwctl", "networkctl",
                     "resolvectl", "systemctl", "systemd-run", "gh"):
            (cls.bin / name).symlink_to(fake)

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="case-", dir=self.root))
        self.work = self.root / "network"
        self.work.mkdir(mode=0o700)
        self.events_file = self.root / "events.jsonl"
        self.env = os.environ | {
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "DOTM_TEST_PROBES": str(self.root),
            "TMPDIR": str(self.root),
        }
        self.env.pop("DOTM_ARCH_MIRROR", None)

    def called(self, tool):
        return [args for name, args in self.calls() if name == tool]

    def calls(self):
        return [json.loads(line) for line in self.events_file.read_text().splitlines()] \
            if self.events_file.exists() else []

    def respond(self, *healthy, extra=None):
        replies = {url: {"HEAD": 200, "GET": 200} for url in healthy}
        replies.update(extra or {})
        (self.root / "responses.json").write_text(json.dumps(replies))

    def connect_args(self, source):
        return ["bash", "-c", 'source "$1/network.sh"; live_network_connect "$1" "$2"',
                "network-case", str(source), str(self.work)]

    def connect(self, source, expected=0):
        result = subprocess.run(self.connect_args(source), env=self.env, capture_output=True,
                                text=True, timeout=15, start_new_session=True)
        self.assertEqual(result.returncode, expected, (result.stderr, self.calls()))
        self.assertEqual(list(self.work.iterdir()), [])
        return result

    def r1_source(self, source, name="r1-mirror"):
        work = self.root / name
        work.mkdir()
        command = """
import json
import os
from pathlib import Path
import runpy
import sys

official_class = runpy.run_path(sys.argv[1])["Official"]
namespace = official_class.pacman.__globals__
run = namespace["run"]

# The resource helper normally fixes PATH for pacman. Keep its real
# resolution and configuration code, replacing only the pacman process.
def run_pacman(args, **kwargs):
    assert args[0] == "pacman", args
    return run(args, env=os.environ, **kwargs)
namespace["run"] = run_pacman

work = Path(sys.argv[2])
install = json.loads(Path(sys.argv[3]).read_bytes())
print(official_class(work, work / "keys", default_mirror=install.get("arch_mirror")).mirror)
"""
        return subprocess.run(
            [sys.executable, "-Ic", command, source / "resources.py", work, source / "install.json"],
            env=self.env, text=True, capture_output=True, timeout=15,
        )

    def assert_shared_selection(self, source, mirror):
        result = self.r1_source(source)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), mirror)
        config = (self.root / "mirror.conf").read_text()
        self.assertIn("SigLevel = Required DatabaseOptional TrustedOnly", config)
        xfer_lines = [line for line in config.splitlines() if line.startswith("XferCommand = ")]
        self.assertEqual(len(xfer_lines), 1, xfer_lines)
        xfer_argv = shlex.split(xfer_lines[0].removeprefix("XferCommand = "))
        self.assertEqual(
            xfer_argv,
            [sys.executable, "-I", str((source / "resources.py").resolve()), "pacman-xfer", "%o", "%u"],
        )
        self.assertEqual([line for line in config.splitlines() if line.startswith("Server = ")],
                         [f"Server = {mirror}"] * 3)
        self.assertEqual(len(self.called("pacman")), 1)

    def assert_probe_set(self, expected):
        calls = self.calls()
        self.assertTrue(all(name == "curl" for name, _ in calls), calls)
        self.assertEqual({args[-1] for _, args in calls}, set(expected))
        self.assertTrue(all("--disable" in args and "--" in args for _, args in calls), calls)

    def assert_rust_prefetch(self, source, expected, users):
        resources = runpy.run_path(str(source / "resources.py"))
        request = resources["requirements"](source)
        self.assertEqual(len(request["rust"]), users)
        manifest, files = rust_distribution()
        checksum = (hashlib.sha256(manifest).hexdigest() + "  channel.toml\n").encode()
        for url in expected:
            files[url] = manifest
            files[url + ".sha256"] = checksum
        downloaded = []

        def download_fixture(url, output, limit=None):
            downloaded.append(url)
            content = files[url]
            if limit is not None:
                self.assertLessEqual(len(content), limit)
            output.write_bytes(content)

        prepare = resources["rust_resources"]
        prepare.__globals__["download"] = download_fixture
        records = prepare(request["rust"], self.root / "rust-resources")
        self.assertCountEqual(
            [record["source"] for record in records if record["source"].endswith(".toml")],
            expected,
        )
        self.assertCountEqual(
            [url for url in downloaded if url.endswith((".toml", ".toml.sha256"))],
            [url + suffix for url in expected for suffix in ("", ".sha256")],
        )

    def assert_rust_sources(self, declarations, expected, users):
        source = generate(self.root / "rust", "latest", declarations=declarations)
        selected = [TUNA_CORE_DB, REPOSITORY, LATEST_INDEX, *expected]
        with self.subTest(entry="generated sources"):
            network = json.loads((source / "network.json").read_bytes())
            self.assertEqual(network["arch_mirror"], TUNA_MIRROR)
            self.assertCountEqual(network["sources"], selected)
        with self.subTest(entry="online preview"):
            result = subprocess.run(
                ["bash", source.parent / "install-lab.sh", "plan", "--online", "--unlock"],
                cwd=source.parent, env=self.env, capture_output=True, text=True,
                timeout=30, start_new_session=True,
            )
            self.assertEqual(result.returncode, 0, (result.stdout, result.stderr))
            prefix = "Expected software sources: "
            lines = result.stdout.splitlines()
            start = next(i for i, line in enumerate(lines) if line.lstrip().startswith(prefix))
            collected = [lines[start].lstrip().removeprefix(prefix)]
            for line in lines[start + 1:]:
                if line.startswith("    "):
                    collected.append(line.strip())
                else:
                    break
            self.assertCountEqual(" ".join(collected).split(", "), selected)
            self.assertEqual(self.calls(), [])
        with self.subTest(entry="network probe"):
            # Every unconfigured URL receives 503, including bare stable.
            self.respond(*selected)
            self.connect(source)
            self.assert_probe_set(selected)
            self.assertCountEqual([args[-1] for args in self.called("curl")], selected)
        with self.subTest(entry="Rust prefetch"):
            self.assert_rust_prefetch(source, expected, users)

    def test_fixed_rust_does_not_require_stable(self):
        self.assert_rust_sources(RUST_FIXED, [
            RUST_OFFICIAL + "/dist/channel-rust-1.100.1.toml",
        ], 1)

    def test_multiple_users_and_mirrors_probe_the_prefetched_toolchains_once(self):
        self.assert_rust_sources(RUST_MULTI, [
            RUST_OFFICIAL + "/dist/channel-rust-1.100.1.toml",
            RUST_OFFICIAL + "/dist/channel-rust-beta.toml",
            RUST_OFFICIAL + "/dist/2026-11-29/channel-rust-nightly.toml",
            RUST_TUNA + "/dist/channel-rust-1.100.toml",
            RUST_TUNA + "/dist/channel-rust-1.100.1.toml",
            RUST_TUNA + "/dist/2026-11-25/channel-rust-beta.toml",
            RUST_TUNA + "/dist/2026-12-01/channel-rust-stable.toml",
        ], 3)

    def test_default_uses_tuna_core_database_and_latest_index(self):
        source = self.installers["latest"]
        urls = [REPOSITORY, TUNA_CORE_DB, LATEST_INDEX]
        self.respond(*urls)
        self.connect(source)
        self.assert_probe_set(urls)
        self.assert_shared_selection(source, TUNA_MIRROR)

    def test_latest_reads_install_index_when_source_branch_is_unavailable(self):
        self.respond(REPOSITORY, TUNA_CORE_DB, LATEST_INDEX)
        self.connect(self.installers["latest"])
        self.assert_probe_set([REPOSITORY, TUNA_CORE_DB, LATEST_INDEX])

    def test_https_override_preserves_aur_and_rust_source_probes(self):
        mirror = "https://arch-mirror.example.test/archlinux"
        expected_mirror = f"{mirror}/$repo/os/$arch"
        self.env["DOTM_ARCH_MIRROR"] = mirror + "/"
        urls = [REPOSITORY, mirror + CORE_DB, LATEST_INDEX, "https://aur.archlinux.org/",
                "https://static.rust-lang.org/dist/channel-rust-stable.toml"]
        self.respond(*urls)
        self.connect(self.extra)
        self.assert_probe_set(urls)
        selected, = [args for args in self.called("curl") if args[-1] == mirror + CORE_DB]
        for restriction in ("--proto", "--proto-redir"):
            self.assertEqual(selected[selected.index(restriction) + 1], "=https")
        self.assert_shared_selection(self.extra, expected_mirror)

    def test_custom_template_mirror_override(self):
        template = "https://arch-mirror.example.test/custom/$repo/$arch"
        self.env["DOTM_ARCH_MIRROR"] = template
        core_db = "https://arch-mirror.example.test/custom/core/x86_64/core.db"
        urls = [REPOSITORY, core_db, LATEST_INDEX]
        self.respond(*urls)
        self.connect(self.installers["latest"])
        self.assert_probe_set(urls)
        self.assert_shared_selection(self.installers["latest"], template)

    def test_local_mirror_only_probes_remaining_remote_sources(self):
        mirror_dir = self.root / "mirror" / "archlinux"
        for repo in ("core", "extra", "multilib"):
            database = mirror_dir / repo / "os/x86_64" / f"{repo}.db"
            database.parent.mkdir(parents=True)
            database.write_bytes(b"isolated mirror fixture")
        server = mirror_dir.as_uri()
        self.env["DOTM_ARCH_MIRROR"] = server
        self.respond(REPOSITORY, LATEST_INDEX)
        self.connect(self.installers["latest"])
        self.assert_probe_set([REPOSITORY, LATEST_INDEX])
        self.assert_shared_selection(self.installers["latest"], f"{server}/$repo/os/$arch")

    def test_invalid_override_fails_before_probe_or_network_changes(self):
        self.respond(REPOSITORY, LATEST_INDEX)
        source = self.installers["latest"]
        for index, override in enumerate((
            {"DOTM_ARCH_MIRROR": "http://mirror.example.test/archlinux"},
            {"DOTM_ARCH_MIRROR": "file://other-host/archlinux"},
            {"DOTM_ARCH_MIRROR": "https://a:b@mirror.example.test/archlinux"},
            {"DOTM_ARCH_MIRROR": "https://mirror.example.test/archlinux#other"},
            {"DOTM_ARCH_MIRROR": "https://mirror.example.test/archlinux?x=1"},
            {"DOTM_ARCH_MIRROR": "https://mirror.example.test/archlinux/$arch"},
            {"DOTM_ARCH_MIRROR": "https://mirror.example.test/archlinux/$repo/$machine"},
            {"DOTM_ARCH_MIRROR": "https://mirror.example.test:00080/archlinux"},
            {"DOTM_ARCH_MIRROR": "https://[:::]/archlinux"},
            {"DOTM_ARCH_MIRROR": "https://[fe80::1%eth0]/archlinux"},
            {"DOTM_ARCH_MIRROR": "https://[fe80::1%`id`]/archlinux"},
            {"DOTM_ARCH_MIRROR": "file:////"},
            {"DOTM_ARCH_MIRROR": ""},
        )):
            with self.subTest(override=override):
                env = self.env.copy()
                self.env |= override
                try:
                    result = self.connect(source, expected=1)
                    self.assertIn("Arch 镜像源", result.stderr)
                    self.assertNotIn("a:b@", result.stderr)
                    result = self.r1_source(source, f"mirror-{index}")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual(self.calls(), [])
                finally:
                    self.env = env

    def test_stable_and_explicit_tag_reach_release_lookup_without_network_setup(self):
        for selector in ("stable", "v9.9.9"):
            with self.subTest(selector=selector):
                self.events_file.unlink(missing_ok=True)
                source = self.installers[selector]
                endpoint = RELEASE_API + ("/releases/latest" if selector == "stable"
                                          else f"/releases/tags/{selector}")
                self.respond(REPOSITORY, RELEASE_API, TUNA_CORE_DB,
                             extra={endpoint: {"GET": 404}})
                self.connect(source)
                probes = {args[-1] for args in self.called("curl")}
                self.assertIn(RELEASE_API, probes)
                self.assertFalse(any(url.startswith(RELEASE_API + "/releases/") for url in probes))
                trusted = self.root / "trusted-root.jsonl"
                trusted.write_text("{}\n")
                result = subprocess.run(
                    ["bash", source / "channel.sh", "resolve", selector,
                     "--trusted-root", trusted], env=self.env, capture_output=True,
                    text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 1, result)
                self.assertIn(f"no published formal release for {selector}", result.stderr)
                self.assertEqual(self.called("curl")[-1][-1], endpoint)
                self.assertEqual(self.called("gh"), [])
                self.assertTrue(all(name == "curl" for name, _ in self.calls()))

    def test_head_rejection_keeps_bounded_get_fallback(self):
        self.respond(
            REPOSITORY, extra={
                LATEST_INDEX: {"HEAD": 405, "GET": 206},
                TUNA_CORE_DB: {"HEAD": 501, "GET": 206},
            },
        )
        self.connect(self.installers["latest"])
        self.assert_probe_set([REPOSITORY, LATEST_INDEX, TUNA_CORE_DB])
        for url in (LATEST_INDEX, TUNA_CORE_DB):
            head, get = [args for args in self.called("curl") if args[-1] == url]
            self.assertIn("--head", head)
            self.assertNotIn("--head", get)
            self.assertEqual(get[get.index("--range") + 1], "0-0")
            self.assertEqual(get[get.index("--max-filesize") + 1], "65536")

    def test_transport_failure_still_allows_offline_selection(self):
        self.respond(
            TUNA_CORE_DB, extra={REPOSITORY: {"HEAD": 0}},
        )
        status, _ = run_pty(self.connect_args(self.installers["latest"]), self.env,
                            [("选择 [1-7]: ".encode(), b"6")])
        self.assertEqual(status, 20)
        self.assertTrue(any(args[-1] == REPOSITORY for args in self.called("curl")))
        self.assertTrue(all(name in ("curl", "ip", "iw") for name, _ in self.calls()), self.calls())
        self.assertEqual(list(self.work.iterdir()), [])

    def test_pacman_xfer_silences_missing_db_sig_and_reports_real_errors(self):
        resources = runpy.run_path(str(self.installers["latest"] / "resources.py"))
        pacman_xfer = resources["pacman_xfer"]
        sig_url = TUNA_CORE_DB + ".sig"
        extra_sig_url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/extra/os/x86_64/extra.db.sig"
        multilib_sig_url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/multilib/os/x86_64/multilib.db.sig"
        missing_db_url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/extra/os/x86_64/extra.db"
        self.respond(
            extra={
                sig_url: {"GET": 404},
                extra_sig_url: {"GET": 200},
                multilib_sig_url: {"GET": 503},
                missing_db_url: {"GET": 404},
                TUNA_CORE_DB: {"GET": 0},
            },
        )

        # Missing optional .db.sig (HTTP 404): non-zero exit for pacman, silent stderr.
        out = self.root / "core.db.sig.part"
        out.write_text("stale")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            status = pacman_xfer(out, sig_url, env=self.env)
        self.assertEqual(status, 22)
        self.assertEqual(err.getvalue(), "")
        self.assertFalse(out.exists())
        curl_args = self.called("curl")[-1]
        self.assertIn("--disable", curl_args)
        self.assertIn("--fail", curl_args)
        self.assertEqual(curl_args[curl_args.index("--proto") + 1], "=https,file")
        self.assertEqual(curl_args[curl_args.index("--proto-redir") + 1], "=https")
        self.assertEqual(curl_args[curl_args.index("--max-filesize") + 1], "67108864")

        # Present .db.sig (HTTP 200): downloaded and preserved for pacman GPG verification.
        present_out = self.root / "extra.db.sig.part"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            status = pacman_xfer(present_out, extra_sig_url, env=self.env)
        self.assertEqual(status, 0)
        self.assertEqual(err.getvalue(), "")
        self.assertEqual(present_out.read_text(), "{}")

        # Real .db 404, non-404 .db.sig HTTP failure, and transport errors must report diagnostics.
        for name, url, expected_status in (
            ("db-404", missing_db_url, 22),
            ("sig-503", multilib_sig_url, 22),
            ("db-connect", TUNA_CORE_DB, 7),
        ):
            with self.subTest(case=name):
                target = self.root / f"{name}.part"
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    status = pacman_xfer(target, url, env=self.env)
                self.assertEqual(status, expected_status)
                self.assertIn(url, err.getvalue())
                self.assertFalse(target.exists())

        # Unsafe URLs are rejected before calling curl.
        before = len(self.called("curl"))
        for bad_url in (
            "http://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db",
            "https://user:pass@mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db?x=1",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db?",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db#frag",
            "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db#",
            "file://other-host/archlinux/core/os/x86_64/core.db",
            "file:///tmp/bad%00.db.sig",
            "file:///tmp/bad%2.db.sig",
        ):
            with self.subTest(bad_url=bad_url):
                with self.assertRaises(ValueError):
                    pacman_xfer(self.root / "rejected.part", bad_url, env=self.env)
        self.assertEqual(len(self.called("curl")), before)

        # CLI dispatch and XferCommand argument quoting/rejection.
        pacman_xfer_arg = resources["pacman_xfer_arg"]
        self.assertEqual(pacman_xfer_arg("/usr/bin/python3"), "/usr/bin/python3")
        self.assertEqual(pacman_xfer_arg("/tmp/a b/resources.py"), '"/tmp/a b/resources.py"')
        for bad_arg in ("/tmp/a#b/resources.py", "/tmp/%o/resources.py", "/tmp/a\"b", "/tmp/a'b", "/tmp/a\\b"):
            with self.subTest(bad_arg=bad_arg):
                with self.assertRaises(ValueError):
                    pacman_xfer_arg(bad_arg)
        script = self.installers["latest"] / "resources.py"
        bad_cli = subprocess.run(
            [sys.executable, "-I", script, "pacman-xfer", self.root / "cli.part",
             "http://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/core.db"],
            env=self.env, capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(bad_cli.returncode, 1)
        self.assertIn("unsupported pacman transfer source", bad_cli.stderr)
        bad_argc = subprocess.run(
            [sys.executable, "-I", script, "pacman-xfer", self.root / "cli.part"],
            env=self.env, capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(bad_argc.returncode, 2)

    def test_pacman_xfer_local_file_mirror_sig_handling(self):
        real_curl = shutil.which("curl")
        if not real_curl:
            self.skipTest("host curl is unavailable")
        resources = runpy.run_path(str(self.installers["latest"] / "resources.py"))
        pacman_xfer = resources["pacman_xfer"]
        mirror_dir = self.root / "file-mirror"
        mirror_dir.mkdir()
        present_sig = mirror_dir / "present.db.sig"
        present_sig.write_bytes(b"PGP-SIGNATURE-BYTES")
        broken_sig = mirror_dir / "broken.db.sig"
        broken_sig.symlink_to(mirror_dir / "nonexistent-target")
        host_env = {"PATH": str(Path(real_curl).parent), "LC_ALL": "C", "HOME": str(self.root)}

        # Missing local .db.sig is silenced.
        out = self.root / "missing-sig.part"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            status = pacman_xfer(out, (mirror_dir / "core.db.sig").as_uri(), env=host_env)
        self.assertEqual(status, 37)
        self.assertEqual(err.getvalue(), "")
        self.assertFalse(out.exists())

        # Present local .db.sig is copied cleanly for pacman verification.
        out = self.root / "present-sig.part"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            status = pacman_xfer(out, present_sig.as_uri(), env=host_env)
        self.assertEqual(status, 0)
        self.assertEqual(err.getvalue(), "")
        self.assertEqual(out.read_bytes(), b"PGP-SIGNATURE-BYTES")

        # Missing local .db and unreadable/broken existing .db.sig must print diagnostics.
        for name, target_uri in (
            ("missing-db", (mirror_dir / "core.db").as_uri()),
            ("broken-sig", broken_sig.as_uri()),
        ):
            with self.subTest(case=name):
                out = self.root / f"{name}.part"
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    status = pacman_xfer(out, target_uri, env=host_env)
                self.assertEqual(status, 37)
                self.assertIn(target_uri, err.getvalue())
                self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0]], verbosity=2)
