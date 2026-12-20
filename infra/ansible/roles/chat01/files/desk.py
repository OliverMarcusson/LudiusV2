"""Range-only work desk. nginx verifies the same client certificates as team chat."""
import json
import re
import sqlite3
import sys
from contextlib import closing
from html import escape
from pathlib import Path
from urllib.parse import parse_qs
from wsgiref.simple_server import make_server

DB = "/var/lib/workdesk/history.db"
KINDS = ("Ticket", "Document", "Expense", "Order")
STEPS = {"Submitted": "Responded", "Responded": "Closed"}
SCHEMA = """
CREATE TABLE IF NOT EXISTS history (
 ref TEXT, version INTEGER, kind TEXT, subject TEXT, author TEXT, assignee TEXT,
 state TEXT, body TEXT, related TEXT, created TEXT DEFAULT CURRENT_TIMESTAMP,
 PRIMARY KEY(ref,version)
);
CREATE TABLE IF NOT EXISTS receipts (
 id INTEGER PRIMARY KEY, ref TEXT, version INTEGER, actor TEXT, action TEXT, job TEXT,
 created TEXT DEFAULT CURRENT_TIMESTAMP
);
CREATE VIEW IF NOT EXISTS current AS
 SELECT * FROM history h WHERE version=(SELECT max(version) FROM history WHERE ref=h.ref);
"""


def connect(path=DB):
    db = sqlite3.connect(path)
    db.row_factory = sqlite3.Row
    db.executescript(SCHEMA)
    return db


def change(db, users, actor, fields):
    """Compare and append under one lock, including the handoff to the previous author."""
    ref, body = fields["ref"], fields["body"].strip()
    if actor not in users or not re.fullmatch(r"[A-Z]{2,6}-[0-9]{3,8}", ref):
        raise ValueError
    if not 2 <= len(body) <= 4000:
        raise ValueError
    with db:
        db.execute("BEGIN IMMEDIATE")
        row = db.execute("SELECT * FROM current WHERE ref=?", (ref,)).fetchone()
        version = int(fields["version"])
        if row is None:
            kind, subject, target = fields["kind"], fields["subject"].strip(), fields["assignee"]
            related = fields.get("related", "")
            if version != 0 or kind not in KINDS or not 2 <= len(subject) <= 100:
                raise ValueError
            if related and not db.execute(
                "SELECT 1 FROM history WHERE ref=? AND version=? AND kind='Document'",
                tuple(related.partition("/")[::2]),
            ).fetchone():
                raise ValueError
            state = "Submitted"
        else:
            if row["version"] != version or row["assignee"] != actor:
                raise ValueError
            kind, subject, target = row["kind"], row["subject"], row["author"]
            related = row["related"]
            state = STEPS[row["state"]]
            if kind == "Document" and state == "Closed":
                state = "Submitted" if fields.get("revise") else "Closed"
        if target not in users or target == actor:
            raise ValueError
        db.execute(
            "INSERT INTO history VALUES(?,?,?,?,?,?,?,?,?,CURRENT_TIMESTAMP)",
            (ref, version + 1, kind, subject, actor, target, state, body, related),
        )


