# Adaptive persona days

The normal day uses the saved plan. Set `LUDIUS_CONTINUOUS=1` on the day client and worker to let the persona revise the remaining plan before each regular slot. A running workflow keeps its initial mode. This is slot-based planning, so new mail does not start a separate worker or interrupt an arbitrary click.

## How a revision works

1. Read the commitment journal, current inbox, unread direct chat, reporting lines, team membership and recent verified sends. Missing observations stay unknown. In a compressed day, use the actual start time to identify new messages.
2. Remove work already settled, respect suspensions and prioritize urgent commitments. A new message can bring forward planned contact with its sender. Started slots, breaks and interrupts remain fixed.
3. When time permits, send a status update for urgent work or ask a close colleague for something needed. Code fixes the time, template and recipient. The model drafts text, which goes through plan validation. Set `LUDIUS_SOCIAL=0` to suppress discretionary colleague questions.
4. Save the remaining items, changes, reasons and observation availability in an `agenda_revision` event. A retry of that revision reads the recorded decision. An insertion is evidence of a changed plan. Use the subsequent task outcome to establish whether it succeeded.

Each person has at most 16 revisions, three insertions and two self-initiated items per day. Only the first initiative can be a discretionary question. Each revision permits two moves. Existing policy and call limits still apply.

## Measurement

Follow the [Hyper-V instructions](../infra/hyperv/local/README.md) to create a company and run the benchmark. Each date gets its own worker logs, usage records, metrics and summary. Compare completed work, abandonment, task latency, decision latency and provider requests. Report missing prices separately. Step costs overlap provider usage.

Realism needs a separate review of the messages and outcomes. Check whether each follow-up addresses an actual need, whether it repeats a recent question, and whether the recipient can answer. A higher number of messages or revisions alone does not establish realism. For a controlled comparison, hold display settings, mailbox access and starting state constant and repeat across several matched plans.
