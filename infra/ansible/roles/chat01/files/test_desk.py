import io
import subprocess
from urllib.parse import urlencode
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import desk


class WorkDesk(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "desk.db"
        self.db = desk.connect(self.path)
        self.addCleanup(lambda: self.db.close())
        self.users = ["alice", "bob", "eve"]

    def submit(self, actor="alice", **kwargs):
        data = dict(ref="DOC-201", version=0, kind="Document", subject="Budget <draft>",
                    body="Quarterly totals", assignee="bob")
        desk.change(self.db, self.users, actor, data | kwargs)

    def test_web_handoff_and_pdf_receipt(self):
        def request(user, fields=None, query="", origin="same-origin"):
            payload = urlencode(fields or {}).encode()
            env = {"HTTP_X_REMOTE_USER": user, "PATH_INFO": "/desk/", "QUERY_STRING": query,
                   "REQUEST_METHOD": "POST" if fields else "GET", "HTTP_SEC_FETCH_SITE": origin,
                   "CONTENT_LENGTH": str(len(payload)), "wsgi.input": io.BytesIO(payload)}
            status = []
            with patch.object(desk, "connect", lambda: original(self.path)), patch.object(
                    Path, "read_text", return_value='{"alice": {}, "bob": {}}'):
                data = desk.app(env, lambda s, h: status.append(s[:3]))
            return status[0], b"".join(data)

        original = desk.connect
        fields = dict(ref="DOC-201", version=0, kind="Document", subject="Budget",
                      body="Quarterly totals", assignee="bob")
        self.assertEqual(request("guest")[0], "403")
        self.assertEqual(request("alice", fields, origin="cross-site")[0], "409")
        self.assertEqual(request("alice", fields)[0], "303")
        self.assertEqual(request("alice", fields)[0], "409")
        self.assertIn(b"Respond", request("bob", query="ref=DOC-201")[1])
        self.assertEqual(request("bob", dict(ref="DOC-201", version=1, body="Updated"))[0], "303")
        self.assertIn(b"Close record", request("alice", query="ref=DOC-201")[1])
        pdf = request("alice", query="ref=DOC-201&version=1&pdf=1")
        self.assertTrue(pdf[1].startswith(b"%PDF-"))
        r = self.db.execute("SELECT actor,version,action FROM receipts").fetchone()
        self.assertEqual(tuple(r), ("alice", 1, "pdf"))

    def test_handoff_after_restart(self):
        self.submit()
        self.assertIn("Budget &lt;draft&gt;", desk.page(self.db, self.users, "bob"))
        self.db.close()
        self.db = desk.connect(self.path)
        for actor, version in (("eve", 1), ("alice", 1), ("bob", 0), ("bob", 2)):
            with self.assertRaises(ValueError):
                self.submit(actor, version=version)
        self.submit("bob", version=1, body="Updated totals")
        self.submit(version=2, body="Approved")
        with self.assertRaises(KeyError):
            self.submit("bob", version=3)
        rows = self.db.execute("SELECT author,state FROM history ORDER BY version")
        self.assertEqual(list(map(tuple, rows)), [("alice","Submitted"), ("bob","Responded"),
                                                   ("alice","Closed")])
        self.assertIn("Quarterly totals", desk.page(self.db, self.users, "bob", "DOC-201", 1))
        self.assertNotIn("Updated totals", desk.page(self.db, self.users, "bob", "DOC-201", 1))

    def test_linked_requests_and_membership(self):
        for invalid in [dict(assignee="ghost"), dict(ref="../file"), dict(related="DOC-201/1"),
                        dict(assignee="alice"), dict(kind="Invalid")]:
            with self.assertRaises(ValueError):
                self.submit(**invalid)
        self.submit()
        for kind in ("Ticket", "Order", "Expense"):
            ref = kind[:2].upper() + "-101"
            self.submit(kind=kind, ref=ref, related="DOC-201/1")
            self.submit("bob", ref=ref, version=1, body="Done")
            self.submit(ref=ref, version=2, body="Accepted")
            self.assertIn("Document DOC-201 v1", desk.page(self.db, self.users, "bob", ref))

    @patch("subprocess.run")
    def test_pdf_and_spooler(self, run):
        self.submit()
        run.side_effect = [
            subprocess.CompletedProcess([], 0, stdout=b"device for OfficePDF: cups-pdf:/"),
            subprocess.CompletedProcess([], 0, stdout=b"request id is OfficePDF-108 (1 file)"),
        ]
        desk.print_pdf(self.db, "DOC-201", 1, "alice")
        self.assertTrue(run.call_args.kwargs["input"].startswith(b"%PDF-"))
        run.side_effect = [subprocess.CompletedProcess([], 0, stdout=b"device for OfficePDF: other")]
        with self.assertRaises(ValueError):
            desk.print_pdf(self.db, "DOC-201", 1, "alice")
        run.side_effect = subprocess.TimeoutExpired("lp", 10)
        with self.assertRaises(subprocess.TimeoutExpired):
            desk.print_pdf(self.db, "DOC-201", 1, "alice")
        rows = self.db.execute("SELECT job FROM receipts").fetchall()
        self.assertEqual([r[0] for r in rows], ["OfficePDF-108"])
        with self.assertRaises(ValueError):
            desk.document(self.db, "DOC-201", 4)


if __name__ == "__main__":
    unittest.main()
