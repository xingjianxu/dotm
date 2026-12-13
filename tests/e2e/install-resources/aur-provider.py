import importlib.util
import json
from pathlib import Path
import sys
from unittest.mock import patch
from urllib.parse import parse_qs, unquote, urlsplit


module = importlib.util.spec_from_file_location("resources_under_test", sys.argv[1])
resources = importlib.util.module_from_spec(module)
module.loader.exec_module(resources)
workspace = Path(sys.argv[2])

virtual = "fixture-compiler"
old = {"Name": "fixture-legacy", "PackageBase": "fixture-legacy", "Version": "9-1"}
new = {"Name": "fixture-compiler-bin", "PackageBase": "fixture-compiler-tools", "Version": "1-1"}
info = {
    virtual: {"Name": virtual, "PackageBase": virtual, "Version": "1-1"},
    old["Name"]: dict(old, Provides=[f"{virtual}=2"]),
    new["Name"]: dict(new, Provides=[f"{virtual}=4"]),
}
requests = []


def rpc_fixture(url, path, _limit):
    request = urlsplit(url)
    assert request.scheme == "https" and request.netloc == "aur.archlinux.org", url
    route = unquote(request.path)
    query = parse_qs(request.query)
    if route == f"/rpc/v5/search/{virtual}" and query == {"by": ["provides"]}:
        # The search endpoint returns names and versions, while info has Provides.
        kind = "search"
        names = [virtual]
        records = [old, new]
    else:
        kind = "multiinfo"
        if route.startswith("/rpc/v5/info/") and not query:
            names = [route.removeprefix("/rpc/v5/info/")]
        else:
            assert route == "/rpc/v5/info" and query.keys() == {"arg[]"}, url
            names = query["arg[]"]
        records = [info[name] for name in names]
    requests.append((kind, names))
    path.write_text(json.dumps({"version": 5, "type": kind,
                                "resultcount": len(records), "results": records}))


def vercmp_fixture(args, *, capture):
    assert args[0] == "vercmp" and capture
    left, right = (int(value.split("-", 1)[0]) for value in args[1:])
    return str((left > right) - (left < right))


def verify_metadata_requests():
    assert requests[0] == ("multiinfo", [virtual]), requests
    assert requests[1] == ("search", [virtual]), requests
    assert all(kind == "multiinfo" for kind, _ in requests[2:]), requests
    assert {name for _, names in requests[2:] for name in names} == {old["Name"], new["Name"]}, requests


with patch.object(resources, "download", rpc_fixture), patch.object(resources, "run", vercmp_fixture), \
        patch.object(resources, "cache_root", return_value=None):
    aur = resources.Aur(workspace, None, None, None, None)
    selected = aur.lookup(f"{virtual}>=3")
    assert selected == (new["Name"], new["PackageBase"]), selected
    verify_metadata_requests()
    for operator, reason in ((">=5", "no compatible provider"), (">=2", "ambiguous providers")):
        requests.clear()
        try:
            aur.lookup(virtual + operator)
        except ValueError as error:
            assert "requires one provider" in str(error), error
        else:
            raise AssertionError(f"{virtual}{operator} should report {reason}")
        verify_metadata_requests()
print("AUR providers: detailed metadata resolved one versioned provider and rejected absent or ambiguous matches")
