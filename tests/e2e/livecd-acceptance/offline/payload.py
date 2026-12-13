"""Read or repack the embedded test installer's generated payload."""

import base64
from functools import partial
from hashlib import file_digest, sha256
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import textwrap


def member(script, name):
    start = rb"install_payload_file '" + re.escape(name.encode()) + rb"' '([a-f0-9]{64})'"
    pattern = re.compile(start + rb" <<'DOTM_INSTALL_FILE' \|\| return\n([A-Za-z0-9+/=\n]+)\nDOTM_INSTALL_FILE")
    match = pattern.search(script)
    if match is None:
        raise ValueError(f"missing embedded {name}")
    data = base64.b64decode(match[2].replace(b"\n", b""), validate=True)
    if sha256(data).hexdigest().encode() != match[1]:
        raise ValueError(f"embedded {name} checksum differs")
    return match, data


def json_bytes(data):
    return json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode() + b"\n"


def omit_package(index, name):
    package, = (item for item in index["packages"] if item["name"] == name)
    index["packages"].remove(package)
    removed = {package["file"], package["signature"]}
    index["files"] = [item for item in index["files"] if item["file"] not in removed]
    print(f"Omitted dependency {name} {package['version']} and its signature", flush=True)
    return removed, {}


def wrong_dotm_version(index):
    package, = (item for item in index["packages"] if item["name"] == "dotm")
    release = index["dotm"]
    old_version = package["version"]
    release["pkgrel"] += 100
    package["version"] = f"{release['version']}-{release['pkgrel']}"
    filename = f"dotm-{package['version']}-{package['arch']}.pkg.tar.zst"
    archive = f"packages/{filename}"
    renamed = {package["file"]: archive, package["signature"]: archive + ".sig"}
    package["file"], package["signature"] = archive, archive + ".sig"
    release["url"] = release["url"].rsplit("/", 1)[0] + "/" + filename
    package["source"] = release["url"]
    for item in index["files"]:
        item["file"] = renamed.get(item["file"], item["file"])
    print(f"Declared dotm {package['version']} for signed ALPM archive {old_version}", flush=True)
    return set(), renamed


def missing_install_capability(index):
    index["dotm"]["capabilities"].remove("install-apply-v1")
    print("Omitted release capability install-apply-v1", flush=True)
    return set(), {}


def repack(source, destination, mutate):
    with destination.open("xb") as output, subprocess.Popen(
        ["zstd", "-qd", "-c", "--", source], stdout=subprocess.PIPE
    ) as decompressor, subprocess.Popen(
        ["zstd", "-q", "-c"], stdin=subprocess.PIPE, stdout=output
    ) as compressor:
        with tarfile.open(fileobj=decompressor.stdout, mode="r|") as original, tarfile.open(
            fileobj=compressor.stdin, mode="w|", format=tarfile.USTAR_FORMAT
        ) as changed:
            manifest = original.next()
            if manifest is None or manifest.name != "manifest.json":
                raise ValueError("resource archive must begin with manifest.json")
            index = json.load(original.extractfile(manifest))
            removed, renamed = mutate(index)
            data = json_bytes(index)
            manifest.size = len(data)
            changed.addfile(manifest, io.BytesIO(data))
            while (entry := original.next()) is not None:
                name = entry.name
                if name not in removed:
                    entry.name = renamed.get(name, name)
                    changed.addfile(entry, original.extractfile(entry))
        while decompressor.stdout.read(65536):
            pass
        compressor.stdin.close()
        if decompressor.wait() != 0 or compressor.wait() != 0:
            raise ValueError("could not rebuild test resource archive")
    with destination.open("rb") as stream:
        return sha256(data).hexdigest(), file_digest(stream, "sha256").hexdigest()


def pair(script, manifest_sha, archive_sha):
    match, data = member(script, "install.json")
    install = json.loads(data)
    install["resource_manifest_sha256"] = manifest_sha
    install["resource_archive_sha256"] = archive_sha
    new = json_bytes(install)
    encoded = textwrap.fill(base64.b64encode(new).decode(), 76).encode()
    return (
        script[:match.start(1)] + sha256(new).hexdigest().encode() + script[match.end(1):match.start(2)]
        + encoded + script[match.end(2):]
    )


def main():
    operation, filename, name, output = sys.argv[1:]
    script = Path(filename).read_bytes()
    destination = Path(output)
    if operation == "extract":
        _, data = member(script, name)
    else:
        mutate = {
            "missing-dependency": partial(omit_package, name="boost-libs"),
            "missing-libc": partial(omit_package, name="glibc"),
            "wrong-version": wrong_dotm_version,
            "missing-capability": missing_install_capability,
        }[operation]
        modified_archive = destination.with_suffix(".tar.zst")
        manifest_sha, archive_sha = repack(Path(name), modified_archive, mutate)
        print(f"Recomputed archive SHA-256 {archive_sha}, manifest SHA-256 {manifest_sha}")
        data = pair(script, manifest_sha, archive_sha)
    with destination.open("xb") as stream:
        stream.write(data)


if __name__ == "__main__":
    main()
