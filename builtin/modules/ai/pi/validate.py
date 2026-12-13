"""Check staged Pi JSON without loading extensions or resolving credentials."""
import json
import re
import sys

kind, path = sys.argv[1:]
with open(path, encoding="utf-8") as stream:
    config = json.load(stream)
if not isinstance(config, dict) or not config:
    sys.exit(1)
if kind == "models":
    for provider in config["providers"].values():
        # Pi interprets leading ! as a command and $ as interpolation.
        key = provider["apiKey"]
        if not re.fullmatch(r"[!-~]+", key) or key.startswith("!") or "$" in key:
            sys.exit(1)
