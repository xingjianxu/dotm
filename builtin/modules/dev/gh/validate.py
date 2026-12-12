import json
import pathlib
import re
import sys


def validate_hosts(hosts):
    for entry in hosts.values():
        user = entry["user"]
        token = entry["oauth_token"]
        if not isinstance(user, str) or not user:
            return False
        if not isinstance(token, str) or re.fullmatch(r"[!-~]+", token) is None:
            return False
        if entry["users"] != {user: {"oauth_token": token}}:
            return False
    return True


def validate_config(config):
    if config.pop("version", None) != "1" or not config:
        return False
    return all(
        key in {"editor", "pager", "browser"}
        and isinstance(value, str)
        and "\n" not in value
        and "\r" not in value
        for key, value in config.items()
    )


def valid(kind, path):
    try:
        text = pathlib.Path(path).read_text(encoding="utf-8")
        header, _, body = text.partition("\n")
        if header != "# Managed by dotm (builtin/dev/gh)":
            return False
        document = json.loads(body)
        if not isinstance(document, dict) or not document:
            return False
        if kind == "hosts":
            return validate_hosts(document)
        return kind == "config" and validate_config(document)
    except (OSError, ValueError, KeyError, TypeError):
        # Parser errors can contain bytes from the decrypted credentials.
        return False


sys.exit(0 if valid(*sys.argv[1:]) else 1)
