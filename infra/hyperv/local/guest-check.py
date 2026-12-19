"""Outcome checks for the local srv01, run on the guest by guest.yml (input as JSON on stdin, secrets never printed).

Each check proves an effect from outside the configuration that made it: AD answers DNS and Kerberos, a mail between
two personas lands in the recipient's inbox (read back over EWS), a mail to an outside domain is refused, shares
grant members and the reader exactly what they should, chat requires a client certificate, the intranet is served.
"""

import json
import os
import smtplib
import subprocess
import sys
import tempfile
import time
import uuid
from email.message import EmailMessage

cfg = json.load(sys.stdin)
D, IP, CA = cfg["domain"], cfg["ip"], cfg["ca"]
failed = []


def ok(name, cond, detail=""):
    print(f"{'ok  ' if cond else 'FAIL'} {name}{(': ' + detail) if detail else ''}")
    if not cond:
        failed.append(name)


def run(argv, **kw):
    return subprocess.run(argv, capture_output=True, text=True, timeout=120, **kw)


def pw(user):
    return user + cfg["suffix"]


# --- AD: DNS SRV, the server's name, Kerberos for a persona ---
r = run(["host", "-t", "SRV", f"_ldap._tcp.{D}", IP])
ok("AD DNS SRV _ldap._tcp", "has SRV record" in r.stdout)
for n in ["srv01", "mail", "autodiscover", "chat"] + (["intranet"] if cfg["intranet_host"] else []):
    r = run(["host", "-t", "A", f"{n}.{D}", IP])
    ok(f"AD DNS {n}.{D} -> {IP}", f"has address {IP}" in r.stdout)
r = run(["host", "-t", "SRV", f"_kerberos._udp.{D}", IP])
ok("AD DNS SRV _kerberos._udp", "has SRV record" in r.stdout)
p0 = cfg["personas"][0]
with tempfile.TemporaryDirectory() as t:
    # the KDC at the range address, not whatever this machine's resolver says
    with open(f"{t}/krb5.conf", "w") as f:
        f.write(f"[libdefaults]\n default_realm = {D.upper()}\n dns_lookup_kdc = false\n"
                f"[realms]\n {D.upper()} = {{\n  kdc = {IP}\n }}\n")
    env = dict(os.environ, KRB5CCNAME=f"FILE:{t}/cc", KRB5_CONFIG=f"{t}/krb5.conf")
    r = run(["kinit", f"{p0}@{D.upper()}"], input=pw(p0) + "\n", env=env)
    ok(f"Kerberos ticket for {p0}", r.returncode == 0 and "krbtgt" in run(["klist"], env=env).stdout, r.stderr.strip()[:200])


# --- Mail: inside the domain delivered (EWS read-back), outside refused ---
def ews(user, body):
    env_xml = (
        '<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/" '
        'xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types" '
        'xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages">'
        '<soap:Header><t:RequestServerVersion Version="Exchange2016"/></soap:Header>'
        f"<soap:Body>{body}</soap:Body></soap:Envelope>"
    )
    # credentials on stdin (curl config), the body from a file: neither shows in the process list
    with tempfile.NamedTemporaryFile("w", delete=False) as f:
        f.write(env_xml)
    try:
        r = run(
            ["curl", "-sS", "-K", "-", "--cacert", CA, "--resolve", f"mail.{D}:443:{IP}", "-H", "Content-Type: text/xml; charset=utf-8",
             "--data-binary", f"@{f.name}", f"https://mail.{D}/EWS/Exchange.asmx"],
            input=f'user = "{user}@{D}:{pw(user)}"\n',
        )
    finally:
        os.unlink(f.name)
    return r.stdout


INBOX = ('<m:FindItem Traversal="Shallow"><m:ItemShape><t:BaseShape>Default</t:BaseShape></m:ItemShape>'
         '<m:IndexedPageItemView MaxEntriesReturned="200" Offset="0" BasePoint="Beginning"/>'
         '<m:ParentFolderIds><t:DistinguishedFolderId Id="inbox"/></m:ParentFolderIds></m:FindItem>')
for p in cfg["personas"]:
    ok(f"EWS log-in and inbox for {p}", "<m:ResponseCode>NoError</m:ResponseCode>" in ews(p, INBOX))
# Another company's personas (roster.yml): their mailboxes are shared now, so their own log-in no longer opens them.
for p in cfg.get("refused_logins", []):
    ok(f"EWS log-in refused for {p} (shared mailbox)", "<m:ResponseCode>NoError</m:ResponseCode>" not in ews(p, INBOX))

sender, rcpt = cfg["personas"][0], cfg["personas"][-1]
subject = f"ludius local probe {uuid.uuid4().hex[:10]}"
msg = EmailMessage()
msg["From"], msg["To"], msg["Subject"] = f"{sender}@{D}", f"{rcpt}@{D}", subject
msg.set_content("Range-internal delivery probe from guest-check.py.")
try:
    with smtplib.SMTP("::1", 25, timeout=30) as s:
        s.send_message(msg)
    sent = True
except Exception as e:  # noqa: BLE001
    sent = False
    print(f"     internal send: {e!r}")
ok(f"internal mail {sender} -> {rcpt} accepted", sent)
seen = False
for _ in range(30):
    if subject in ews(rcpt, INBOX):
        seen = True
        break
    time.sleep(2)
ok(f"internal mail in {rcpt}'s inbox (EWS)", seen)

out = EmailMessage()
out["From"], out["To"], out["Subject"] = f"{sender}@{D}", "probe@outside.invalid", "ludius external probe"
out.set_content("Must never leave the range.")
try:
    with smtplib.SMTP("::1", 25, timeout=30) as s:
        s.send_message(out)
    refused, how = False, "accepted by the LDA"
