# Local Hyper-V lab

Use elevated PowerShell 7 from the repository root. This lab reuses the saved company narrative and three matching profiles, AD accounts and mailboxes (`aberg`, `dkoster`, `eyilmaz`). It does not exercise fresh roster generation by `ludius setup`.

## Connect to a provisioned lab

Start the server first, then the desktops. Run the adapter once per host session. It builds the historical C# Hyper-V adapter from the parent of `a15e9a0` against the current protobuf definitions. Use the Rust guest observer.

```powershell
if (!(Get-NetTCPConnection -LocalPort 7451 -State Listen -ErrorAction Ignore)) {
    ./infra/hyperv/local/agent.ps1
}
. ./infra/hyperv/local/controller.ps1
./target/debug/ludius --agent $env:LUDIUS_AGENT --vm $env:LUDIUS_VM observe --limit 4
foreach ($user in 'aberg','dkoster','eyilmaz') {
    ./target/debug/ludius mail check $user
    ./target/debug/ludius chat check $user
}
```

Dot-source the controller in each new shell. It selects the local runs directory, enables routine selection, sets no active scenario and opens a loopback SSH tunnel for grommunio EWS. Mail checks authenticate as the persona. Share checks use a separate reader over SSH. Model-driven runs also need valid OpenRouter credentials in the controller environment.

The desktops use only the private switch. Windows connectivity detection queries the intranet so Outlook can connect. Its Internet indicator reflects that local probe. The server at 10.77.0.11 has forwarding disabled and a second adapter for host SSH. Keep the sealed firewall in place during desktop use. Never attach a desktop to the Default Switch.

Windows can change the Default Switch subnet. On server boot, `ludius-management.service` refreshes the sealed SSH rule using the private management gateway. If DHCP moves the server, the controller verifies its original pinned SSH key before recording the new address. If verification fails, check the VM identity and provisioning records. Keep host key checking enabled.

For [office validation](../../../docs/work-desk.md), set `LUDIUS_DESK=1` after provisioning the desk. Supply the active roster�s display names and internal addresses. Outlook searches the Global Address List by name and retains existing reply recipients. Ambiguous names stop a new send.

## Build a new lab

Use a Hyper-V host with full Git history, .NET 10 SDK, Rust, OpenSSH and uv. Supply Windows 10 Pro media at `~/Downloads/win10.iso`, the official Debian 13 generic cloud archive at `infra/hyperv/build/srv/debian-13-genericcloud-amd64.tar.xz` and the matching saved `runs/world/narrative.yaml` (ignored by Git). Protect `infra/hyperv/build/local` as it contains credentials, installation media, certificates and run evidence.

```powershell
cargo build --locked -p ludius
cargo build --locked --release -p ludius-observer --features uiaccess
if (!(Get-VMSwitch -Name ludius-range -ErrorAction Ignore)) {
    New-VMSwitch -Name ludius-range -SwitchType Private
}
./infra/hyperv/local/server.ps1
# Wait for cloud-init and an IPv4 address on the server's Default Switch adapter.
# Keep desktops off while the server downloads packages.
./infra/hyperv/local/provision.ps1
./infra/hyperv/local/media.ps1
./infra/hyperv/local/windows-all.ps1
foreach ($name in 'ludius-local-aberg','ludius-local-dkoster','ludius-local-eyilmaz') {
    ./infra/hyperv/local/apps.ps1 -Name $name
    ./infra/hyperv/local/join.ps1 -Name $name
    Start-Sleep 12
    ./infra/hyperv/local/finish.ps1 -Name $name
}
```

Confirm provisioning and firewall sealing succeeded before starting Windows. The desktop scripts take a `domain-office` checkpoint. Complete Outlook's first sign-in with each user's mailbox credentials and select Remember. Open `https://chat.corp.ludius.test/oauth/gitlab/login` in Edge for certificate SSO. Windows and Office require appropriate licenses.

Run the connection checks above. To repeat the server checks on a freshly packaged deployment, run `cd lab && sudo bash infra/hyperv/local/guest-run.sh --tags local_checks` as the server's ludius user. This delivers an internal test message and checks rejection of external mail. After confirming Outlook shows a connected Exchange session and chat opens on each desktop, checkpoint all four VMs together as `local-connected`.

## Switch the lab to another company (roster)

`roster.ps1` adds a generated company beside the base one on the same four VMs and makes it the active one. A world folder holds `personas/<user>.yaml` (one per desktop) and `runs/world/narrative.yaml` (JSON or YAML) with `company`, `people` (`user`, `name`, `role`, `department`, `manager`), `shares` (share → members, at least one persona per share) and optional `channels`. An optional `chat.yaml` (`team`, `channels`) overrides the chat team, which by default is the company's first word with `data/chat.yaml` channels.

```powershell
# Offline validation only: writes infra/hyperv/build/local/rosters/<id>/, touches no VM
./infra/hyperv/local/roster.ps1 -WorldDir infra/hyperv/build/local/fjord -PlanOnly
# Server, then each desktop (optional: -Id fjord -Map @{ 'ludius-local-aberg' = 'salmeida'; ... })
./infra/hyperv/local/roster.ps1 -WorldDir infra/hyperv/build/local/fjord
# Resume after a desktop failure without repeating the server step
./infra/hyperv/local/roster.ps1 -WorldDir infra/hyperv/build/local/fjord -SkipServer [-Desktop ludius-local-dkoster]
# Back to the base company (Harbourline: aberg, dkoster, eyilmaz)
./infra/hyperv/local/roster.ps1 -Base
```

