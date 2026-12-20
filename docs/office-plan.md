---
title: Ludius V2 office and infrastructure plan
description: The full office and range roadmap, with ten implementation priorities and their acceptance checks.
accent: blue
updated: 2026-12-21
---
# Office work that carries over to tomorrow

A colleague opens a request, another revises the supporting document, and the requester reviews the result the next day. Each person sees the same reference and revision. The run report shows which actions succeeded and which artifacts survived.

**Current scope · ten implementation priorities.** The four waves below are in progress. The wider roadmap follows the release checks. Its proposals have no assigned delivery dates. Desktop work and service integration can proceed in parallel. Live admission is a separate milestone for each task.

## Implementation update · 21 December

| Work | Current evidence | Remaining check |
| --- | --- | --- |
| Office skills and search | Forwarding, CC, reply all, mail search, Excel totals, sorting, filtering and Explorer search each passed on a desktop. Outlook now looks up new recipients by name in the Global Address List. Replies keep Outlook’s recipients. | Repeat across variants from restored checkpoints. Mail search currently needs an unread message. |
| Shared work | Two personas submitted, answered and closed a document and a ticket in Edge. Server history confirmed all three revisions of each record. | Repeat the handoffs across simulated days. |
| Printing | The desk recorded a PDF read and a print receipt for the same document revision. CUPS confirmed the virtual print job completed. | Repeat from a clean checkpoint. |
| Forensics | Daybook reads dated summaries from the analysis command. Local tests cover missing evidence and reject repeated day logs. | Collect real exports and a verified human baseline for comparison. |

All twelve proposals passed at least once. Across 33 development runs, including fixture setup and existing mail tasks, 23 completed, nine were abandoned and one had an unknown outcome. The twelve proposals remain outside routine scheduling until they pass the reliability checks. The portal stores text revisions. Native Office file versioning remains on the wider roadmap.

## Wave 1 · Everyday Office skills

| Item | Deliverable | Evidence required |
| --- | --- | --- |
| 1 · Outlook | Forward an existing message, add CC and reply to all eligible participants. | Match the new sent message, its content and the full internal recipient set. Stop on ambiguous or reserved recipients. |
| 2 · Excel | Calculate totals, sort a table and filter rows. | Reopen the saved workbook independently and check the formula, row order and filter state against the original. |
| 3 · Search | Find historical mail and files by name or subject. | Identify the intended older item and distinguish opening it from displaying a result list. |

## Wave 2 · Shared records

Start with stable identifiers and version checks. Build the two services on the same records so a ticket can point to the exact document a colleague reviewed.

| Item | Deliverable | Evidence required |
| --- | --- | --- |
| 4 · Document history | Preserve a stable reference, authorship, timestamps and earlier versions. | Two edits survive a restart and an outdated edit cannot overwrite newer work. |
| 6 · Business objects | Give work a shared reference, owner, state and assignee. | A second persona sees the same data. Unknown recipients and invalid transitions fail. |
| 8 · Ticketing | Submit a request, assign it to a colleague, resolve it and close it. | The history names each actor and preserves the request and resolution. |
| 9 · Document portal | Browse, review and revise documents inside the range. | Retrieve the selected revision and verify that earlier revisions remain readable. |

## Wave 3 · Work across days

**5 · PDF reading and network printing.** Open a specific revision in the browser, check its contents and send it to a range-only print queue. Record viewing and queue acceptance separately. A queued job proves submission only.

**7 · Multi-persona workflows.** Carry a service request and document review through assignment, response and closure. Test a delayed response, a restart and a duplicate submission. A failed step must leave the next person with an accurate work list.

## Wave 4 · Forensic evaluation

**10 · Run reports.** Connect the existing offline analysis to the operator's run records. Report artifact coverage and volume per persona, scenario survival and changes since an earlier run. Missing exports or a missing human baseline must remain explicit. Compare against a human baseline only when one is available.

## Release checks

