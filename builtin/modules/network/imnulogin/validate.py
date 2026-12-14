"""Validate imnulogin's staged or systemd-provided credentials."""

import ipaddress
import json
from pathlib import Path
import re
import sys
from urllib.parse import urlsplit


CONFIG_ERROR = 78
SITE_FIELDS = {"origin", "authorization", "query", "form", "referer_url"}
PORTAL_FIELDS = {"wlanacname", "ssid", "nasip", "mac", "url"}
DNS_LABEL = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?")


def read_text(path, limit):
    with Path(path).open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError
    return data.decode("utf-8")


def unique_keys(entries):
    result = {}
    for key, value in entries:
        if key in result:
            raise ValueError
        result[key] = value
    return result


def invalid_constant(_value):
    raise ValueError


def parse_json(text):
    return json.loads(text, object_pairs_hook=unique_keys, parse_constant=invalid_constant)


def field_text(value):
    return isinstance(value, str) and 0 < len(value) <= 4096 and value.isprintable()


def check_origin(value):
    if not isinstance(value, str) or not re.fullmatch(r"http://[A-Za-z0-9.-]+(?::[0-9]{1,5})?", value):
        raise ValueError
    endpoint = urlsplit(value)
    host = endpoint.hostname
    if re.fullmatch(r"[0-9.]+", host):
        ipaddress.IPv4Address(host)
    else:
        name = host.removesuffix(".")
        if len(name) > 253 or not all(DNS_LABEL.fullmatch(part) for part in name.split(".")):
            raise ValueError
    if endpoint.port == 0:
        raise ValueError


def read_credentials(path):
    text = read_text(path, 16 * 1024).replace("\r\n", "\n")
    lines = text.removesuffix("\n").split("\n")
    if len(lines) != 2 or not all(lines) or "\r" in text or "\x00" in text:
        raise ValueError
    return lines


def read_site(path):
    site = parse_json(read_text(path, 64 * 1024))
    if not isinstance(site, dict) or site.keys() != SITE_FIELDS:
        raise ValueError
    check_origin(site["origin"])
    authorization = site["authorization"]
    if (not field_text(authorization) or not authorization.isascii()
            or authorization != authorization.strip()):
        raise ValueError
    if not field_text(site["referer_url"]):
        raise ValueError
    for section in ("query", "form"):
        values = site[section]
        if (not isinstance(values, dict) or values.keys() != PORTAL_FIELDS
                or not all(field_text(value) for value in values.values())):
            raise ValueError
    return site


def validate_cli():
    readers = {"credentials": read_credentials, "site": read_site}
    if len(sys.argv) != 3 or sys.argv[1] not in readers:
        return CONFIG_ERROR
    try:
        readers[sys.argv[1]](sys.argv[2])
    except (OSError, ValueError, RecursionError):
        return CONFIG_ERROR
    return 0


# dotm runs the validator with python -c before publishing a sensitive file.
# The same definitions are embedded in the installed client.
if __name__ == "__main__" and sys.argv[0] == "-c":
    sys.exit(validate_cli())
