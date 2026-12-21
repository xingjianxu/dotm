"""Run the inline staged validator against real metadata in a temporary root."""

import builtins
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from unittest.mock import patch


script = Path(sys.argv[1])
program = compile(script.read_text(), str(script), "exec")
with tempfile.TemporaryDirectory() as scratch:
    root = Path(scratch)
    staged = root / ".dotm-fixture"
    staged.write_text('node {\n    "socks5://127.0.0.1:1080"\n}\n')
    staged_alias = staged.with_name(staged.name + ".dae")
    live, packaged = root / "live", root / "packaged"
    mapped = {
        "/var/lib/loyalsoldier-v2ray-rules-dat": live,
        "/usr/share/dotm/geo/loyalsoldier-v2ray-rules-dat": packaged,
    }

    def path_in_fixture(value):
        return mapped[value] if value in mapped else Path(value)

    def import_in_fixture(name, *args, **kwargs):
        if name == "pathlib":
            return SimpleNamespace(Path=path_in_fixture)
        return builtins.__import__(name, *args, **kwargs)

    def check(expected_dir):
        def native_validate(argv, *, env, check, stdout, stderr):
            assert expected_dir is not None, "unsafe or incomplete data reached native validation"
            assert argv == ["/usr/bin/dae", "validate", "-c", staged_alias]
            assert env["DAE_LOCATION_ASSET"] == str(expected_dir)
            assert check and stdout == stderr == subprocess.DEVNULL
            assert staged_alias.resolve() == staged

        namespace = {"__builtins__": {**vars(builtins), "__import__": import_in_fixture}}
        with (
            patch.object(sys, "argv", ["-c", str(staged), "--loyalsoldier"]),
            patch.object(subprocess, "run", side_effect=native_validate) as native,
        ):
            status = 0
            try:
                exec(program, namespace)
            except SystemExit as error:
                status = error.code
            assert status == (1 if expected_dir is None else 0), status
            assert native.call_count == (0 if expected_dir is None else 1)
        assert not staged_alias.is_symlink()

    def write_pair(directory):
        directory.mkdir(mode=0o755)
        for name in ("geoip.dat", "geosite.dat"):
            path = directory / name
            path.write_bytes(b"Geo fixture")
            path.chmod(0o644)

    write_pair(packaged)
    check(packaged)
    write_pair(live)
    check(live)
    (live / "geoip.dat").chmod(0o600)
    check(None)
    (live / "geoip.dat").chmod(0o644)
    live.chmod(0o775)
    check(None)
    for asset in live.iterdir():
        asset.unlink()
    check(None)

    # An interrupted update can leave one published file from the new pair.
    live.chmod(0o755)
    stage = live / ".dotm-update"
    stage.mkdir(mode=0o700)
    backup = stage / "backup"
    write_pair(backup)
    for name, content in (("geoip.dat", b"Partly published"), ("geosite.dat", b"Geo fixture")):
        path = live / name
        path.write_bytes(content)
        path.chmod(0o644)
    check(backup)

    # A partial backup cannot be restored as a complete pair.
    (backup / "geoip.dat").unlink()
    check(None)

    # During first boot there is no previous pair to recover. The staged
    # validator must use the package seed that startup will publish.
    for asset in backup.iterdir():
        asset.unlink()
    (live / "geosite.dat").unlink()
    check(packaged)