- Validate plan inputs, allowed resources and irreversible effects before starting.
- Bound each task and give it a safe way to stop.
- Require fresh evidence outside the UI for each reported outcome.
- Exercise every new task on a range VM with a compressed clock, escalation disabled and a decision cap.
- Keep unverified tasks out of routine scheduling. Record failures separately from unavailable evidence.

## Wider roadmap · proposed work

The priorities below describe what to build after the first ten. They are recommendations. A capability listed here may already have a partial implementation. Check the backlog and reuse existing components before scheduling it.

### Office applications

| Area | Next skills | Example of success |
| --- | --- | --- |
| Excel · analysis | Averages, percentages, calculated columns, conditional formatting, tables | Finance flags over-budget rows and the workbook retains the formulas. |
| Excel · reporting | Multiple worksheets, pivot tables, charts and consolidation | The summary reconciles with two source sheets and the chart uses the updated range. |
| Outlook · triage | Save and reopen drafts, flags, categories and reminders | A draft survives a restart and is sent only once after review. |
| Outlook · coordination | Multiple recipients, address book lookup and shared inboxes | One department member handles a request and the others see the change. |
| Outlook · calendar | Reschedule, cancel and repeat meetings | Attendees see an updated occurrence with no duplicate meeting. |
| Word · review | Track changes, accept or reject edits, resolve comments | A reviewer can trace an edit from suggestion to the final copy. |
| Word · layout | Tables, images, headers, footers and styles | An exported report retains its heading hierarchy and page furniture. |
| PowerPoint · maintenance | Edit an existing deck, reorder slides and update figures | Last month's deck becomes this month's briefing while unchanged slides stay intact. |
| PowerPoint · presenting | Charts, images, speaker notes and slideshow mode | A presenter opens the right version and can refer to the notes. |
| Explorer | Recent documents, shortcuts, folders, view changes and shared drives | A colleague finds a shared document from a shortcut after signing in again. |
| Edge | Multiple tabs, bookmarks, history and return visits | A persona returns to an earlier policy while filling in a form. |
| Mattermost | Threads, reactions, mentions and channel searches | A colleague answers an older question in the correct thread. |
| Windows | Screenshots, clipboard transfers, print preview and calculations | A user copies a calculated value into an expense claim. |

### Additional applications

Start with applications that serve several departments. Install specialist tools only on the relevant persona images.

| Application | First useful task | Dependency |
| --- | --- | --- |
| PDF reader | Search, highlight, annotate and print an existing PDF | A known original and a writable review copy |
| Calculator | Check mileage and expense totals | Regional number formats and a known expected result |
| Snipping Tool | Capture a support issue and attach the image | A range-only window and an approved ticket |
| Paint | Crop and annotate the screenshot | A copy of the original capture |
| OneNote | Record minutes, collect research and organize project notes | Persistent notebooks with named owners |
| 7-Zip | Package a project handoff and extract a received archive | Shared path and archive safety checks |
| Visio or equivalent | Update a process or floor diagram | A technical persona and an editable diagram |

### Business workflows

Each row describes a separate scenario. A later stage reads the earlier verified result. An unanswered request remains pending until it expires or a colleague responds.

| Process | Handoff and completion |
| --- | --- |
| Expenses | Employee checks rates, calculates mileage and submits receipts. A manager approves or returns the claim for correction. |
| Monthly reporting | Department leads submit spreadsheets. Finance consolidates them, updates the deck and distributes the report. |
| Document review | An author requests comments. A colleague suggests changes, the author revises and publishes the agreed PDF. |
| Meetings | An organizer schedules a meeting and distributes an agenda. An attendee sends minutes and follows up on actions. |
| Onboarding | HR requests an account and equipment. IT records allocation and the manager sends a welcome message. |
| Procurement | A buyer compares internal supplier quotes, obtains approval and issues a simulated purchase order. |
| IT support | A requester provides a screenshot. A technician records a resolution and the requester confirms the fix. |
| Project delivery | A lead assigns a draft, a reviewer approves it and the owner publishes and archives the final copy. |
| Invoice processing | Finance receives an invoice, reconciles the order and records an approved simulated payment. |
| Leave | An employee checks entitlement and requests leave. Approval updates the calendar and cover arrangements. |

