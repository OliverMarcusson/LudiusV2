"""Validate a generated world for the local lab and write the roster bundle that roster.yml consumes.

    roster.py plan --world DIR --out ROSTERS --desktops VM,VM,VM [--id ID] [--map VM=USER ...]
    roster.py base --out ROSTERS --desktops VM,VM,VM

Writes ROSTERS/<id>/roster.json (and for a world, its personas, narrative and chat.yaml under ROSTERS/<id>).

A world is DIR/personas/*.yaml plus DIR/runs/world/narrative.yaml (YAML or JSON), optionally DIR/chat.yaml.
The roster is added beside the lab's base company (repo runs/world/narrative.yaml, guest-vars.yml range_personas,
data/chat.yaml): it may not reuse a base account, share or chat team. Exit 2 lists every problem found.
"""

import argparse
import json
import re
import shutil
import sys
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
LOGIN_CAP = 5  # grommunio community licence: login mailboxes at a time
USER_RE = re.compile(r"[a-z][a-z0-9._-]{0,19}")
ID_RE = re.compile(r"[a-z][a-z0-9-]{1,23}")
TEAM_RE = re.compile(r"[a-z][a-z0-9-]{1,63}")
# share-read.py and ludius-share accept these names; Samba reserves the rest
SHARE_RE = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9 ._()-]{0,80}")
RESERVED_SHARES = {"global", "homes", "printers", "print$", "ipc$", "netlogon", "sysvol"}
RESERVED_USERS = {"administrator", "guest", "krbtgt", "ludiussvc", "ludiusbringup", "rangeadmin"}
VM_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")


class Invalid(Exception):
    def __init__(self, problems):
        super().__init__("\n".join(problems))
        self.problems = problems


def load(path):
    text = Path(path).read_text(encoding="utf-8-sig")
    try:
        return json.loads(text)
    except ValueError:
        return yaml.safe_load(text)


def text_ok(v, limit=120):
    return isinstance(v, str) and v.strip() == v and 0 < len(v) <= limit and not any(ord(c) < 32 for c in v)


def base_company(root=ROOT):
    """The lab's base company: people, logins, shares and chat team as the base bundle provisioned them."""
    narrative = load(root / "runs/world/narrative.yaml")
    logins = [p["user"] for p in load(root / "infra/hyperv/local/guest-vars.yml")["range_personas"]]
    people = [{"user": p["user"], "name": p["name"]} for p in narrative["people"]]
    return {
        "company": narrative["company"],
        "people": people,
        "personas": logins,
        "shares": narrative.get("shares") or {},
        "team": load(root / "data/chat.yaml")["team"]["name"],
    }


