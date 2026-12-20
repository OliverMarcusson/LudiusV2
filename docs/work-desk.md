# Office proposals and work desk

The [roadmap](office-plan.md) separates the first ten priorities from later ideas. The twelve new task templates live in `data/templates/proposed/`. Routine planning and canaries do not read this folder. To test a proposal use the existing single-task runner with an explicit instance. A task that passes local tests still needs live admission before moving to the catalog.

## Range services

The built Debian chat role and the combined Hyper-V server install the Python work desk, ReportLab and a CUPS virtual printer. The company intranet links to the desk on the chat host under `/desk/`. nginx verifies the desktop's client certificate and supplies the account. The application listens only on loopback. It uses the chat roster and a separate SQLite database at `/var/lib/workdesk/history.db`. Include that state in the server checkpoint. Use one company per desk. Do not mix rosters in the database or use it for scenario material. The desk is a shared library, with read access for all users on that service.

Enable controller reads with `LUDIUS_DESK=1` and the built chat host's existing SSH configuration. The controller reads the current record and receipt counters through the read-only command on the server. Desktop changes still require Edge. An adopted Mattermost server alone cannot provide this extension. Existing installations need provisioning before the new templates can run. Install packages during the normal image build phase, never by opening a sealed range.

### Acceptance run

Use a disposable checkpoint, a compressed clock, escalation disabled and a decision cap. Keep a separate log for each persona. Supply the actual internal addresses and roster names. Use fresh references for each run.

1. Run `edge_desk_create` as the author. Supply `kind` (Document, Ticket, Order or Expense), `reference` (for example DOC-201), `subject`, `details`, `to` and `to_name`. Confirm the server reports version 1, Submitted, assigned to the reviewer.
2. On the next day run `edge_desk_update` as the reviewer with the same reference, version 1, action Respond and revised details. Confirm version 2, Responded, assigned back to the author. Repeating version 1 must stop before another change.
3. Run `edge_desk_pdf` and `edge_desk_print` for the current Document reference and version 2. Require a fresh PDF request and visible rendered page for reading. For printing require a new receipt carrying the dedicated OfficePDF queue job ID. Queue acceptance does not prove a completed print. Never retry an uncertain print without checking the queue.
4. As the author run `edge_desk_update` with version 2, action Close record and the final text. Confirm version 3 and Closed, then reopen the earlier versions in the portal. Repeat the handoff for a ticket. The optional related document field on the web form takes an exact reference/version such as DOC-201/2.
5. Exercise the other eight proposals against internal fixtures. Use an older unread message for mail search and an owned Office file untouched for at least three days for Explorer. For Excel use a rectangular table with unique headers, integer data for totals, unsorted rows for sorting and at least two values for filtering. Check the saved workbook independently. Inspect sent recipients and message content for forwarding, CC and reply all.

The first version manages text revisions in the portal. It does not import DOCX version history or track arbitrary desktop moves. The virtual printer receives server-rendered PDFs via the authenticated portal. It does not add a Windows printer to desktops.

## Daybook evidence

After collecting a dated Plaso export, publish the report from the repository root. Replace the sample paths and date with the matching run.

```powershell
uv run --project analysis --locked ludius-analysis daybook --runs runs --date 2026-12-18 --timeline after.csv --before before.csv --manifest scenario.json
```

Use one complete log per persona under `runs/days/YYYY-MM-DD-user.jsonl`. Supply only timelines from the same run. The command rejects concatenated days. Add `--previous runs/forensics/2026-12-17/summary.json` for coverage changes. Repeat `--human` with comparison logs and use `--verified-human-baseline` only with verified human recordings. Without a manifest survival remains unknown. A failed survival check publishes the report and returns status 1.

The full report stays under `runs/forensics/YYYY-MM-DD/report.json`. Daybook reads the compact summary only when the persona and day start match the log. Collection and publishing are operator-triggered. No human recordings are bundled.
