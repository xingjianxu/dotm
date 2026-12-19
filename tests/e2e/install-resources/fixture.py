import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile


def digest(value):
    return hashlib.sha256(value).hexdigest()


def encode(document):
    return json.dumps(document, sort_keys=True, separators=(",", ":")).encode() + b"\n"


def fixture(work, *, with_glibc=True):
    requirements = {"schema": 1, "host": "lab", "packages": ["base"], "aur": [], "rust": [],
                    "dotm_channel": "stable", "required_capabilities": ["bundle-v2"]}
    (work / "requirements").mkdir()
    (work / "requirements/requirements.json").write_bytes(encode(requirements))
    resources = work / "resources"
    (resources / "packages").mkdir(parents=True)
    package_versions = [("base", "3-1", "any"), ("archlinux-keyring", "1-1", "any")]
    if with_glibc:
        package_versions.append(("glibc", "2.44-1", "x86_64"))
    package_versions.append(("dotm", "0.1.0-2", "x86_64"))
    packages = []
    for name, version, arch in package_versions:
        path = f"packages/{name}-{version}-{arch}.pkg.tar.zst"
        (resources / path).write_bytes(f"placeholder package for archive test: {name}\n".encode())
        (resources / f"{path}.sig").write_bytes(f"placeholder signature: {name}\n".encode())
        packages.append({"name": name, "version": version, "arch": arch, "file": path,
                         "signature": f"{path}.sig"})
    for package in packages[:-1]:
        package.update(
            origin="official",
            repository="core",
            source=f"https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/{Path(package['file']).name}",
        )
    dotm = packages[-1]
    dotm.update(origin="dotm", source="https://github.com/xingjianxu/dotm/releases/download/"
                                           f"v0.1.0/{Path(dotm['file']).name}")
    (resources / "transaction.gpg").write_bytes(b"placeholder public key for archive test\n")
    manifest = {"schema": 1, "arch": "x86_64",
                "arch_mirror": "https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch",
                "requirements_sha256": digest(encode(requirements)), "packages": packages, "rust": [],
                "dotm": {"schema": 1, "arch": dotm["arch"], "version": "0.1.0", "pkgrel": 2,
                         "tag": "v0.1.0", "git_sha": "a" * 40, "capabilities": ["bundle-v2"],
                         "url": dotm["source"], "sha256": digest((resources / dotm["file"]).read_bytes())},
                "files": []}
    for path in sorted(resources.rglob("*")):
        if path.is_file():
            contents = path.read_bytes()
            manifest["files"].append({"file": path.relative_to(resources).as_posix(),
                                      "bytes": len(contents), "sha256": digest(contents)})
    (resources / "manifest.json").write_bytes(encode(manifest))


def archive(resources, case):
    def add(tar, name, contents):
        entry = tarfile.TarInfo(name)
        entry.size = len(contents)
        tar.addfile(entry, io.BytesIO(contents))

    manifest = (resources / "manifest.json").read_bytes()
    names = [item["file"] for item in json.loads(manifest)["files"]]
    with tarfile.open(fileobj=sys.stdout.buffer, mode="w|", format=tarfile.USTAR_FORMAT) as tar:
        add(tar, "manifest.json", manifest)
        for position, name in enumerate(names):
            contents = (resources / name).read_bytes()
            if position != 0:
                add(tar, name, contents)
                continue
            if case == "traversal":
                add(tar, "../../outside", contents)
            elif case == "absolute":
                # Test only paths in the isolated test directory, even on failure.
                add(tar, str(resources.parent / "outside"), contents)
            elif case in {"symlink", "hardlink"}:
                entry = tarfile.TarInfo(name)
                entry.type = tarfile.SYMTYPE if case == "symlink" else tarfile.LNKTYPE
                entry.linkname = "../../outside"
                tar.addfile(entry)
            elif case == "duplicate":
                add(tar, name, contents)
                add(tar, name, contents)
            elif case == "digest":
                add(tar, name, bytes([contents[0] ^ 1]) + contents[1:])
            else:
                raise ValueError(case)


def forge_signature(resources):
    # Match the modified signature to its manifest record so this case exercises native
    # package signature validation after the resource directory's hash check succeeds.
    manifest_path = resources / "manifest.json"
    manifest = json.loads(manifest_path.read_bytes())
    package = next(item for item in manifest["packages"] if item["origin"] == "official")
    signature = package["signature"]
    path = resources / signature
    contents = path.read_bytes()
    changed = contents[: -1] + bytes([contents[-1] ^ 1])
    path.write_bytes(changed)
    item = next(item for item in manifest["files"] if item["file"] == signature)
    item.update(bytes=len(changed), sha256=digest(changed))
    manifest_path.write_bytes(encode(manifest))


command, path, *arguments = sys.argv[1:]
if command == "fixture":
    if arguments not in ([], ["--without-glibc"]):
        raise ValueError(arguments)
    fixture(Path(path), with_glibc=not arguments)
elif command == "archive":
    archive(Path(path), *arguments)
elif command == "forge-signature":
    forge_signature(Path(path))
else:
    raise ValueError(command)
