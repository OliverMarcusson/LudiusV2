# Use a separate port because the Hyper-V adapter already binds 7452.
. "$PSScriptRoot/controller.ps1"
$env:CONSOLE_ROOT = "$root/web/console/dist"
$env:CONSOLE_LISTEN = '127.0.0.1:7453'
$env:CONSOLE_INCLUDE = '^(' + ($LocalDesktops.VM -join '|') + ')$'
$env:CONSOLE_RUN_CONTROL = '1'
$env:CONSOLE_HYPERV = '1'
$env:CONSOLE_COMPANY_SCRIPT = "$PSScriptRoot/company.ps1"
$env:LUDIUS_BIN = "$build/ludius.exe"
$env:LUDIUS_ROOT = $root
$env:LUDIUS_RANGE_VMS = "$build/console-vms.json"
$env:LUDIUS_LAB_LOCK = "$build/controller.lock"
$env:OPENROUTER_KEY_FILE = "$root/secrets/openrouter"
$slots = foreach ($d in $LocalDesktops) { @{user=Get-LocalDesktopUser $d; vmid=$d.Slot} }
@{range_personas=@($slots)} | ConvertTo-Json -Depth 4 | Set-Content $env:LUDIUS_RANGE_VMS
if (!(Get-NetTCPConnection -LocalPort 17233 -State Listen -ErrorAction Ignore)) {
    Start-Process "$build/temporal/temporal.exe" -WindowStyle Hidden -WorkingDirectory "$build/temporal" -ArgumentList 'server start-dev --ip 127.0.0.1 --port 17233 --headless --db-filename local.db' -RedirectStandardOutput "$build/temporal.log" -RedirectStandardError "$build/temporal.err"
    foreach ($attempt in 1..30) {
        Start-Sleep 1
        if (Get-NetTCPConnection -LocalPort 17233 -State Listen -ErrorAction Ignore) { break }
    }
    if (!(Get-NetTCPConnection -LocalPort 17233 -State Listen -ErrorAction Ignore)) { throw 'Temporal did not start' }
}
Remove-Item Env:CONSOLE_RUN_SCRIPT -ErrorAction Ignore
if (!(Test-Path "$env:CONSOLE_ROOT/index.html")) { throw 'Build web/console first' }
$env:CONSOLE_INFRA_SCRIPT = "$PSScriptRoot/infra-status.ps1"
$env:LUDIUS_COMPANIES = "$build/console-catalogue"
$slug = if ($roster) { $roster.Id } else { 'base' }
uv run --quiet --no-project --with pyyaml python "$PSScriptRoot/catalogue.py" $env:LUDIUS_RUNS $env:LUDIUS_PERSONAS $env:LUDIUS_COMPANIES $slug
if ($LASTEXITCODE) { throw 'Local company catalogue export failed' }
# Keep the Cargo output unlocked for the next build on Windows.
Copy-Item "$root/target/debug/ludius.exe" $env:LUDIUS_BIN -Force
Copy-Item "$root/target/debug/ludius-console.exe" "$build/ludius-console.exe" -Force
Start-Process "$build/ludius-console.exe" -WorkingDirectory $root -WindowStyle Hidden -PassThru -RedirectStandardError "$build/console.err" -RedirectStandardOutput "$build/console.log"
