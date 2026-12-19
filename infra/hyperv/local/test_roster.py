"""Offline tests for the local lab roster: host validation (roster.py), guest bookkeeping (roster-guest.py) and the
chat setup script rendered for a roster.

    uv run --no-project --with pyyaml --with pytest --with jinja2 pytest infra/hyperv/local/test_roster.py
"""

import copy
import hashlib
import importlib.util
import json
import shlex
import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

HERE = Path(__file__).resolve().parent


def module(name, file):
    spec = importlib.util.spec_from_file_location(name, HERE / file)
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m


roster = module("roster", "roster.py")
guest = module("roster_guest", "roster-guest.py")

DESKTOPS = ["ludius-local-aberg", "ludius-local-dkoster", "ludius-local-eyilmaz"]
BASE = {
    "company": "Harbourline Packaging Ltd",
    "people": [{"user": u, "name": f"{u.title()} Person"} for u in ["aberg", "dkoster", "eyilmaz", "mvellinga", "sdekker"]],
    "personas": ["aberg", "dkoster", "eyilmaz"],
    "shares": {"Finance": ["aberg", "sdekker"], "HR": ["eyilmaz"]},
    "team": "harbourline",
}
PEOPLE = [
    {"name": "Henrik Sjöberg", "role": "Managing Director", "department": "Service", "user": "hsjoberg", "manager": ""},
    {"name": "Karin Lindqvist", "role": "Service Coordinator", "department": "Service", "user": "klindqvist", "manager": "hsjoberg"},
    {"name": "Maja Bergström", "role": "Purchasing Buyer", "department": "Purchasing", "user": "mbergstrom", "manager": "hsjoberg"},
    {"name": "Sara Almeida", "role": "Accounts Analyst", "department": "Accounts", "user": "salmeida", "manager": "hsjoberg"},
]
NARRATIVE = {
    "company": "Fjordwick Instruments",
    "city": "Gothenburg",
    "people": PEOPLE,
    "shares": {"Service": ["hsjoberg", "klindqvist"], "Purchasing": ["mbergstrom"], "Accounts": ["salmeida"]},
}
CHANNELS = ["Town Square", "Off-Topic", "Coffee Corner"]


def make_world(tmp_path, narrative=None, personas=("klindqvist", "mbergstrom", "salmeida"), as_json=True, name="fjord"):
    world = tmp_path / name
    (world / "personas").mkdir(parents=True)
    (world / "runs/world").mkdir(parents=True)
    n = NARRATIVE if narrative is None else narrative
    text = json.dumps(n, ensure_ascii=False, indent=2) if as_json else yaml.safe_dump(n, allow_unicode=True)
    (world / "runs/world/narrative.yaml").write_text(text, encoding="utf-8")
    by = {p["user"]: p for p in n.get("people", [])}
    for u in personas:
        # hours like the generator writes them: YAML 1.1 reads 07:30 as a number, which the roster never needs
        doc = f"name: {by[u]['name'] if u in by else 'Nobody Here'}\nuser: {u}\nhours:\n- 07:30\n- 16:00\n"
        (world / "personas" / f"{u}.yaml").write_text(doc, encoding="utf-8")
    return world


def problems(world, **kw):
    with pytest.raises(roster.Invalid) as e:
        roster.check_world(world, kw.pop("desktops", DESKTOPS), kw.pop("base", BASE), default_channels=CHANNELS, **kw)
    return "\n".join(e.value.problems)


# ---- roster.py ----

@pytest.mark.parametrize("as_json", [True, False])
def test_valid_world_maps_personas_in_narrative_order(tmp_path, as_json):
    r = roster.check_world(make_world(tmp_path, as_json=as_json), DESKTOPS, BASE, default_channels=CHANNELS)
    assert r["id"] == "fjord"
    assert r["logins"] == ["hsjoberg", "klindqvist", "mbergstrom", "salmeida"]
    assert r["personas"] == ["klindqvist", "mbergstrom", "salmeida"]
    assert r["desktops"] == dict(zip(DESKTOPS, r["personas"]))
    assert r["chat"] == {"team": {"name": "fjordwick", "display_name": "Fjordwick Instruments"}, "channels": CHANNELS}
    assert r["base"] is BASE and set(r["shares"]) == {"Service", "Purchasing", "Accounts"}


