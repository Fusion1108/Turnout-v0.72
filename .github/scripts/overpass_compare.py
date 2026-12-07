"""Counts what an Overpass answer holds, for the CI query comparison:
python3 overpass_compare.py <answer.json>"""
import json
import resource
import sys

with open(sys.argv[1], encoding="utf-8") as f:
    data = json.load(f)
elements = data.get("elements", [])
count = {}
for el in elements:
    tags = el.get("tags", {})
    kind = el["type"]
    if "building" in tags:
        kind = "building"
    elif "highway" in tags and tags.get("highway") != "platform":
        kind = "highway"
    elif tags.get("type") == "route" and tags.get("route") == "train":
        kind = "route=train"
        if tags.get("service") == "regional":
            count["route=train service=regional"] = count.get("route=train service=regional", 0) + 1
        if any(m.get("role", "").startswith("stop") for m in el.get("members", [])):
            count["route=train with stop members"] = count.get("route=train with stop members", 0) + 1
    elif tags.get("type") == "route_master":
        kind = "route_master"
    count[kind] = count.get(kind, 0) + 1
peak_mb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024
print(f"  elements {len(elements)}; " + ", ".join(f"{k} {v}" for k, v in sorted(count.items())) + f"; python parse peak {peak_mb:.0f} MB")
