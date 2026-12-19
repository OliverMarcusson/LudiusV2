# Adaptive persona days

New console runs enable **Adaptive planning** by default. Personas can revise the remaining plan before each regular slot. Turn it off to follow the saved plan. Standalone CLI runs use the saved plan unless you set `LUDIUS_CONTINUOUS=1` on the day client and worker. A running workflow keeps its initial mode. This is slot-based planning, so new mail does not start a separate worker or interrupt an arbitrary click.

New schedules capture this setting when created. Legacy schedules without a setting use the worker default. In realtime mode, adaptive days can check incoming work halfway through a gap of at least 30 minutes, up to six times a day. Checks run between tasks, skip the wait leading into a break and consume the same reaction budgets as ordinary slots. Compressed days use slot checks only.

## Remembering requests and contacts

Manager requests use explicit priority and deadline phrases in the subject and unquoted text. Relative dates refer to the logical send day. Date-only deadlines and end of day mean 17:00. An unrelated date in the message does not create a deadline.

The planner reads today and the previous ten days of verified sends to estimate relationship strength and reuse the last successful contact channel. It can revisit the latest emailed question to a colleague after two days. A later contact, a matching reply observed in the inbox or an already planned follow-up suppresses another reminder. The inbox is a limited view and replies can change subject, so the writer must avoid asserting that a colleague never answered. Missing history or unreadable inbox data disables follow-ups.

## How a revision works

1. Read the commitment journal, current inbox, unread direct chat, reporting lines, team membership and recent verified sends. Missing observations stay unknown. In a compressed day, use the actual start time to identify new messages.
2. Remove work already settled, respect suspensions and prioritize urgent commitments. A new message can bring forward planned contact with its sender. Started slots, breaks and interrupts remain fixed.
3. When time permits, send a status update for urgent work or ask a close colleague for something needed. Code fixes the time, template and recipient. The model drafts text, which goes through plan validation. Set `LUDIUS_SOCIAL=0` to suppress discretionary colleague questions.
4. Save the remaining items, changes, reasons and observation availability in an `agenda_revision` event. A retry of that revision reads the recorded decision. An insertion is evidence of a changed plan. Use the subsequent task outcome to establish whether it succeeded.

Each person has at most 16 revisions, three insertions and two self-initiated items per day. Only the first initiative can be a discretionary question. Each revision permits two moves. Existing policy and call limits still apply.

## Incoming chat and linked work

Direct questions can trigger replies even with `LUDIUS_SOCIAL=0`. Chat looks up the sender by account and checks the full display name, including accents. Look for `chat_notification`, `chat_read_check`, then `reaction_plan`. A read receipt does not prove a response. Any validation rejection cancels the proposed batch. A completed direct message requires a separate server check.

The planner limits optional questions to one per available colleague and waits for a new turn after a verified question. A turn is a pacing signal. It cannot establish that every request was resolved.

When several DMs arrive together, the writer reports coverage for each post in order. At a quiet slot the persona can review one conversation per day, using confirmed reads from today and the previous ten days. Only messages still visible in the recent server conversation qualify. The writer considers up to three missed posts together, including later answers, and can send one short reply to that sender. It cannot rerun historical tasks. An independent check rejects unsupported claims or repeated answers. A review attempt is recorded before typing to avoid duplicate sends after interruption. Check the result separately. Uncertain attempts require inspection.

An eligible intranet download can use a second normal work slot to file the document or import a CSV. The two items share an objective. Plan loading derives the dependency from the exact file path. If the earlier task lacks a verified outcome, the dependent task is skipped. Existing files are still protected.

## Measurement

Follow the [Hyper-V instructions](../infra/hyperv/local/README.md) to create a company and run the benchmark. Each date gets its own worker logs, usage records, metrics and summary. Compare completed work, abandonment, task latency, decision latency and provider requests. Report missing prices separately. Step costs overlap provider usage.

Realism needs a separate review of the messages and outcomes. Check whether each follow-up addresses an actual need, whether it repeats a recent question, and whether the recipient can answer. A higher number of messages or revisions alone does not establish realism. For a controlled comparison, hold display settings, mailbox access and starting state constant and repeat across several matched plans.

Daybook compares verified work against completed days in the preceding ten calendar days. It shows repeated task types, repeated message text after case and whitespace normalization, question marks and time cues. These are review aids. It also shows recorded agenda reasons, blocked responses, contact history and objective outcomes. Benchmark medians and reported costs cover the roster. Missing samples and unavailable prices stay unknown.

For a matched replay, keep the same slots, active roster, request caps and application settings. Use a fresh logical date and unique output names. Record starting unread counts and check the remaining cumulative request budget. Report scheduled outcomes separately from reactions and exclude interrupted runs from completion comparisons.
