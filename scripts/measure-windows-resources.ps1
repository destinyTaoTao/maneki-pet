#Requires -Version 5.1
# 只读采样已启动的 Windows 桌宠。默认单次，长测可通过管道导出 CSV。
[CmdletBinding()]
param(
    [ValidateRange(1, 2147483647)] [int] $DesktopId,
    [ValidateRange(1, 2147483647)] [int] $RuntimeId,
    [ValidateRange(0, 604800)] [int] $DurationSeconds = 0,
    [ValidateRange(2, 3600)] [int] $IntervalSeconds = 30,
    [switch] $WebViewBreakdown,
    [switch] $Win32Counters
)

$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne 'Win32NT') { throw '此脚本仅支持 Windows。' }

# 短测直接读取进程句柄，避免在高频对照时枚举所有 WMI 属性。长测仍使用原来的流式输出。
if ($Win32Counters) {
    if ($PSVersionTable.PSVersion.Major -lt 7 -or ![Environment]::Is64BitProcess) { throw '请使用 64 位 PowerShell 7。' }
    if (!$DesktopId -or !$RuntimeId -or $WebViewBreakdown -or $DurationSeconds -lt 1 -or $DurationSeconds -gt 300) {
        throw 'Win32 对照需指定桌面与后台 PID 和 1–300 秒时长，不支持 WebViewBreakdown。'
    }
    if (!('Maneki.UsageProbe' -as [type])) {
        Add-Type -Path (Join-Path $PSScriptRoot 'usage-probe.cs')
    }
    [Maneki.UsageProbe]::Series($DesktopId, $RuntimeId, $DurationSeconds, $IntervalSeconds)
    return
}

function Find-ManekiRoot($Processes, $Name, $RequestedId, $Option) {
    $matchesFound = @($Processes | Where-Object {
        $_.Name -eq $Name -and (!$RequestedId -or $_.ProcessId -eq $RequestedId)
    })
    if ($matchesFound.Count -ne 1 -or !$matchesFound[0].CreationDate) {
        throw "未找到唯一的 $Name 进程，请检查 $Option 并确认程序仍在运行。"
    }
    return $matchesFound[0]
}

# 只为树内新出现的 WebView2 实例查询角色。后一次查询的进程可能已退出或换代，
# 此时仍按原快照计入 Other。缓存和输出都不保存命令行。
function Get-WebViewRoles($WebViews, $PreviousRoles) {
    $roles = @{}
    $missing = foreach ($view in $WebViews) {
        $key = "$($view.ProcessId)/$($view.CreationDate.Ticks)"
        if ($PreviousRoles.ContainsKey($key)) {
            $roles[$key] = $PreviousRoles[$key]
        } else {
            $roles[$key] = 'Other'
            "ProcessId = $($view.ProcessId)"
        }
    }
    if ($missing) {
        $filter = "Name = 'msedgewebview2.exe' AND (" + ($missing -join ' OR ') + ')'
        $details = Get-CimInstance -ClassName Win32_Process -Filter $filter -Property ProcessId, CreationDate, CommandLine
        foreach ($detail in $details) {
            $key = "$($detail.ProcessId)/$($detail.CreationDate.Ticks)"
            if (!$roles.ContainsKey($key) -or !$detail.CommandLine) { continue }
            if ($detail.CommandLine -notmatch '(?:^|\s)"?--type=([^\s"]+)') { $roles[$key] = 'Browser' }
            elseif ($Matches[1] -eq 'gpu-process') { $roles[$key] = 'Gpu' }
            elseif ($Matches[1] -eq 'renderer') { $roles[$key] = 'Renderer' }
        }
    }
    return $roles
}