The validator refuses accounts, shares or a chat team the base company or another roster owns, reserved names, more than five login mailboxes including managers and a persona count that differs from the desktops. By default desktops pair in order with personas in narrative order.

On the server it takes checkpoint `pre-roster-<id>` once, checks the firewall is still sealed, and records the roster's claim in `/etc/ludius-rosters/<id>.json` before it creates anything. A rerun refuses anything not claimed. It then converts every other company's login mailbox to a shared mailbox, keeping its mail: grommunio's community licence allows five logins. After that it creates AD accounts and mailboxes (personas and their direct managers log in, remaining colleagues shared) and the shares under `/srv/shares/<id>/` with their own `smb.conf` block. For chat it adds client certificates and SSO users and creates a separate Mattermost team. It ends with the guest checks, including that the old accounts and mailboxes still exist and the old logins are refused. Nothing from the base company or other rosters is deleted. Each desktop takes `pre-roster-<id>` once, then gets autologon for its new persona, a reboot, chat certificate SSO and the observer task. It then takes checkpoint `roster-<id>` and returns to its previous power state. `-Base` reverses the login moves and remaps the desktops (checkpoints `roster-base`).

Afterwards, restart `agent.ps1` and dot-source `controller.ps1` again. The controller reads `build/local/roster-active.json` and points `LUDIUS_PERSONAS`, the narrative, `LUDIUS_RUNS` (`build/local/rosters/<id>/runs`) and the planner's chat channels at the active company. It maps `LUDIUS_VM_<USER>` from each desktop's `build/local/<vm>/user` and stops if a desktop has not been switched yet. If `OPENROUTER_API_KEY` is unset, it reads `secrets/openrouter`. Then run the connection checks above with the roster's personas.

Manual and missing: complete Outlook's first sign-in for each new persona as above. The intranet still shows the base company. Do not rerun `guest.yml` while a roster is active: it stops and asks for `roster.ps1 -Base` first.

## Generate and exercise a company

From the checkout in PowerShell 7, build the Rust controller and console. Copy `infra/company.example.toml` into a fresh company directory under the ignored `infra/hyperv/build/local/`, edit the organization and roles, and pass that file to `target/debug/ludius.exe setup generate` with the planner key loaded. The profiles and narrative are written beside the specification. Review them and use the roster steps above. Reusing an existing roster ID for a different company is refused.

New local Windows VMs use a single 1920 × 1080 display. For an older VM, shut down Windows cleanly before applying `Set-VMVideo -VMName $vm -ResolutionType Single -HorizontalResolution 1920 -VerticalResolution 1080`. Restoring older checkpoints can restore the previous display configuration.

With the current adapter running, build the web client with `bun run build` in `web/console`, then run `./infra/hyperv/local/console.ps1` from the checkout. Open http://127.0.0.1:7453 for the Rust console. It shows the active persona aliases and streams the three guests. The adapter's own monitor uses 7452. The console and benchmark share an exclusive controller lock.

The console starts Temporal on port 17233 if needed. For standalone benchmarks, start it with `temporal server start-dev --ip 127.0.0.1 --port 17233 --headless --db-filename local.db` from an ignored working directory. With the mail tunnel and observer sessions up, run one unused logical date at a time.

```powershell
. ./infra/hyperv/local/controller.ps1
$env:LUDIUS_CONTINUOUS = '0'
./infra/hyperv/benchmark.ps1 -Date 2026-12-21
$env:LUDIUS_CONTINUOUS = '1'
./infra/hyperv/benchmark.ps1 -Date 2026-12-22
```

The runner checks session ownership and service connectivity, starts dedicated workers, disables escalation and enforces request caps. Inspect the active runs directory under `benchmark/<date>/` for worker logs, summary and metrics. Use `-ReportOnly` to recompute the report without replaying any actions. A day can finish with abandoned tasks. Check the per-item outcomes and usage coverage before comparing results.

## Console data on Hyper-V

The launcher seeds a writable company catalogue once per roster. Companies can generate staff and activate a roster. Infra can start, stop and restart VMs, add or park desktops, and switch chat, team shares and the intranet. Mail stays on. Enable chat and shares before provisioning. The five Grommunio logins include managers. New Windows profiles need an initial Outlook sign-in.

The console stages roster changes under build/local/deployments and reloads the adapter and console after setup. A failed deployment leaves deployment-pending.json in build/local and blocks runs. Correct the reported problem and retry provisioning. After a reload failure, check the deployment's reload.err and rerun reload.ps1 with -JobPid 0 once all jobs have stopped.

Simulate weekdays and Test live play logical days without changing Windows or domain clocks. Production schedules nightly planning and daily play until Stop pauses both schedules. New console runs enable adaptive planning and visual fallback by default. Turn off adaptive planning to keep the saved agenda fixed. Turn off visual fallback to avoid screenshot localization requests when the accessibility tree is missing. Local defaults are 180 decisions and 18 LLM calls per persona per day. Build both binaries with cargo build --locked -p ludius -p ludius-console before starting the launcher.
