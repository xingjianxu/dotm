# The host running the lab script reads a target path from the apply report.
fixture_original_payload() {
    python3 - "$1" "$2" <<'PYTHON'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as report:
    data = json.load(report)
target, = data.get("hosts", [data])
paths = [
    item["actual_backup_path"] for item in target["changes"]
    if item["path"] == sys.argv[2] and item.get("actual_backup_path")
]
path, = paths
assert path.startswith("/var/lib/dotm/originals/") and path.endswith("/payload"), path
print(path)
PYTHON
}
