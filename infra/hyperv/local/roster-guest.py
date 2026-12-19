"""Roster bookkeeping on the local srv01 (run by roster.yml as root; JSON in on stdin, JSON or 'changed' out).

    roster-guest.py claim   stdin: roster.json  -> {"demote": [...]}; refuses anything the roster does not own
    roster-guest.py logins  stdin: roster.json  -> {"demote": [...]} for reactivating the base company
    roster-guest.py sso     stdin: {"people": [...], "mail_domain": ..., "file": ...} -> merges SSO users

A roster owns what its registry file (/etc/ludius-rosters/<id>.json) claims. The claim is written before anything is
created, so a rerun after a partial failure still owns its accounts; it only ever grows. Base accounts, shares and the
base chat team are never claimed.
"""

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

REGISTRY = Path(os.environ.get("LUDIUS_ROSTER_REGISTRY", "/etc/ludius-rosters"))
SMB_CONF = Path(os.environ.get("LUDIUS_SMB_CONF", "/etc/samba/smb.conf"))


def registry():
    """Every roster's claim, by id."""
    out = {}
    for f in sorted(REGISTRY.glob("*.json")):
        out[f.stem] = json.loads(f.read_text(encoding="utf-8"))
    return out


def share_sections(conf_text, roster_id):
    """Share names defined in smb.conf outside this roster's own block (case folded)."""
    own = re.compile(rf"^# BEGIN ludius roster {re.escape(roster_id)} shares$.*?^# END ludius roster {re.escape(roster_id)} shares$", re.M | re.S)
    names = re.findall(r"^\s*\[([^\]]+)\]", own.sub("", conf_text), re.M)
    return {n.strip().casefold() for n in names}


def conflicts(roster, claims, ad_users, sections, teams):
    """Problems that stop ROSTER: anything it would touch that exists and is not its own."""
    rid = roster["id"]
    mine = claims.get(rid, {})
    owned_users = set(mine.get("users", []))
    owned_team = mine.get("team")
    bad = []
    others = {u for k, c in claims.items() if k != rid for u in c.get("users", [])}
    base_users = {p["user"] for p in roster["base"]["people"]}
    ad = {u.casefold() for u in ad_users}
    for p in roster["people"]:
        u = p["user"]
        if u in base_users or u in others:
            bad.append(f"account {u} belongs to {'the base company' if u in base_users else 'another roster'}")
        elif u.casefold() in ad and u not in owned_users:
            bad.append(f"account {u} already exists in AD and is not this roster's")
    other_shares = {s.casefold() for k, c in claims.items() if k != rid for s in c.get("shares", [])}
    for s in roster["shares"]:
        if s.casefold() in sections or s.casefold() in other_shares:
            bad.append(f"share {s} already exists")
    team = roster["chat"]["team"]["name"]
    other_teams = {c.get("team") for k, c in claims.items() if k != rid}
    if team == roster["base"]["team"] or team in other_teams or (team in teams and team != owned_team):
        bad.append(f"chat team {team} already exists and is not this roster's")
    return bad


def claim(roster, claims):
    """The roster's registry entry after this run (grows, never shrinks)."""
    old = claims.get(roster["id"], {})
    people = {p["user"]: p for p in old.get("people", [])}
    people.update({p["user"]: {"user": p["user"], "name": p["name"]} for p in roster["people"]})
    return {
        "id": roster["id"],
        "company": roster["company"],
        "people": sorted(people.values(), key=lambda p: p["user"]),
        "users": sorted(people),
        "logins": sorted(set(old.get("logins", [])) | set(roster["logins"])),
        "personas": sorted(set(old.get("personas", [])) | set(roster["personas"])),
        "shares": sorted(set(old.get("shares", [])) | set(roster["shares"])),
        "team": roster["chat"]["team"]["name"],
    }


def demote(active_personas, base_personas, claims):
    """Login mailboxes to turn into shared ones so only ACTIVE_PERSONAS log in (the licence counts logins)."""
    every = set(base_personas) | {u for c in claims.values() for u in c.get("logins", c.get("personas", []))}
    return sorted(every - set(active_personas))


def sso_users(existing, people, mail_domain):
    """EXISTING SSO users plus PEOPLE, with the id formula of guest.yml (sha1 of the account, first 12 hex digits)."""
    merged = dict(existing)
    for p in people:
        merged[p["user"]] = {
            "id": int(hashlib.sha1(p["user"].encode()).hexdigest()[:12], 16),
            "email": f"{p['user']}@{mail_domain}",
            "name": p["name"],
        }
    return merged


def sh(argv):
    return subprocess.run(argv, check=True, capture_output=True, text=True).stdout


def teams_in_chat():
    try:
        out = sh(["runuser", "-u", "postgres", "--", "psql", "-d", "mattermost", "-tAc", "select name from teams where deleteat = 0"])
    except (OSError, subprocess.CalledProcessError):
        return set()  # no chat database yet: nothing to collide with
    return {line.strip() for line in out.splitlines() if line.strip()}


def main():
    action = sys.argv[1]
    data = json.load(sys.stdin)
    if action == "sso":
        path = Path(data["file"])
        existing = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
        merged = sso_users(existing, data["people"], data["mail_domain"])
        if merged != existing:
            tmp = path.with_suffix(".tmp")
            tmp.write_text(json.dumps(merged, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
            tmp.chmod(0o644)
            tmp.replace(path)
            print("changed")
        return 0
    claims = registry()
    if action == "logins":
        print(json.dumps({"demote": demote(data["logins"], data["base"]["personas"], claims)}))
        return 0
    if action != "claim":
        return 2
    ad_users = sh(["samba-tool", "user", "list"]).split()
    sections = share_sections(SMB_CONF.read_text(encoding="utf-8"), data["id"])
    bad = conflicts(data, claims, ad_users, sections, teams_in_chat())
    if bad:
        for b in bad:
            print(f"refused: {b}", file=sys.stderr)
        return 3
    entry = claim(data, claims)
    REGISTRY.mkdir(mode=0o755, exist_ok=True)
    tmp = REGISTRY / f".{data['id']}.tmp"
    tmp.write_text(json.dumps(entry, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    tmp.replace(REGISTRY / f"{data['id']}.json")
    claims[data["id"]] = entry
    print(json.dumps({"demote": demote(data["logins"], data["base"]["personas"], claims)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
