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