$fields = 'Name', 'ProcessId', 'ParentProcessId', 'CreationDate', 'PrivatePageCount', 'KernelModeTime', 'UserModeTime'
$cores = [Environment]::ProcessorCount
$roots = @()
$desktopName = 'maneki-desktop.exe'
$roles = @{}
$previous = $null
$clock = [Diagnostics.Stopwatch]::new()
do {
    $processes = Get-CimInstance -ClassName Win32_Process -Property $fields
    $time = $clock.Elapsed.TotalSeconds
    if (!$roots.Count) {
        # 预览、隔离安装版只在显式指定 PID 时采集。原生预览不自带服务，必须计入共享 Runtime。
        if ($DesktopId) {
            $trial = $processes | Where-Object { $_.ProcessId -eq $DesktopId -and $_.Name -match '^maneki-(native|acceptance-[0-9a-f]{8})\.exe$' }
            if ($trial) { $desktopName = $trial.Name }
            if ($desktopName -eq 'maneki-native.exe' -and !$RuntimeId) { throw '原生预览对照需显式传入 -RuntimeId。' }
        }
        $roots += Find-ManekiRoot $processes $desktopName $DesktopId '-DesktopId'
        # 先于桌宠独立启动的 Runtime 需显式指定，不能凭同名关联其他实例。
        if ($RuntimeId) { $roots += Find-ManekiRoot $processes 'maneki-runtime.exe' $RuntimeId '-RuntimeId' }
        $clock.Start()
    }
    $tree = @{}
    foreach ($root in $roots) {
        $current = $processes | Where-Object { $_.ProcessId -eq $root.ProcessId }
        if (!$current -or $current.CreationDate -ne $root.CreationDate -or $current.Name -ne $root.Name) {
            throw '指定的进程已退出，停止采样。'
        }
        $tree[$current.ProcessId] = $current
    }
    # 从同一份进程快照递归找子进程，排除旧进程遗留的同号父 PID。
    do {
        $count = $tree.Count
        foreach ($item in $processes) {
            $parent = $tree[$item.ParentProcessId]
            if ($parent -and $item.CreationDate -ge $parent.CreationDate) {
                $tree[$item.ProcessId] = $item
            }
        }
    } while ($count -ne $tree.Count)

    if ($WebViewBreakdown) {
        $views = $tree.Values | Where-Object { $_.Name -eq 'msedgewebview2.exe' }
        $roles = Get-WebViewRoles $views $roles
        $byRole = [ordered]@{ Browser = 0; Gpu = 0; Renderer = 0; Other = 0 }
    }
    $total = $desktop = $runtime = $webview = $ticks = $runtimeCount = 0
    $members = foreach ($item in $tree.Values) {
        if ($null -in @($item.PrivatePageCount, $item.KernelModeTime, $item.UserModeTime)) {
            throw '本次进程快照缺少内存或 CPU 计数，停止采样。'
        }
        $bytes = [long]$item.PrivatePageCount
        $total += $bytes
        $ticks += [long]$item.KernelModeTime + [long]$item.UserModeTime
        $key = "$($item.ProcessId)/$($item.CreationDate.Ticks)"
        switch ($item.Name) {
            $desktopName { $desktop += $bytes }
            'maneki-runtime.exe' { $runtime += $bytes; $runtimeCount++ }
            'msedgewebview2.exe' {
                $webview += $bytes
                if ($WebViewBreakdown) { $byRole[$roles[$key]] += $bytes }
            }
        }
        $key
    }
    $identity = ($members | Sort-Object) -join ','
    $cpu = $null
    if ($previous) {
        $span = $time - $previous.time
        # 进程更替或长时间中断时，不用两次不完整的累计值推算 CPU。
        if ($identity -eq $previous.identity -and $ticks -ge $previous.ticks -and $span -gt 0 -and $span -le 2 * $IntervalSeconds) {
            $cpu = [math]::Round(100 * ($ticks - $previous.ticks) / [TimeSpan]::TicksPerSecond / $span / $cores, 3)
        }
    }
    $sample = [ordered]@{
        ElapsedSeconds = [math]::Round($time, 3)
        Processes = $tree.Count
        TotalMiB = [math]::Round($total / 1MB, 3)
        DesktopMiB = [math]::Round($desktop / 1MB, 3)
        WebView2MiB = [math]::Round($webview / 1MB, 3)
        RuntimeMiB = [math]::Round($runtime / 1MB, 3)
        RuntimeProcesses = $runtimeCount
        CpuPercent = $cpu
    }
    if ($WebViewBreakdown) {
        foreach ($role in $byRole.Keys) {
            $sample["WebView2$($role)MiB"] = [math]::Round($byRole[$role] / 1MB, 3)
        }
    }
    [pscustomobject]$sample
    if ($time -ge $DurationSeconds) { break }
    $previous = @{ time = $time; ticks = $ticks; identity = $identity }
    # 以起点对齐采样间隔，跨过的时间段不密集补采。
    $next = [math]::Min([double]$DurationSeconds, $IntervalSeconds * (1 + [math]::Floor($time / $IntervalSeconds)))
    $wait = [math]::Ceiling(1000 * ($next - $clock.Elapsed.TotalSeconds))
    if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
} while ($true)