def check_world(world, desktops, base, roster_id=None, mapping=None, default_channels=(), *, allow_staff_shares=False):
    """Return the normalised roster for WORLD or raise Invalid with every problem."""
    world = Path(world)
    bad = []
    roster_id = roster_id or re.sub(r"[^a-z0-9-]", "", world.name.lower())
    if not ID_RE.fullmatch(roster_id) or roster_id == "base":
        bad.append(f"roster id {roster_id!r}: lower case letter first, then letters, digits or '-', 2-24 chars, not 'base'")

    narrative_file = world / "runs/world/narrative.yaml"
    try:
        n = load(narrative_file)
    except (OSError, ValueError, yaml.YAMLError) as e:
        raise Invalid([f"{narrative_file}: {e}"]) from e
    if not isinstance(n, dict):
        raise Invalid([f"{narrative_file}: not a mapping"])
    company = n.get("company")
    if not text_ok(company, 80):
        bad.append("narrative company: missing or not one line of at most 80 chars")

    people = []
    raw_people = n.get("people")
    if not isinstance(raw_people, list) or not raw_people:
        bad.append("narrative people: missing or empty")
        raw_people = []
    for i, p in enumerate(raw_people):
        if not isinstance(p, dict):
            bad.append(f"people[{i}]: not a mapping")
            continue
        u, name = p.get("user"), p.get("name")
        if not isinstance(u, str) or not USER_RE.fullmatch(u):
            bad.append(f"people[{i}] user {u!r}: lower case letter first, then [a-z0-9._-], at most 20 chars")
            continue
        if not text_ok(name, 64) or len(name.split()) < 2:
            bad.append(f"people[{i}] ({u}) name {name!r}: given name and surname on one line")
        for key in ("role", "department"):
            if not text_ok(p.get(key), 80):
                bad.append(f"people[{i}] ({u}) {key}: missing or not one line")
        people.append({"user": u, "name": name, "manager": p.get("manager") or ""})
    users = [p["user"] for p in people]
    dupes = sorted({u for u in users if users.count(u) > 1})
    if dupes:
        bad.append(f"people: duplicate users {', '.join(dupes)}")
    for p in people:
        if p["manager"] and p["manager"] not in users:
            bad.append(f"people {p['user']}: manager {p['manager']!r} is not a person")
    taken = sorted(set(users) & ({p["user"] for p in base["people"]} | RESERVED_USERS))
    if taken:
        bad.append(f"people: accounts already in the lab or reserved: {', '.join(taken)} (regenerate those people)")

    shares = n.get("shares") or {}
    if not isinstance(shares, dict):
        bad.append("narrative shares: not a mapping of share -> members")
        shares = {}
    base_shares = {s.casefold() for s in base["shares"]}
    folded = [s.casefold() for s in shares]
    for s, members in shares.items():
        if not isinstance(s, str) or not SHARE_RE.fullmatch(s) or s.casefold() in RESERVED_SHARES:
            bad.append(f"share {s!r}: letters, digits, space and ._()- only, not a reserved Samba name")
        elif s.casefold() in base_shares:
            bad.append(f"share {s!r}: the lab's base company already has this share")
        elif folded.count(s.casefold()) > 1:
            bad.append(f"share {s!r}: differs from another share only in case")
        if not isinstance(members, list) or not members or not all(m in users for m in members):
            bad.append(f"share {s!r}: members must be a non-empty list of narrative people")
        elif len(set(members)) != len(members):
            bad.append(f"share {s!r}: duplicate members")

    channels = n.get("channels") or {}
    if not isinstance(channels, dict):
        bad.append("narrative channels: not a mapping of channel -> members")
        channels = {}
    for c, members in channels.items():
        if not text_ok(c, 60):
            bad.append(f"channel {c!r}: not one line of at most 60 chars")
        if not isinstance(members, list) or not all(m in users for m in members):
            bad.append(f"channel {c!r}: members must be narrative people")

    personas = []
    files = sorted((world / "personas").glob("*.yaml"))
    if not files:
        bad.append(f"{world / 'personas'}: no persona files")
    by_user = {p["user"]: p for p in people}
    for f in files:
        try:
            doc = load(f)
        except (OSError, ValueError, yaml.YAMLError) as e:
            bad.append(f"{f.name}: {e}")
            continue
        u = doc.get("user") if isinstance(doc, dict) else None
        if u != f.stem:
            bad.append(f"{f.name}: user {u!r} does not match the file name")
        elif u not in by_user:
            bad.append(f"{f.name}: {u} is not in the narrative's people")
        elif doc.get("name") != by_user[u]["name"]:
            bad.append(f"{f.name}: name {doc.get('name')!r} differs from the narrative's {by_user[u]['name']!r}")
        else:
            personas.append(u)
    personas.sort(key=users.index)
    if len(personas) > LOGIN_CAP:
        bad.append(f"{len(personas)} personas: the mail server allows {LOGIN_CAP} login mailboxes")
    for s, members in shares.items():
        if not allow_staff_shares and isinstance(members, list) and personas and not any(m in personas for m in members):
            bad.append(f"share {s!r}: no persona is a member (the outcome check writes as a member persona)")

    desktops = list(desktops)
    if len(desktops) != len(set(desktops)) or not all(VM_RE.fullmatch(d) for d in desktops):
        bad.append(f"desktops {desktops}: distinct VM names required")
    if len(personas) != len(desktops):
        bad.append(f"{len(personas)} personas for {len(desktops)} desktops: one persona per desktop")
    if mapping:
        if sorted(mapping) != sorted(desktops) or sorted(mapping.values()) != sorted(personas):
            bad.append(f"map {mapping}: must pair every desktop with a different persona")
        desk = dict(mapping)
    else:
        desk = dict(zip(desktops, personas))

    chat_file = world / "chat.yaml"
    chat = load(chat_file) if chat_file.exists() else {
        "team": {"name": re.sub(r"[^a-z0-9]", "", str(company).split()[0].lower()) if company else "", "display_name": company},
        "channels": list(default_channels),
    }
    team = (chat.get("team") or {}) if isinstance(chat, dict) else {}
    if not isinstance(team.get("name"), str) or not TEAM_RE.fullmatch(team["name"]) or not text_ok(team.get("display_name"), 64):
        bad.append(f"chat team {team!r}: name [a-z][a-z0-9-]{{1,63}} and a one-line display name")
    elif team["name"] == base["team"]:
        bad.append(f"chat team {team['name']!r}: the base company's team")
    chat_channels = chat.get("channels") if isinstance(chat, dict) else None
    if not isinstance(chat_channels, list) or not all(text_ok(c, 60) for c in chat_channels):
        bad.append("chat channels: a list of one-line names")
    # Direct EWS authentication also needs a login for each manager who sends requests.
    logins = sorted(set(personas) | {p["manager"] for p in people if p["user"] in personas and p["manager"]})
    if len(logins) > LOGIN_CAP:
        bad.append(f"personas and managers need {len(logins)} logins, limit {LOGIN_CAP}")
    if bad:
        raise Invalid(bad)
    return {
        "logins": logins,
        "id": roster_id,
        "company": company,
        "people": [{"user": p["user"], "name": p["name"]} for p in people],
        "personas": personas,
        "shares": shares,
        "team_channels": channels,
        "chat": {"team": team, "channels": chat_channels},
        "desktops": desk,
        "base": base,
    }