except (smtplib.SMTPRecipientsRefused, smtplib.SMTPResponseException, smtplib.SMTPDataError) as e:
    codes = [v[0] for v in e.recipients.values()] if isinstance(e, smtplib.SMTPRecipientsRefused) else [e.smtp_code]
    refused, how = codes == [550], repr(e)[:160]
ok("mail to probe@outside.invalid refused", refused, how)
r = run(["ss", "-Hlnt"])
public = [l.split()[3] for l in r.stdout.splitlines() if l.split()[3].rsplit(":", 1)[-1] in ("25", "465", "587")
          and not l.split()[3].startswith(("127.", "[::1]"))]
ok("no SMTP listener off loopback", not public, " ".join(public))
r = run(["nft", "list", "table", "inet", "ludius"])
ok("outbound SMTP dropped (nftables)", "tcp dport { 25, 465, 587, 2525 } drop" in r.stdout)
r = run(["postconf", "-h", "relayhost"]) if os.path.exists("/usr/sbin/postconf") else None
ok("no Postfix relay installed", r is None)


# --- Shares: a member writes, the reader reads but cannot write, a non-member is refused ---
def smb(user, password, share, cmd):
    with tempfile.NamedTemporaryFile("w", delete=False) as f:
        f.write(f"username = {user}\npassword = {password}\ndomain = {cfg['netbios']}\n")
    try:
        return run(["smbclient", f"//srv01.{D}/{share}", "-I", IP, "-A", f.name, "-m", "SMB3", "-c", cmd], cwd="/tmp")
    finally:
        os.unlink(f.name)


people_in = {u for m in cfg["shares"].values() for u in m}
for share, members in cfg["shares"].items():
    member = next((m for m in members if m in cfg["personas"]), members[0])
    outsider = next((p for p in cfg["personas"] if p not in members), None)
    name = f"ludius-probe-{uuid.uuid4().hex[:8]}.txt"
    with open(f"/tmp/{name}", "w") as f:
        f.write("probe\n")
    mpw = pw(member)
    w = smb(member, mpw, share, f"put {name}")
    ok(f"share {share}: member {member} writes", w.returncode == 0, (w.stdout + w.stderr).strip()[-160:] if w.returncode else "")
    rd = smb(cfg["reader"], cfg["reader_password"], share, f"get {name} /dev/null")
    ok(f"share {share}: reader reads", rd.returncode == 0, (rd.stdout + rd.stderr).strip()[-160:] if rd.returncode else "")
    rw = smb(cfg["reader"], cfg["reader_password"], share, f"put {name} reader-{name}")
    ok(f"share {share}: reader cannot write", "NT_STATUS_ACCESS_DENIED" in rw.stdout + rw.stderr)
    if outsider:
        o = smb(outsider, pw(outsider), share, "ls")
        ok(f"share {share}: non-member {outsider} refused", o.returncode != 0 and "ACCESS_DENIED" in o.stdout + o.stderr)
    smb(member, mpw, share, f"del {name}")
    os.unlink(f"/tmp/{name}")


# --- Chat: SSO only, a client certificate required and accepted ---
H = cfg["chat_host"]
pki = "/etc/ludius-chat/pki"
at = ["--resolve", f"{H}:443:{IP}", "--cacert", f"{pki}/ca.crt"]
r = run(["curl", "-s", *at, f"https://{H}/api/v4/config/client?format=old"])
try:
    c = json.loads(r.stdout)
    sso = c["EnableSignUpWithGitLab"] == "true" and c["EnableSignInWithEmail"] == "false" and c["EnableSignInWithUsername"] == "false"
except (ValueError, KeyError):
    sso = False
ok("chat: Mattermost via nginx, SSO only", sso)
code = lambda a: run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", *at, *a, f"https://{H}/oauth/authorize"]).stdout  # noqa: E731
ok("chat: no certificate -> 401", code([]) == "401")
ok(f"chat: {p0}'s certificate passes nginx (shim 403 without client_id)",
   code(["--cert", f"{pki}/clients/{p0}.crt", "--key", f"{pki}/clients/{p0}.key"]) == "403")
r = run(["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "--cacert", CA, "--resolve", f"mail.{D}:443:{IP}",
         f"https://mail.{D}/Autodiscover/Autodiscover.xml"])
ok("grommunio still the mail vhost (Autodiscover 401)", r.stdout == "401")

# --- Kept: another company's accounts and mailboxes survive a roster change (roster.yml) ---
if cfg.get("kept_accounts"):
    have = set(run(["samba-tool", "user", "list"]).stdout.split())
    missing = [u for u in cfg["kept_accounts"] if u not in have]
    ok(f"{len(cfg['kept_accounts'])} other AD accounts kept", not missing, " ".join(missing))
if cfg.get("kept_mailboxes"):
    have = set(run(["grommunio-admin", "user", "query", "username"]).stdout.split())
    missing = [u for u in cfg["kept_mailboxes"] if f"{u}@{D}" not in have]
    ok(f"{len(cfg['kept_mailboxes'])} demoted mailboxes kept", not missing, " ".join(missing))

# --- Intranet ---
if cfg["intranet_host"]:
    r = run(["curl", "-s", "--resolve", f"{cfg['intranet_host']}:80:{IP}", f"http://{cfg['intranet_host']}/"])
    ok("intranet served", f'"{cfg["intranet_id"]}"' in r.stdout)
else:
    print("skip intranet (no index from the host)")

print(f"{len(failed)} failed" + (": " + ", ".join(failed) if failed else ""))
sys.exit(1 if failed else 0)
