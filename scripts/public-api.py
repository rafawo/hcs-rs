"""Fails if types of windows-sys are in the public API.

They would make every update of windows-sys a breaking change. rustdoc's JSON
says which crate each type of a signature is from:

    RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="-Z unstable-options --output-format json" cargo doc --no-deps
    python3 scripts/public-api.py target/doc/<crate>.json
"""

import json
import sys

with open(sys.argv[1]) as file:
    docs = json.load(file)
foreign = {
    int(number)
    for number, crate in docs["external_crates"].items()
    if crate["name"] == "windows_sys"
}
found = set()


def walk(value, item):
    """Looks for the types that a part of an item's description names."""
    if isinstance(value, dict):
        path = docs["paths"].get(str(value.get("id")))
        if path and path["crate_id"] in foreign:
            found.add(f"{item}: {'::'.join(path['path'])}")
        value = list(value.values())
    if isinstance(value, list):
        for part in value:
            walk(part, item)


items = [item for item in docs["index"].values() if item["crate_id"] == 0]
for item in items:
    walk(item["inner"], item["name"])
print(f"{len(items)} items")
if found:
    sys.exit("\n".join(["types of windows-sys in the public API:", *sorted(found)]))