def test_explicit_map_and_id(tmp_path):
    m = {"ludius-local-aberg": "salmeida", "ludius-local-dkoster": "klindqvist", "ludius-local-eyilmaz": "mbergstrom"}
    r = roster.check_world(make_world(tmp_path), DESKTOPS, BASE, roster_id="fjord2", mapping=m, default_channels=CHANNELS)
    assert r["desktops"] == m and r["id"] == "fjord2"


def test_map_must_be_a_bijection(tmp_path):
    m = {"ludius-local-aberg": "salmeida", "ludius-local-dkoster": "salmeida", "ludius-local-eyilmaz": "mbergstrom"}
    assert "must pair every desktop" in problems(make_world(tmp_path), mapping=m)


def test_base_accounts_shares_and_team_are_refused(tmp_path):
    n = copy.deepcopy(NARRATIVE)
    n["people"].append({"name": "Anna Berg", "role": "Clerk", "department": "Accounts", "user": "aberg", "manager": ""})
    n["shares"]["finance"] = ["salmeida"]
    (tmp_path / "w").mkdir()
    world = make_world(tmp_path / "w", n)
    (world / "chat.yaml").write_text("team: {name: harbourline, display_name: Harbourline}\nchannels: [Town Square]\n")
    out = problems(world)
    assert "accounts already in the lab or reserved: aberg" in out
    assert "share 'finance': the lab's base company already has this share" in out
    assert "chat team 'harbourline': the base company's team" in out


def test_reserved_account_and_bad_users(tmp_path):
    n = copy.deepcopy(NARRATIVE)
    n["people"] += [
        {"name": "Svc Account", "role": "x", "department": "x", "user": "ludiussvc", "manager": ""},
        {"name": "Bad User", "role": "x", "department": "x", "user": "Bad User", "manager": ""},
        {"name": "Karin Twin", "role": "x", "department": "x", "user": "klindqvist", "manager": "nobody"},
    ]
    out = problems(make_world(tmp_path, n))
    assert "ludiussvc" in out and "'Bad User'" in out and "duplicate users klindqvist" in out and "manager 'nobody'" in out


def test_persona_files_must_match_the_narrative(tmp_path):
    world = make_world(tmp_path, personas=("klindqvist", "mbergstrom", "salmeida"))
    (world / "personas/mbergstrom.yaml").write_text("name: Someone Else\nuser: mbergstrom\n", encoding="utf-8")
    (world / "personas/ghost.yaml").write_text("name: Ghost Writer\nuser: ghost\n", encoding="utf-8")
    out = problems(world)
    assert "differs from the narrative" in out and "ghost is not in the narrative" in out


def test_persona_count_must_match_desktops_and_cap(tmp_path):
    assert "2 personas for 3 desktops" in problems(make_world(tmp_path, personas=("klindqvist", "mbergstrom")))
    n = copy.deepcopy(NARRATIVE)
    n["people"] += [{"name": f"Extra Person{i}", "role": "x", "department": "x", "user": f"extra{i}", "manager": ""} for i in range(3)]
    (tmp_path / "x").mkdir()
    world = make_world(tmp_path / "x", n, personas=("klindqvist", "mbergstrom", "salmeida", "extra0", "extra1", "extra2"))
    out = problems(world, desktops=[f"vm{i}" for i in range(6)])
    assert "the mail server allows 5 login mailboxes" in out


def test_staged_desktop_removal_keeps_domain_shares(tmp_path):
    world = make_world(tmp_path, personas=("klindqvist", "mbergstrom"))
    plan = roster.check_world(world, DESKTOPS[:2], BASE, allow_staff_shares=True)
    assert plan["shares"]["Accounts"] == ["salmeida"]
    assert "salmeida" not in plan["logins"]


def test_manager_counts_towards_login_limit(tmp_path):
    n = json.loads(json.dumps(NARRATIVE))
    for i in range(2):
        n["people"].append(dict(n["people"][1], user=f"extra{i}", name=f"Extra Person{i}"))
    world = make_world(tmp_path, n, personas=[p["user"] for p in n["people"][1:]])
    assert "need 6 logins" in problems(world, desktops=[f"desk{i}" for i in range(5)])


