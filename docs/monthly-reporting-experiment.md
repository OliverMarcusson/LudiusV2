# Monthly reporting recovery experiment

The deterministic experiment exercises a three-day handoff with a restart between
the failed attempt and the resumed work. It persists document revisions, work-desk
history, mail delivery, and manager consumption in one temporary service state.

Run the focused experiment tests from the repository root.

```powershell
cargo test -p ludius --lib experiment --features chat,mail
```

The test checks that the manager request remains an open commitment after the
interruption, the reviewer sees document revision 1, the author closes revision 3
of the desk record after revising the draft, and the manager consumes exactly the
file revision that was sent. A retry of the send is skipped and does not create a
second delivery.
