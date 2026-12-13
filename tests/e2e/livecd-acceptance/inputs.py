"""Stage regular acceptance inputs and record their digests."""

import argparse
import hashlib
from pathlib import Path, PurePosixPath
import shutil
import sys
import tarfile


def extract(destination):
    """Extract VM-A's stdout archive without accepting links or special files."""
    seen = set()
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        for member in archive:
            name = PurePosixPath(member.name)
            if name.is_absolute() or ".." in name.parts or name in seen:
                raise ValueError(f"unexpected prepared archive path {member.name!r}")
            seen.add(name)
            target = destination / name
            if member.isdir():
                target.mkdir(mode=0o700, parents=True, exist_ok=True)
            elif member.isfile():
                target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                with archive.extractfile(member) as source, target.open("xb") as output:
                    shutil.copyfileobj(source, output, length=1024 * 1024)
                target.chmod(0o700 if member.mode & 0o100 else 0o600)
            else:
                raise ValueError(f"prepared archive entry is not a directory or regular file: {member.name!r}")
    # Drain normal tar record padding so the SSH producer can always exit cleanly.
    while sys.stdin.buffer.read(65536):
        pass


def manifest(directory):
    for path in sorted(directory.rglob("*")):
        relative = path.relative_to(directory).as_posix()
        if path.is_symlink() or not (path.is_file() or path.is_dir()):
            raise ValueError(f"fixture is not a directory or regular file: {relative!r}")
        if path.is_dir() or relative in {"fixture-pass", "fixtures.sha256"}:
            continue
        if any(c in relative for c in "\r\n\\"):
            raise ValueError(f"fixture name contains control or escape characters: {relative!r}")
        with path.open("rb") as item:
            sha = hashlib.file_digest(item, "sha256").hexdigest()
        print(f"{sha}  {relative}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("extract", "manifest"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        if args.action == "extract":
            extract(args.directory)
        else:
            manifest(args.directory)
    except (OSError, ValueError, tarfile.TarError) as error:
        print(f"input medium: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