### Shared company services

| Service | First release | Follow-up |
| --- | --- | --- |
| Service desk | Assigned tickets and resolution history | Facilities requests, attachments, queues and response targets |
| Document management | Library, revisions, reviews and PDF access | Office files, team permissions, checkout and restoration |
| Business application | Orders and expenses with consistent references | Customer, supplier, invoice, asset and inventory relationships |
| HR portal | Leave balances and requests | Expenses, employee directory and onboarding |
| Network printing | Isolated virtual printer and job receipts | Department queues, cancelled jobs and printer availability |
| Internal wiki | Searchable procedures with owners | Revision history and links from tickets |
| Shared mailboxes | Finance, HR and support queues | Delegation, assignment and shared drafts |
| File synchronization | Local copies and server versions | Offline edits, reconnects and conflict resolution |
| Internal certificates | Trusted HTTPS for range services | Renewal tests across simulated clock changes |
| Software distribution | Approved application packages | Staged updates and rollback tests |
| Source control | Internal repositories for engineering | Reviews, issue references and release notes |
| Conferencing | Meeting attendance and presence | Group calls and invited participant checks |

### Company memory and desktop continuity

1. **Document history.** Follow a document through a rename, move, copy, email attachment and shared drive. Keep location, recipients, project, approval status and links to source documents. Distinguish a copy from a new version.
2. **Business records.** Reuse customer, supplier, project, employee and asset identifiers. Carry amounts, due dates and order lines through invoices and expenses. Check totals at each handoff.
3. **Persistent desktops.** Restore open applications, tabs, pinned folders, recent files, desktop items and drafts. Resume interrupted work the next morning. Handle an occasional crash or a colleague holding a file lock.
4. **Organization.** Model leave, sickness, out-of-office replies, temporary delegates, starters and departures. Vary workload by time zone, recurring meeting, department deadline, quarter end and season.
5. **Localization.** Support Unicode keyboard input, Swedish and other European names, regional currencies and dates, different keyboard layouts, translated Office controls and multilingual correspondence.

### Everyday behaviour

Use short activities between longer assignments. A read, a preview and a modification need different evidence.

- **Finding information.** Browse a network folder, look up a colleague, find a misplaced file, read an old message or check tomorrow's calendar.
- **Reading without changing anything.** Open a document, preview an attachment, check a calculation or close a mistakenly opened spreadsheet.
- **Working in stages.** Save a draft, leave work for lunch, resume it, correct a typo after saving or return to an earlier browser tab.
- **Recovering from mistakes.** Recognize a duplicate download, preserve both copies until the owner decides, or reopen a document after an application crash.

### Range operations and evaluation

| Priority | Improvement | How to verify it |
| --- | --- | --- |
| High | Coordinated checkpoints for dependent services | Restore a desktop and its services together and verify the same record revisions. |
| High | Post-restore health checks | Confirm directory, mail, chat, shares and the observer from a persona desktop. |
| High | Clock compatibility per service | Exercise a compressed day, then verify calendar times, certificates and scheduled jobs. |
| High | Storage and log retention forecasts | Estimate remaining capacity and warn before scenario evidence rolls over. |
| High | Automated artifact collection | Attach dated exports to the correct run and distinguish incomplete collection from empty results. |
| High | Human baseline and regression reports | Record consenting lab sessions, compare comparable runs and report changes in coverage and repeated activity. |
| Medium | Golden-image regression suite | Run representative workflows before promoting a new image. |
| Medium | Office compatibility matrix | Report results by Office build, language, image and task variant. |
| Medium | End-to-end service monitoring | Detect a desktop that cannot reach a service even when the server itself is healthy. |

### What to schedule next

After the first ten, prioritize full Office document round-trips, calendar changes and shared mailboxes. These unlock monthly reporting, meeting follow-up and departmental queues. Schedule localization before expanding to multilingual teams. Use the evaluation report to choose the next application or workflow based on gaps observed in real runs.
