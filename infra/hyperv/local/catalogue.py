# Read-only catalogue projection of the local roster. The source remains in the roster directory.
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
created = datetime.fromtimestamp(source.stat().st_ctime, timezone.utc).isoformat()


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")


for person in story["people"]:
    user = person["user"]
    if not user.isascii() or not user.isalnum():
        raise ValueError("Invalid staff account")
    profile = profiles / f"{user}.yaml"
    write(dest / "staff" / profile.name, yaml.safe_load(profile.read_text(encoding="utf-8-sig")) if profile.exists() else person)
write(dest / "narrative.yaml", story)
write(dest / "company.yaml", {"slug": slug, "created": created, "brief": {"name": story["company"]}})
(catalogue / "active").write_text(slug, encoding="utf-8")