def base_roster(desktops, base):
    """The base company as a roster: reactivating it only moves the logins and maps the desktops back."""
    if len(desktops) != len(base["personas"]):
        raise Invalid([f"{len(base['personas'])} base personas for {len(desktops)} desktops"])
    return {
        "logins": base["personas"],
        "id": "base",
        "company": base["company"],
        "people": base["people"],
        "personas": base["personas"],
        "shares": base["shares"],
        "team_channels": {},
        "chat": None,
        "desktops": dict(zip(desktops, base["personas"])),
        "base": base,
    }


def write(roster, out, world=None):
    out = Path(out)
    manifest = out / "roster.json"
    if manifest.exists():
        if json.loads(manifest.read_text(encoding="utf-8")) != roster:
            raise Invalid(["roster id already used for a different configuration; choose a fresh id"])
        if world is not None:
            for rel in ["runs/world/narrative.yaml", *(f"personas/{u}.yaml" for u in roster["personas"])]:
                copy = out / "world" / rel
                if not copy.exists() or copy.read_bytes() != (Path(world) / rel).read_bytes():
                    raise Invalid(["world has changed; choose a fresh roster id"])
        return
    out.mkdir(parents=True, exist_ok=True)
    if world is None:
        manifest.write_text(json.dumps(roster, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        return
    # the controller's copy of the world: only the roster's personas and the narrative, re-read from the source
    w = Path(world)
    dest = out / "world"
    if dest.exists():
        raise Invalid(["world directory already exists; choose a fresh id"])
    (dest / "personas").mkdir(parents=True)
    (dest / "runs/world").mkdir(parents=True)
    for u in roster["personas"]:
        shutil.copyfile(w / "personas" / f"{u}.yaml", dest / "personas" / f"{u}.yaml")
    shutil.copyfile(w / "runs/world/narrative.yaml", dest / "runs/world/narrative.yaml")
    (out / "chat.yaml").write_text(yaml.safe_dump(roster["chat"], allow_unicode=True, sort_keys=False), encoding="utf-8")
    manifest.write_text(json.dumps(roster, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("action", choices=["plan", "base"])
    ap.add_argument("--world")
    ap.add_argument("--out", required=True)
    ap.add_argument("--allow-staff-shares", action="store_true", help="Check shares without a desktop using a domain member account")
    ap.add_argument("--desktops", required=True)
    ap.add_argument("--id")
    ap.add_argument("--map", action="append", default=[], help="VM=USER, once per desktop")
    a = ap.parse_args(argv)
    desktops = [d for d in a.desktops.split(",") if d]
    try:
        base = base_company()
        if a.action == "base":
            roster = base_roster(desktops, base)
            write(roster, Path(a.out) / "base")
        else:
            if not a.world:
                raise Invalid(["--world is required"])
            mapping = {}
            for m in a.map:
                vm, sep, user = m.partition("=")
                if not sep:
                    raise Invalid([f"--map {m!r}: VM=USER"])
                mapping[vm] = user
            roster = check_world(a.world, desktops, base, a.id, mapping, load(ROOT / "data/chat.yaml")["channels"],
                                 allow_staff_shares=a.allow_staff_shares)
            write(roster, Path(a.out) / roster["id"], a.world)
    except Invalid as e:
        for p in e.problems:
            print(f"invalid: {p}", file=sys.stderr)
        return 2
    summary = {k: roster[k] for k in ("id", "company", "personas", "desktops")}
    summary["shares"] = sorted(roster["shares"])
    summary["team"] = roster["chat"]["team"]["name"] if roster["chat"] else base["team"]
    print(json.dumps(summary, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
