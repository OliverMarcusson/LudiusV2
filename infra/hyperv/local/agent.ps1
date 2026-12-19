# Restore the last Hyper-V adapter into the ignored build directory. Use current wire contracts.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../../..").Path
$build = "$root/infra/hyperv/build/local"
$agent = "$build/host/agent"
New-Item -ItemType Directory -Force $build | Out-Null
git -C $root archive -o "$build/agent.tar" 'a15e9a0^' host/agent guest/observer/HyperVEndPoint.cs
if ($LASTEXITCODE) { throw 'Fetch full git history to recover the Hyper-V adapter' }
tar -xf "$build/agent.tar" -C $build
if ($LASTEXITCODE) { throw 'Adapter extraction failed' }
Copy-Item "$root/proto" $build -Recurse -Force
dotnet build $agent -f net10.0-windows
if ($LASTEXITCODE) { throw 'Hyper-V adapter build failed' }
$env:Agent__MaxRunningVms = '4'
$env:Agent__OneVmScript = "$root/infra/hyperv/one-vm.ps1"
$env:Agent__ClockSweepScript = "$root/infra/hyperv/clock-sweep.ps1"
$env:Monitor__Include = '^ludius-local-(aberg|dkoster|eyilmaz)$'
$env:LUDIUS_RUNS = "$build/runs"
Start-Process "$agent/bin/Debug/net10.0-windows/ludius-host-agent.exe" -WorkingDirectory $agent -WindowStyle Hidden -RedirectStandardOutput "$build/agent.log" -RedirectStandardError "$build/agent.err" -PassThru