def page(db, users, actor, ref="", version=0):
    def link(row):
        return f'<a href="?ref={row["ref"]}">{row["ref"]}</a>'

    html = f"""<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Work desk</title>
<style>body{{margin:3% auto;padding:0 4%;max-width:900px;color:#20384f;font:16px/1.5 system-ui}}
a{{color:#165a90}}header,nav{{display:flex;gap:12px;align-items:center;flex-wrap:wrap}}
header{{justify-content:space-between;border-bottom:3px solid #20384f}}
article,form{{border:1px solid #ccd7e0;border-radius:6px;margin:12px 0;padding:16px}}
p{{white-space:pre-wrap;overflow-wrap:anywhere}}label{{display:block;margin:10px 0}}
input,select,textarea,button{{font:inherit;padding:5px;max-width:100%;box-sizing:border-box}}
textarea{{width:100%}}button{{background:#20384f;color:white;padding:8px 18px;border:0}}
small{{color:#526a80}}
h2{{overflow-wrap:anywhere;font-size:20px}}h1{{font-size:26px}}
form form,article form{{padding:0;border:none}}article{{background:#f5f8fb}}
label:not(:last-of-type){{display:grid;grid-template-columns: minmax(160px,32%) 1fr;align-items:center}}
input,select,textarea{{border:1px solid #8195a5;border-radius:4px;min-width:0}}
button{{border-radius:4px;cursor:pointer}}button:hover{{background:#165a90}}
@media(max-width:540px){{label:not(:last-of-type){{display:block}}input,select{{display:block;width:100%}}}}
</style><header><h1>Work desk</h1>
<nav><a href="/desk/">My work</a><a href="/desk/#new">New record</a> {escape(actor)}</nav></header>"""
    fields = ""
    if ref:
        rows = db.execute("SELECT * FROM history WHERE ref=? ORDER BY version DESC", (ref,)).fetchall()
        current = rows[0] if rows else None
        if not current or (version and version not in range(1, len(rows) + 1)):
            raise ValueError
        html += f'<h2>{ref} · {escape(current["subject"])}</h2>'
        for r in rows:
            v = r["version"]
            if version and version != v:
                continue
            html += f"""<article><a href="?ref={ref}&version={v}">Version {v}</a>
             · {r['state']} · {r['author']} → {r['assignee']} · <small>{r['created']} UTC</small>
             <p>{escape(r['body'])}</p>"""
            if r["kind"] == "Document":
                html += f'<a href="?ref={ref}&version={v}&pdf=1">Read PDF {ref} v{v}</a>'
                html += f'''<form method=post action="/desk/">
                <input type=hidden name=print value="{ref}"><input type=hidden name=version value="{v}">
                <button>Print {ref} v{v} to Office PDF</button></form>'''
            if r["related"]:
                doc, rev = r["related"].split("/")
                html += f'<a href="?ref={doc}&version={rev}">Document {doc} v{rev}</a>'
            html += "</article>"
        if version or current["state"] == "Closed" or actor != current["assignee"]:
            return html
        version = current["version"]
        fields = f'<input type=hidden name=ref value="{ref}">'
        action = "Respond" if current["state"] == "Submitted" else "Close record"
        if current["kind"] == "Document" and action == "Close record":
            fields += '<label><input type=checkbox name=revise> Request another revision</label>'
    else:
        for heading, predicate in (("Assigned to me", "assignee=? AND state!='Closed'"),
                                   ("Library and requests", "(assignee!=? OR state='Closed')")):
            html += f"<h2>{heading}</h2>"
            found = False
            for r in db.execute(f"SELECT * FROM current WHERE {predicate} ORDER BY ref",
                                (actor,)):
                found = True
                html += f"""<article>{link(r)} · {r['kind']} · {escape(r['subject'])}
                <br><small>{r['state']} · {r['assignee']} · v{r['version']}</small></article>"""
            if not found:
                html += "<small>No records here yet.</small>"
        html += '<h2 id="new">New record</h2>'
        options = "".join(f"<option>{k}</option>" for k in KINDS)
        fields = f"""<label>Record type <select name=kind>{options}</select></label>
        <label>Reference <input required name=ref placeholder="IT-102"></label>
        <label>Subject <input required name=subject size=44 maxlength=100></label>
        <label>Assign to <input required name=assignee list=people></label>
        <datalist id=people>{''.join(f'<option>{u}</option>' for u in users if u != actor)}</datalist>
        <label>Related document (optional) <input name=related placeholder="DOC-101/1"></label>"""
        action = "Submit record"
    return html + f"""<form method=post action="/desk/"><input type=hidden name=version value="{version}">
    {fields}<label>Details <textarea required rows=5 maxlength=4000 name=body></textarea></label>
    <button>{action}</button></form>"""


def document(db, ref, version):
    from reportlab.pdfgen.canvas import Canvas
    from io import BytesIO
    from textwrap import wrap

    row = db.execute("SELECT * FROM history WHERE kind='Document' AND ref=? AND version=?",
                     (ref, version)).fetchone()
    if not row:
        raise ValueError
    buf = BytesIO()
    pdf = Canvas(buf, pagesize=(595, 842))
    pdf.setTitle(f"{ref}-v{version}")
    y = 790
    for line in [f"{ref} / v{version} / {row['author']}", row["subject"], "", *row["body"].splitlines()]:
        for part in wrap(line, 72) or [""]:
            if y < 50:
                pdf.showPage()
                y = 790
            pdf.setFont("Courier", 11)
            pdf.drawString(48, y, part)
            y -= 16
    pdf.save()
    return buf.getvalue()