def test_share_rules(tmp_path):
    n = copy.deepcopy(NARRATIVE)
    n["shares"] = {"homes": ["klindqvist"], "Tools/x": ["klindqvist"], "Empty": [], "Colleagues": ["hsjoberg"], "Stranger": ["zz"]}
    out = problems(make_world(tmp_path, n))
    assert "'homes'" in out and "'Tools/x'" in out and "share 'Empty': members" in out
    assert "share 'Colleagues': no persona is a member" in out and "share 'Stranger': members" in out


def test_bad_id_and_unreadable_narrative(tmp_path):
    assert "roster id 'base'" in problems(make_world(tmp_path), roster_id="base")
    (tmp_path / "y").mkdir()
    world = make_world(tmp_path / "y")
    (world / "runs/world/narrative.yaml").write_text("company: [unclosed", encoding="utf-8")
    assert "narrative.yaml" in problems(world)


def test_cli_writes_bundle_and_base(tmp_path, monkeypatch, capsys):
    world = make_world(tmp_path)
    monkeypatch.setattr(roster, "base_company", lambda root=None: BASE)
    out = tmp_path / "rosters"
    assert roster.main(["plan", "--world", str(world), "--out", str(out), "--desktops", ",".join(DESKTOPS)]) == 0
    summary = json.loads(capsys.readouterr().out)
    assert summary["id"] == "fjord" and summary["team"] == "fjordwick"
    written = json.loads((out / "fjord/roster.json").read_text(encoding="utf-8"))
    assert written["people"][0]["name"] == "Henrik Sjöberg"
    assert sorted(p.name for p in (out / "fjord/world/personas").iterdir()) == ["klindqvist.yaml", "mbergstrom.yaml", "salmeida.yaml"]
    assert yaml.safe_load((out / "fjord/chat.yaml").read_text(encoding="utf-8"))["channels"] == written["chat"]["channels"]
    assert roster.main(["base", "--out", str(out), "--desktops", ",".join(DESKTOPS)]) == 0
    b = json.loads((out / "base/roster.json").read_text(encoding="utf-8"))
    assert b["id"] == "base" and b["desktops"]["ludius-local-dkoster"] == "dkoster"
    assert roster.main(["plan", "--world", str(world), "--out", str(out), "--desktops", "a,b"]) == 2


def test_repo_base_company_reads():
    b = roster.base_company()
    assert b["personas"] and set(b["personas"]) <= {p["user"] for p in b["people"]} and b["team"]


# ---- roster-guest.py ----

def planned(tmp_path):
    return roster.check_world(make_world(tmp_path), DESKTOPS, BASE, default_channels=CHANNELS)


def test_claim_on_a_clean_server_and_rerun(tmp_path):
    r = planned(tmp_path)
    base_ad = [p["user"] for p in BASE["people"]] + ["Administrator", "ludiussvc"]
    assert guest.conflicts(r, {}, base_ad, {"finance", "hr"}, {"harbourline"}) == []
    entry = guest.claim(r, {})
    assert entry["users"] == sorted(p["user"] for p in PEOPLE) and entry["team"] == "fjordwick"
    # rerun after a partial run: accounts, shares and the team now exist and are this roster's
    claims = {"fjord": entry}
    ad = base_ad + entry["users"]
    assert guest.conflicts(r, claims, ad, {"finance", "hr"}, {"harbourline", "fjordwick"}) == []
    # a later narrative drops a person: the claim still owns them
    smaller = copy.deepcopy(r)
    smaller["people"] = smaller["people"][1:]
    assert "hsjoberg" in guest.claim(smaller, claims)["users"]


def test_conflicts_refuse_what_the_roster_does_not_own(tmp_path):
    r = planned(tmp_path)
    other = {"id": "other", "users": ["mbergstrom"], "shares": ["Accounts"], "personas": ["mbergstrom"], "team": "fjordwick"}
    bad = guest.conflicts(r, {"other": other}, ["KLINDQVIST", "mbergstrom"], {"service"}, {"fjordwick"})
    text = "\n".join(bad)
    assert "account klindqvist already exists in AD" in text
    assert "account mbergstrom belongs to another roster" in text
    assert "share Service already exists" in text and "share Accounts already exists" in text
    assert "chat team fjordwick already exists" in text


