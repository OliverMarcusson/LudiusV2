# Seed a writable catalogue once. Preserve subsequent staff, image and narrative edits.
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

import yaml

runs, profiles, catalogue = map(Path, sys.argv[1:4])
slug = sys.argv[4]
source = runs / "world/narrative.yaml"
story = yaml.safe_load(source.read_text(encoding="utf-8-sig"))
dest = catalogue / slug
(dest / "staff").mkdir(parents=True, exist_ok=True)
marker = dest / ".console-catalogue"
if marker.exists():
    (catalogue / "active").write_text(slug, encoding="utf-8")
    sys.exit(0)
created = datetime.fromtimestamp(source.stat().st_ctime, timezone.utc).isoformat()


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")


for person in story["people"]:
    user = person["user"]
    if not user.isascii() or not user.isalnum():
        raise ValueError("Invalid staff account")
    profile = profiles / f"{user}.yaml"
    write(dest / "staff" / profile.name, yaml.safe_load(profile.read_text(encoding="utf-8-sig")) if profile.exists() else {k: person[k] for k in ("user", "name", "role", "department")})
write(dest / "narrative.yaml", story)
write(dest / "company.yaml", {"slug": slug, "created": created, "model": "local", "brief": {
    "name": story["company"], "industry": "", "city": story.get("city", ""), "country": "",
    "size": len(story["people"]), "departments": [], "notes": "", "seed": 0}})
marker.touch()
(catalogue / "active").write_text(slug, encoding="utf-8")
