# Adaptive persona days

The normal day uses the saved plan. Enable **Adaptive planning** in the run controls or set `LUDIUS_CONTINUOUS=1` on the day client and worker to let the persona revise the remaining plan before each regular slot. A running workflow keeps its initial mode. This is slot-based planning, so new mail does not start a separate worker or interrupt an arbitrary click.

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

## Measurement

Follow the [Hyper-V instructions](../infra/hyperv/local/README.md) to create a company and run the benchmark. Each date gets its own worker logs, usage records, metrics and summary. Compare completed work, abandonment, task latency, decision latency and provider requests. Report missing prices separately. Step costs overlap provider usage.

Realism needs a separate review of the messages and outcomes. Check whether each follow-up addresses an actual need, whether it repeats a recent question, and whether the recipient can answer. A higher number of messages or revisions alone does not establish realism. For a controlled comparison, hold display settings, mailbox access and starting state constant and repeat across several matched plans.
