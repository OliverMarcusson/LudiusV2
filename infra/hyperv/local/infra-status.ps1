[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
# Read-only status provider for the console. IDs are local display slots.
if ($args.Count -ne 2 -or $args[0] -ne 'status' -or $args[1] -ne '--json') { throw 'Only status --json is supported' }
. "$PSScriptRoot/windows-common.ps1"
$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor
$disk = Get-PSDrive (Get-Item $LocalBuild).PSDrive.Name
$slug = (Get-Content "$env:LUDIUS_COMPANIES/active" -Raw).Trim()
$story = Get-Content "$env:LUDIUS_COMPANIES/$slug/narrative.yaml" -Raw | ConvertFrom-Json
$slots = @{}
$names = @('ludius-local-srv01') + $LocalDesktops.VM
$vms = for ($i=0; $i -lt $names.Count; $i++) {
    $vm = Get-VM -Name $names[$i]
    $user = $null
    $id = 110
    if ($i) {
        $id = 120 + $i
        $user = Get-LocalDesktopUser $LocalDesktops[$i-1]
        $slots[$user] = $id
    }
    @{ vmid=$id; name=if ($user) {"ludius-$user"} else {$vm.Name}; server=($i -eq 0); user=$user
       state=$vm.State.ToString().ToLowerInvariant(); pid=$null; ram_mb=$vm.MemoryStartup/1MB
       rss_mb=$vm.MemoryAssigned/1MB; vcpus=$vm.ProcessorCount; cpu_pct=$vm.CPUUsage; template_ok=$null }
}
$staff = foreach ($person in $story.people) {
    @{ user=$person.user; name=$person.name; role=$person.role; department=$person.department; desktop=$slots[$person.user] }
}
$checks = @(Invoke-LocalServerCommand (Get-LocalServerTarget) 'systemctl is-active gromox-http mattermost samba-ad-dc; curl -s --max-time 3 -o /dev/null -w "%{http_code}" http://intranet.corp.ludius.test/')
$features = @{}
$i = 0
foreach ($key in 'mail','chat','share','intranet') {
    $features[$key] = @{ enabled=$true; required=($key -eq 'mail'); reachable=($checks[$i] -in 'active','200'); detail=$checks[$i] }
    $i++
}
$cpus = ($cpu | Measure-Object NumberOfLogicalProcessors -Sum).Sum
@{
    host=@{mem_total_mb=$os.TotalVisibleMemorySize/1024; mem_available_mb=$os.FreePhysicalMemory/1024
        cpus=$cpus; load=@($cpus * ($cpu | Measure-Object LoadPercentage -Average).Average / 100)
        disk_free_gb=$disk.Free/1GB; disk_total_gb=($disk.Free+$disk.Used)/1GB
        agent=[bool](Get-NetTCPConnection -LocalPort 7451 -State Listen -ErrorAction Ignore)}
    vms=$vms; company=@{slug=$slug; staff=$staff}; features=$features; busy=@(); pending=@{}
    limits=@{desktop_ram_mb=$vms[1].ram_mb; desktop_cpus=$vms[1].vcpus; ram_headroom_mb=0; disk_min_gb=0; add_problem='Local Hyper-V provisioning is managed by the lab scripts.'}
} | ConvertTo-Json -Depth 7 -Compress