def receipt(db, ref, version, actor, action, job=""):
    with db:
        db.execute("INSERT INTO receipts(ref,version,actor,action,job) VALUES(?,?,?,?,?)",
                   (ref, version, actor, action, job))


def print_pdf(db, ref, version, actor):
    import subprocess

    data = document(db, ref, version)
    device = subprocess.run(["lpstat", "-h", "localhost", "-v", "OfficePDF"],
                            capture_output=True, timeout=5, check=True)
    if not device.stdout.strip().endswith(b"cups-pdf:/"):
        raise ValueError
    job = subprocess.run(
        ["lp", "-h", "localhost", "-d", "OfficePDF", "-t", f"{actor}-{ref}-v{version}", "-"],
        input=data, capture_output=True, timeout=10, check=True,
    )
    match = re.search(rb"OfficePDF-[0-9]+", job.stdout)
    if not match:
        raise ValueError
    receipt(db, ref, version, actor, "print", match.group().decode())


def app(env, start):
    actor = env.get("HTTP_X_REMOTE_USER", "")
    users = json.loads(Path("/etc/ludius-chat/users.json").read_text())
    if actor not in users or env["PATH_INFO"] != "/desk/":
        start("403 Forbidden", [])
        return [b"Access denied"]
    headers = [("Cache-Control", "no-store"), ("X-Frame-Options", "DENY")]
    try:
        with closing(connect()) as db:
            if env["REQUEST_METHOD"] == "POST":
                if env.get("HTTP_SEC_FETCH_SITE") != "same-origin":
                    raise ValueError
                size = int(env["CONTENT_LENGTH"])
                if not 0 < size <= 50000:
                    raise ValueError
                fields = parse_qs(env["wsgi.input"].read(size).decode(), keep_blank_values=True)
                values = {k: v[0] for k, v in fields.items()}
                if "print" in values:
                    values["ref"] = values["print"]
                    print_pdf(db, values["ref"], int(values["version"]), actor)
                else:
                    change(db, users, actor, values)
                start("303 See Other", headers + [("Location", "/desk/?ref=" + values["ref"])])
                return [b""]
            query = parse_qs(env["QUERY_STRING"])
            ref = query.get("ref", [""])[0]
            version = int(query.get("version", ["0"])[0])
            if "pdf" in query:
                data = document(db, ref, version)
                start("200 OK", headers + [("Content-Type", "application/pdf"),
                      ("Content-Disposition", f'inline; filename="{ref}-v{version}.pdf"')])
                receipt(db, ref, version, actor, "pdf")
                return [data]
            data = page(db, users, actor, ref, version).encode()
            start("200 OK", headers + [("Content-Type", "text/html; charset=utf-8")])
            return [data]
    except (ValueError, KeyError, OverflowError):
        start("409 Conflict", headers)
        return [b"Invalid or changed record. Return to My work and check the latest version."]


if __name__ == "__main__":
    if sys.argv[1:] == ["read"]:
        with closing(sqlite3.connect(f"file:{DB}?mode=ro", uri=True)) as db:
            db.row_factory = sqlite3.Row
            ref, version, actor, action = json.loads(input())
            if action == "inbox":
                rows = db.execute(
                    "SELECT ref,version,kind,state,assignee,subject,substr(body,1,400) AS details "
                    "FROM current WHERE (assignee=? AND state!='Closed') "
                    "OR (kind='Document' AND (author=? OR assignee=?)) ORDER BY created DESC, ref LIMIT 30",
                    (actor, actor, actor),
                )
                print(json.dumps([dict(r) for r in rows]))
                sys.exit(0)
            row = db.execute("SELECT * FROM current WHERE ref=?", (ref,)).fetchone()
            last = db.execute(
                "SELECT coalesce(max(id),0) FROM receipts WHERE ref=? AND version=? AND actor=? AND action=?",
                (ref, version, actor, action),
            ).fetchone()[0]
            print(json.dumps({"record": dict(row) if row else None, "receipt": last}))
    else:
        with closing(connect()):
            pass
        make_server("127.0.0.1", 8071, app).serve_forever()
