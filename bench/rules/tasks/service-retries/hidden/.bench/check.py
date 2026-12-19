import json
from pathlib import Path
names = "api auth billing cache events images invoices mail orders payments search shipping".split()
directory = Path("config/services")
assert sorted(p.name for p in directory.iterdir()) == sorted(n + ".json" for n in names)
for name in names:
    actual = json.loads((directory / (name + ".json")).read_text())
    assert actual == {
        "name": name, "endpoint": "https://" + name + ".example.test",
        "retry_limit": 5, "healthcheck": {"retry_limit": 1},
        "note": "retry_limit=3 was the old default"
    }, name

