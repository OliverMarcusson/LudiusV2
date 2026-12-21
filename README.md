# Ludius V2

Background user activity (noise) for Windows VMs in DFIR training ranges. See [the system specification](Ludius%20–%20System%20Specification.md).

Built on Proxmox. An LLM planner (via OpenRouter, default `deepseek/deepseek-v4.1-flash-1214`) writes a company narrative and each persona's day plan, including all content. A day runner plays the plan through the hypervisor's virtual keyboard and mouse. The guest reads the screen through UI Automation, and a Decisions model (via OpenRouter `/api/v1/decisions`, default `liquid/d1.3`) chooses one action per step.

## Layout

| Path | What |
| --- | --- |
| `proto/` | gRPC schemas: observation (guest channel) and host agent API |
| `crates/ludius-observer/` | Rust observer (`uiprobe.exe`): UIA3 snapshots, element table, hints, stable ids, cap, settle (UIA events + DXGI dirty rects), vsock or Hyper-V socket server. Read-only; writes nothing to disk |
| `crates/ludius-host-agent/` | Rust host agent (Proxmox): gRPC on `127.0.0.1:7451`, QMP keyboard/mouse, RFB/VNC console frames, vsock observer relay, VM lifecycle; runs as the compose service `host-agent` (`infra/box/`) |
| `crates/ludius-console/` | Operator console: serves `web/console/dist` and the read-only console API on `127.0.0.1:7452` |
| `crates/ludius/` | Rust `ludius` binary: planner (narrative, day plans, content, near-duplicate check, manager requests, weekly revision), day runner & durable Temporal workflows, Decisions client, options, policy, completion checks, step loop, session hygiene, unlock, failure ladder, ground truth and instructor timeline, range supervisor & warp, `ludius setup` (new and existing ranges), metrics, store, CLI |
| `crates/ludius-mail/`, `ludius-chat/`, `ludius-intranet/`, `ludius-share/`, `ludius-proto/` | Exchange (EWS) and IMAP/SMTP mail backends, Mattermost chat client, intranet checker, SMB share client, shared protobuf bindings |
| `data/` | Templates (Outlook, Word, Excel, PowerPoint, Notepad, WordPad, Explorer, Edge, Mattermost chat, PowerShell), personas, intranet pages and downloads, capabilities, hand-written task instances |
| `web/console/` | Operator console UI (React, shadcn/ui, Vite), served by `ludius-console` |
| `fixtures/` | Recorded snapshots + console frames + expected choices for offline replay |
| `infra/` | Packer + Ansible provisioning for Proxmox (`packer/`, `ansible/`), compose stack (`compose/`, `box/`), Tailscale/Caddy console exposure (`console/`), and the [local Hyper-V lab](infra/hyperv/local/README.md) |
| `guest/` | Test fixture apps (`drawnapp/`, `javaapp/`) |

## Setup

The range runs on a Proxmox box: [docs/proxmox-bringup.md](docs/proxmox-bringup.md), [docs/range-operations.md](docs/range-operations.md), and [infra/README.md](infra/README.md). Add `OPENROUTER_API_KEY=...` (or `OPENROUTER_KEY_FILE`) to `.env`. For a Windows host with one server and three desktops, see the [local Hyper-V lab](infra/hyperv/local/README.md).

## Run

```bash
cargo build --release -p ludius --bin ludius      # reads .env and data/ from the checkout
ludius observe                                     # print the current element table
ludius run data/instances/q3-call-notes.yaml --restore clean [--variant N] [--clock realtime]
ludius canary [APP...]                             # one task per app as a smoke test

ludius plan narrative --date 2026-10-26            # once per range -> runs/world/narrative.yaml
ludius plan day --persona aberg --date 2026-10-27  # per persona and day -> runs/plans/<date>-<user>.yaml
ludius day runs/plans/2026-10-27-aberg.yaml [--clock realtime|compressed]
ludius range warp --start 2026-11-02 --days 2      # multi-day simulated range run
ludius setup plan infra/range.example.toml         # inspect a new or existing range setup plan
ludius timeline runs/days/*.jsonl --out runs/timeline.csv
```

`ludius` with no arguments prints every command (range supervisor, warp, schedules, setup, mail/chat/intranet checks, metrics, store).

Each run writes a ground-truth JSONL file to `runs/` (gitignored); days go to `runs/days/`, and the planner reads them back as world state.

## Operator console

A view-only web UI with live desktop feeds (up to 15 fps) of every range VM; a tile opens a larger focus view. Frames are captured on the Proxmox host via `ludius-host-agent`'s RFB (VNC) client over a QMP-added Unix socket (nothing runs in the guest for this), scaled and JPEG-encoded per requested width, and fanned out by `ludius-console` over WebSockets with one shared capture loop per `(VM, width)`.

```bash
cd web/console && bun install --frozen-lockfile && bun run build   # ludius-console serves web/console/dist
CONSOLE_ROOT=web/console/dist LUDIUS_RUNS=runs LUDIUS_DATA=data cargo run -p ludius-console   # http://127.0.0.1:7452
cd web/console && bun run dev                                       # dev server, proxies /api to 127.0.0.1:7452
```

`ludius-console` listens on `CONSOLE_LISTEN` (default `127.0.0.1:7452`) with read-only access to the range: it cannot send input or change VM state. Only VMs whose names match `CONSOLE_INCLUDE` (default `^ludius-`) are listed or served. WebSocket streams and write routes check `Origin` against `CONSOLE_ALLOWED_ORIGINS` (semicolon- or comma-separated exact origins), and every request checks `Host` against `CONSOLE_ALLOWED_HOSTS` (default `127.0.0.1;localhost`) against DNS rebinding. It has no built-in authentication, so keep it on loopback or behind an authenticated reverse proxy ([infra/console/README.md](infra/console/README.md)).

