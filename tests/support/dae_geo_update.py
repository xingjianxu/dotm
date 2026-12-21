"""Run the rendered dae Geo updater with local state and release fixtures."""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from urllib.error import URLError


UPDATER = Path(sys.argv.pop(1)).resolve()
SPEC = importlib.util.spec_from_file_location("dae_geo_updater", UPDATER)
updater = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(updater)

LATEST = "https://api.github.com/repos/Loyalsoldier/v2ray-rules-dat/releases/latest"
TAG = "202612182205"
RELEASE = f"https://github.com/Loyalsoldier/v2ray-rules-dat/releases/download/{TAG}/"
NAMES = ("geoip.dat", "geosite.dat")
SEED = (b"initial geoip", b"initial geosite")
UPDATE = (b"updated geoip", b"updated geosite")
CANARY = "dae-geo-private-fixture-canary"

# Observe the updater's real subprocess calls without starting any host service.
PROBE = """
import json
import os
from pathlib import Path
import sys

root = Path(__file__).parent
settings = json.loads((root / "settings.json").read_text())
with (root / "calls.jsonl").open("a") as calls:
    print(json.dumps([Path(__file__).name, *sys.argv[1:]]), file=calls)

if sys.argv[1:] == ["show", "--property=ActiveState", "--value", "dae.service"]:
    print(settings["state"])
elif sys.argv[1:] == ["validate", "-c", str(root / "config.dae")]:
    candidate = Path(os.environ["DAE_LOCATION_ASSET"])
    assert candidate != root / "state"
    actual = [(candidate / name).read_text() for name in ("geoip.dat", "geosite.dat")]
    assert actual == settings["candidate"]
    print(settings["canary"])
    sys.exit(settings["validate_status"])
elif sys.argv[1:] == ["reload", "--job-mode=fail", "dae.service"]:
    reloads = root / "reloads"
    actual = [(root / "state" / name).read_text() for name in ("geoip.dat", "geosite.dat")]
    print(settings["canary"], file=sys.stderr)
    if reloads.exists():
        assert actual == settings["original"]
    else:
        assert actual == settings["candidate"]
        reloads.touch()
        sys.exit(settings["reload_status"])
else:
    sys.exit("unexpected command")
"""


class GeoUpdateTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.state = self.root / "state"
        self.seed = self.root / "seed"
        self.state.mkdir()
        self.seed.mkdir()
        self.write_pair(self.seed, SEED)
        updater.DATA_DIR = self.state
        updater.SEED_DIR = self.seed
        updater.CONFIG_PATH = self.root / "config.dae"
        updater.CONFIG_PATH.write_text(f'node {{ "{CANARY}" }}\n')
        updater.DROP_IN = self.root / "50-dotm-config.conf"
        updater.DROP_IN.write_text(f"[Service]\nEnvironment=DAE_LOCATION_ASSET={self.state}\n")
        updater.APPLY_LOCK = self.root / "apply.lock"
        updater.APPLY_LOCK.touch()
        for name in ("dae", "systemctl"):
            path = self.root / name
            path.write_text(f"#!{sys.executable}\n{PROBE}")
            path.chmod(0o700)
            setattr(updater, name.upper(), str(path))
        self.requests = []
        self.responses = {}
        updater.open_url = self.open_url

    @staticmethod
    def write_pair(directory, pair):
        for name, content in zip(NAMES, pair):
            path = directory / name
            path.write_bytes(content)
            path.chmod(0o644)

    def assert_pair(self, pair):
        self.assertEqual(sorted(path.name for path in self.state.iterdir()), sorted(NAMES))
        for name, content in zip(NAMES, pair):
            path = self.state / name
            self.assertFalse(path.is_symlink())
            self.assertEqual(path.read_bytes(), content)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o644)

    def open_url(self, url):
        self.requests.append(url)
        response = self.responses.get(url)
        if response is None:
            self.fail(f"unexpected fetch: {url}")
        if isinstance(response, Exception):
            raise response
        return io.BytesIO(response)

    def set_release(self, pair):
        assets = []
        for name, content in zip(NAMES, pair):
            assets.append({
                "name": name,
                "size": len(content),
                "digest": f"sha256:{hashlib.sha256(content).hexdigest()}",
                "browser_download_url": RELEASE + name,
            })
            self.responses[RELEASE + name] = content
        self.responses[LATEST] = json.dumps({"tag_name": TAG, "assets": assets}).encode()

    def set_commands(self, pair, *, state="active", validate_status=0, reload_status=0):
        (self.root / "settings.json").write_text(json.dumps({
            "candidate": [item.decode() for item in pair],
            "original": [item.decode() for item in SEED],
            "state": state,
            "validate_status": validate_status,
            "reload_status": reload_status,
            "canary": CANARY,
        }))

    def call(self, *args):
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            status = updater.main(list(args))
        self.assertNotIn(CANARY, stdout.getvalue() + stderr.getvalue())
        return status

    def observed_calls(self, name, verb):
        log = self.root / "calls.jsonl"
        return sum(
            json.loads(line)[:2] == [name, verb]
            for line in log.read_text().splitlines()
        ) if log.exists() else 0

    def test_first_boot_copies_seed_once_and_uses_no_network(self):
        self.state.rmdir()
        self.set_commands(SEED)
        self.assertEqual(self.call("--seed"), 0)
        self.assert_pair(SEED)
        self.write_pair(self.state, UPDATE)
        self.assertEqual(self.call("--seed"), 0)
        self.assert_pair(UPDATE)
        self.assertEqual(self.observed_calls("dae", "validate"), 1)
        self.assertFalse(self.requests)

    def test_seed_rejects_partial_state(self):
        (self.state / NAMES[0]).write_bytes(UPDATE[0])
        self.assertEqual(self.call("--seed"), 255)
        self.assertEqual((self.state / NAMES[0]).read_bytes(), UPDATE[0])
        self.assertEqual(list(self.state.iterdir()), [self.state / NAMES[0]])
        self.assertFalse(self.requests)

    def test_unchanged_and_stale_updates_are_skipped(self):
        self.write_pair(self.state, SEED)
        self.set_release(SEED)
        self.assertEqual(self.call(), 0)
        self.assertEqual(self.requests, [LATEST])
        self.assertEqual(self.observed_calls("dae", "validate"), 0)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 0)
        self.assert_pair(SEED)

        self.requests.clear()
        updater.DROP_IN.write_text("[Service]\nLimitCORE=0\n")
        self.assertEqual(self.call(), 0)
        self.assertFalse(self.requests)
        self.assert_pair(SEED)

    def test_changed_pair_downloads_both_candidates_then_reloads(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        self.set_commands(UPDATE)
        self.assertEqual(self.call(), 0)
        self.assertEqual(self.requests[0], LATEST)
        self.assertCountEqual(self.requests[1:], [RELEASE + name for name in NAMES])
        self.assertEqual(self.observed_calls("dae", "validate"), 1)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 1)
        self.assert_pair(UPDATE)

    def test_one_changed_asset_is_validated_with_unchanged_companion(self):
        pair = (SEED[0], UPDATE[1])
        self.write_pair(self.state, SEED)
        self.set_release(pair)
        self.set_commands(pair, state="inactive")
        self.assertEqual(self.call(), 0)
        self.assertEqual(self.requests, [LATEST, RELEASE + NAMES[1]])
        self.assertEqual(self.observed_calls("dae", "validate"), 1)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 0)
        self.assert_pair(pair)

    def test_network_and_digest_failures_preserve_both_assets(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        for failed_asset in (URLError(CANARY), b"X" * len(UPDATE[1])):
            with self.subTest(failure=type(failed_asset).__name__):
                self.responses[RELEASE + NAMES[1]] = failed_asset
                self.assertNotEqual(self.call(), 0)
                self.assertEqual(self.observed_calls("systemctl", "reload"), 0)
                self.assert_pair(SEED)

    def test_incomplete_release_metadata_preserves_both_assets(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        metadata = json.loads(self.responses[LATEST])
        metadata["assets"].pop()
        self.responses[LATEST] = json.dumps(metadata).encode()
        self.assertNotEqual(self.call(), 0)
        self.assertEqual(self.requests, [LATEST])
        self.assert_pair(SEED)

    def test_missing_asset_digest_reports_update_error(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        metadata = json.loads(self.responses[LATEST])
        metadata["assets"][0].pop("digest")
        self.responses[LATEST] = json.dumps(metadata).encode()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(stderr):
            status = updater.main([])
        self.assertEqual(status, 1)
        self.assertIn("GitHub release asset metadata is invalid", stderr.getvalue())
        self.assert_pair(SEED)

    def test_missing_routing_category_preserves_both_assets(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        self.set_commands(UPDATE, validate_status=1)
        self.assertNotEqual(self.call(), 0)
        self.assertEqual(self.observed_calls("dae", "validate"), 1)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 0)
        self.assert_pair(SEED)

    def test_reload_failure_restores_both_assets_and_reloads_old_rules(self):
        self.write_pair(self.state, SEED)
        self.set_release(UPDATE)
        self.set_commands(UPDATE, reload_status=1)
        self.assertNotEqual(self.call(), 0)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 2)
        self.assert_pair(SEED)

    def test_interrupted_update_restores_pair_and_active_rules_before_fetch(self):
        self.write_pair(self.state, SEED)
        self.set_release(SEED)
        self.set_commands(SEED)
        stage = self.state / ".dotm-update"
        backup = stage / "backup"
        backup.mkdir(parents=True)
        for name in NAMES:
            os.link(self.state / name, backup / name)
        replaced = stage / "partly-published"
        replaced.write_bytes(UPDATE[0])
        replaced.chmod(0o644)
        replaced.replace(self.state / NAMES[0])

        def fetch_after_recovery(url):
            self.assertEqual(self.observed_calls("systemctl", "reload"), 1)
            self.assert_pair(SEED)
            return self.open_url(url)

        updater.open_url = fetch_after_recovery
        self.assertEqual(self.call(), 0)
        self.assertEqual(self.requests, [LATEST])
        self.assertEqual(self.observed_calls("systemctl", "reload"), 1)
        self.assert_pair(SEED)

    def assert_invalid_backup_preserved(self, *, seed_mode=False, is_symlink=False):
        self.write_pair(self.state, UPDATE)
        stage = self.state / ".dotm-update"
        stage.mkdir(mode=0o700)
        backup = stage / "backup"
        if is_symlink:
            backup.symlink_to(self.seed, target_is_directory=True)
        else:
            backup.mkdir(mode=0o700)
            path = backup / NAMES[0]
            path.write_bytes(SEED[0])
            path.chmod(0o644)

        live = [self.state / name for name in NAMES]
        live_inodes = [path.stat().st_ino for path in live]
        backup_inode = backup.lstat().st_ino
        backup_files = {path.name: path.read_bytes() for path in backup.iterdir()}
        status = self.call("--seed") if seed_mode else self.call()
        self.assertEqual(status, 255 if seed_mode else 1)
        self.assertFalse(self.requests)
        self.assertEqual(self.observed_calls("systemctl", "reload"), 0)
        self.assertEqual(tuple(path.read_bytes() for path in live), UPDATE)
        self.assertEqual([path.stat().st_ino for path in live], live_inodes)
        self.assertEqual(backup.lstat().st_ino, backup_inode)
        self.assertEqual(backup.is_symlink(), is_symlink)
        self.assertEqual(
            {path.name: path.read_bytes() for path in backup.iterdir()},
            backup_files,
        )

    def test_seed_rejects_partial_backup(self):
        self.assert_invalid_backup_preserved(seed_mode=True)

    def test_update_rejects_partial_backup(self):
        self.assert_invalid_backup_preserved()

    def test_seed_rejects_backup_symlink(self):
        self.assert_invalid_backup_preserved(seed_mode=True, is_symlink=True)

    def test_update_rejects_backup_symlink(self):
        self.assert_invalid_backup_preserved(is_symlink=True)


unittest.main()
