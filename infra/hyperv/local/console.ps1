# Use a separate port because the Hyper-V adapter already binds 7452.
. "$PSScriptRoot/controller.ps1"
$env:CONSOLE_ROOT = "$root/web/console/dist"
$env:CONSOLE_LISTEN = '127.0.0.1:7453'
$env:CONSOLE_INCLUDE = '^ludius-local-(aberg|dkoster|eyilmaz)$'
$env:CONSOLE_RUN_CONTROL = '0'
Remove-Item Env:CONSOLE_RUN_SCRIPT -ErrorAction Ignore
if (!(Test-Path "$env:CONSOLE_ROOT/index.html")) { throw 'Build web/console first' }
$env:CONSOLE_INFRA_SCRIPT = "$PSScriptRoot/infra-status.ps1"
$env:LUDIUS_COMPANIES = "$build/console-catalogue"
$slug = if ($roster) { $roster.Id } else { 'base' }
uv run --quiet --no-project --with pyyaml python "$PSScriptRoot/catalogue.py" $env:LUDIUS_RUNS $env:LUDIUS_PERSONAS $env:LUDIUS_COMPANIES $slug
if ($LASTEXITCODE) { throw 'Local company catalogue export failed' }
# Keep the Cargo output unlocked for the next build on Windows.
Copy-Item "$root/target/debug/ludius-console.exe" "$build/ludius-console.exe" -Force
Start-Process "$build/ludius-console.exe" -WindowStyle Hidden -PassThru -RedirectStandardError "$build/console.err" -RedirectStandardOutput "$build/console.log"