def test_share_sections_ignore_own_block():
    conf = """[global]
    workgroup = CORP
[netlogon]
# BEGIN ludius team shares
[Finance]
    path = /srv/shares/Finance
# END ludius team shares
# BEGIN ludius roster fjord shares
[Service]
    path = /srv/shares/fjord/Service
# END ludius roster fjord shares
"""
    assert guest.share_sections(conf, "fjord") == {"global", "netlogon", "finance"}
    assert "service" in guest.share_sections(conf, "other")


def test_demote_keeps_only_the_active_logins():
    claims = {"fjord": {"personas": ["klindqvist", "mbergstrom", "salmeida"]}, "old": {"personas": ["x1"]}}
    assert guest.demote(["klindqvist", "mbergstrom", "salmeida"], BASE["personas"], claims) == ["aberg", "dkoster", "eyilmaz", "x1"]
    assert guest.demote(BASE["personas"], BASE["personas"], claims) == ["klindqvist", "mbergstrom", "salmeida", "x1"]


def test_sso_users_keep_existing_and_match_guest_yml_ids():
    existing = {"aberg": {"id": 1, "email": "aberg@corp.ludius.test", "name": "Anna Berg"}}
    merged = guest.sso_users(existing, [{"user": "klindqvist", "name": "Karin Lindqvist"}], "corp.ludius.test")
    assert merged["aberg"] == existing["aberg"]
    assert merged["klindqvist"]["id"] == int(hashlib.sha1(b"klindqvist").hexdigest()[:12], 16)
    assert guest.sso_users(merged, [{"user": "klindqvist", "name": "Karin Lindqvist"}], "corp.ludius.test") == merged


def test_guest_cli_sso_and_logins(tmp_path, monkeypatch):
    users = tmp_path / "users.json"
    users.write_text(json.dumps({"aberg": {"id": 1, "email": "a", "name": "A"}}), encoding="utf-8")
    script = HERE / "roster-guest.py"
    data = {"people": [{"user": "klindqvist", "name": "Karin Lindqvist"}], "mail_domain": "corp.ludius.test", "file": str(users)}
    run = lambda action, d, env: subprocess.run(["python", str(script), action], input=json.dumps(d), capture_output=True, text=True, env=env)  # noqa: E731
    import os

    env = dict(os.environ, LUDIUS_ROSTER_REGISTRY=str(tmp_path / "reg"))
    assert run("sso", data, env).stdout.strip() == "changed"
    assert run("sso", data, env).stdout.strip() == ""
    assert set(json.loads(users.read_text(encoding="utf-8"))) == {"aberg", "klindqvist"}
    (tmp_path / "reg").mkdir()
    (tmp_path / "reg/fjord.json").write_text(json.dumps({"personas": ["klindqvist"]}), encoding="utf-8")
    out = run("logins", {"logins": BASE["personas"], "base": BASE}, env)
    assert json.loads(out.stdout) == {"demote": ["klindqvist"]}


# ---- chat setup for a roster: the chat01 template renders to valid bash with the roster's team and people ----

def test_chat_setup_renders_for_a_roster(tmp_path):
    jinja2 = pytest.importorskip("jinja2")
    r = planned(tmp_path)
    env = jinja2.Environment(undefined=jinja2.StrictUndefined)
    env.filters["quote"] = lambda s: shlex.quote(str(s))
    env.filters["hash"] = lambda s, kind: hashlib.new(kind, str(s).encode()).hexdigest()
    src = (HERE.parents[1] / "ansible/roles/chat01/templates/chat-setup.sh.j2").read_text(encoding="utf-8")
    script = env.from_string(src).render(chat=r["chat"], people=r["people"], team_channels=r["team_channels"], mail_domain="corp.ludius.test")
    assert "team=fjordwick" in script and "klindqvist@corp.ludius.test" in script and "harbourline" not in script
    bash = shutil.which("bash")
    if bash:
        assert subprocess.run([bash, "-n"], input=script.encode(), capture_output=True).returncode == 0