The console includes **Overview** (desktop feeds, offline personas, interaction popups and latest recorded day), **Status** (warp/ops progress and persona state), **Company** (narrative, projects, calendar and reporting relationships), **People** (persona styles, hours and pacing), and **Daybook** (planned items beside recorded outcomes, abandonment reasons and controller checks). Date/person links are shareable. Daybook uses the latest run in an append-only day log; the full record retains earlier attempts. Verified connections come from the recent interaction feed, not from planned handoffs.

`LUDIUS_RUNS` (default `/var/lib/ludius/runs`) selects the controller's runs directory; `LUDIUS_DATA` (default `/etc/ludius/data`) selects templates and personas (`LUDIUS_PERSONAS` overrides `<LUDIUS_DATA>/personas`). The GET routes `/api/console`, `/api/run`, `/api/templates`, and `/api/daybook/{YYYY-MM-DD}/{user}` read bounded files (files over 16 MiB are refused) and expose selected display fields only; missing or unreadable records stay unavailable rather than appearing empty.

Portraits and the company logo are stored outside the UI bundle in `CONSOLE_PORTRAITS` (default `<LUDIUS_RUNS>/portraits`). Configure `OPENROUTER_API_KEY` or `OPENROUTER_KEY_FILE` in the console environment (the key stays server-side). `GET /api/portraits` lists saved images and logo; `POST /api/portraits/{user}` generates a portrait (`qwen/qwen-image-2.1-turbo`) and `POST /api/logo` generates a company logo (`openai/gpt-image-2.6-flare`); `?replace=true` explicitly regenerates one. Only accounts in the persona/company data are accepted, one generation runs at a time, and failed generation keeps the existing image. POST requires JSON and an allowed `Origin`. Portraits never enter the guest VMs and are separate from controller request counters. The appearance toggle remembers light/dark mode in the browser.

The header also shows two OpenRouter counters, **Decision calls** (Decisions API) and **LLM calls** (chat completions), read from `<LUDIUS_RUNS>/openrouter-calls.json`. Each counts one HTTP request sent to OpenRouter, so a retry or validation re-ask counts again. Every controller process adds to the same totals, which survive restarts until the file is reset; the page polls them every 2 s. A missing or unreadable counter file shows unavailable.

## Checks

```bash
CARGO_INCREMENTAL=0 cargo test --workspace
cd web/console && bun install --frozen-lockfile && bun run lint && bun run build
bash infra/console/test.sh
```

On Windows (to verify the guest observer's Win32/UIA3/DXGI code):

```powershell
$env:CARGO_INCREMENTAL=0; cargo test -p ludius-observer; cargo build -p ludius-observer --features uiaccess
```

## Status

Built and live-tested on Proxmox ranges:
- Rust guest observer (`uiprobe.exe` with `uiAccess`, DXGI settle, vsock), Rust Proxmox host agent (QMP input, RFB console frames, vsock relay, lifecycle), Rust controller & planner, and Rust + React operator console (`ludius-console` + `web/console`).
- Durable execution via Temporal + PostgreSQL (`infra/compose/`, `ludius range up` / `range warp`), range-wide clock control (`rangeclock`), and `ludius setup` for both fresh builds (`mode = "build"`) and adopting existing ranges (`mode = "existing"`).
- Mail backends: Exchange (EWS), Postfix/Dovecot (IMAP/SMTP), and adopted existing Exchange or IMAP servers. Chat backend: Mattermost (built or adopted). Intranet pages/downloads and SMB team shares.
- 38 catalog templates across Outlook, Word, Excel, PowerPoint, Notepad, WordPad, Explorer, Edge, Mattermost chat, and PowerShell, plus cross-persona reactions, manager requests, and weekly narrative revision.
- Ground-truth JSONL logging, instructor timeline export, PostgreSQL/S3 mirror (`ludius store`), and offline metrics over ground-truth logs (`ludius metrics`).

Not built, or still partial:
- Automatic collection and a recorded human baseline. Offline analysis and Daybook publication use operator-supplied exports.
- Pixels-only mode and host-side visual fallback (fixtures exist; not wired into the Rust controller's live loop).
- Non-ASCII typing (the planner rejects it).

## Office proposals and Daybook analysis

The [office roadmap](docs/office-plan.md) lists the ten implementation priorities. See [Work desk and admission checks](docs/work-desk.md) for the twelve proposed tasks, the built chat server extension and the command that publishes forensic reports to Daybook.

## Persona commitments and performance

Manager requests are recorded in `runs/world/personas/<user>/journal.jsonl`. Replay reconstructs commitments after restarts. A failed or unreadable task attempt suspends a commitment without closing it; later work resumes it, and only an explicit abandonment closes it terminally. Before a suspended request is planned again, the planner waits for the previous day to end and checks the earlier attempts against the files and mail themselves: a written file is only delivered, a send that turns out to have happened closes the request, and one that cannot be ruled out stays suspended and is not repeated. A checked file save remains pending until delivery is verified. Inspect a persona at a logical range time with `ludius mind aberg 2026-12-19T09:00`. New manager requests currently start at normal priority with no due date. The optional persona setting `manager_priority_minutes` gives eligible manager messages a head start in mail selection.

Deploy `data/skills` beside `data/templates`. Outlook templates expand shared subgoals before validation and substitution. Destructive permissions stay in the calling template.

Set `LUDIUS_ROUTINE=1` to try local row selection in Outlook archive, file and delete tasks. Ambiguous selections use Decisions. Compare equivalent runs with `ludius metrics LOG.jsonl`. The performance section reports task outcomes, routine steps and median and 95th percentile observation, settling and model times in milliseconds.
