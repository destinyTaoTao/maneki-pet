#Requires -Version 5.1
# 只读采样已启动的 Windows 桌宠。默认单次，长测可通过管道导出 CSV。
[CmdletBinding()]
param(
    [ValidateRange(1, 2147483647)] [int] $DesktopId,
    [ValidateRange(1, 2147483647)] [int] $RuntimeId,
    [ValidateRange(0, 604800)] [int] $DurationSeconds = 0,
    [ValidateRange(2, 3600)] [int] $IntervalSeconds = 30
)

$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne 'Win32NT') { throw '此脚本仅支持 Windows。' }

function Find-ManekiRoot($Processes, $Name, $RequestedId, $Option) {
    $matchesFound = @($Processes | Where-Object {
        $_.Name -eq $Name -and (!$RequestedId -or $_.ProcessId -eq $RequestedId)
    })
    if ($matchesFound.Count -ne 1 -or !$matchesFound[0].CreationDate) {
        throw "未找到唯一的 $Name 进程，请检查 $Option 并确认程序仍在运行。"
    }
    return $matchesFound[0]
}

$fields = 'Name', 'ProcessId', 'ParentProcessId', 'CreationDate', 'PrivatePageCount', 'KernelModeTime', 'UserModeTime'
$cores = [Environment]::ProcessorCount
$roots = @()
$previous = $null
$clock = [Diagnostics.Stopwatch]::new()
do {
    $processes = Get-CimInstance -ClassName Win32_Process -Property $fields
    $time = $clock.Elapsed.TotalSeconds
    if (!$roots.Count) {
        $roots += Find-ManekiRoot $processes 'maneki-desktop.exe' $DesktopId '-DesktopId'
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

    $total = $desktop = $runtime = $webview = $ticks = $runtimeCount = 0
    $members = foreach ($item in $tree.Values) {
        if ($null -in @($item.PrivatePageCount, $item.KernelModeTime, $item.UserModeTime)) {
            throw '本次进程快照缺少内存或 CPU 计数，停止采样。'
        }
        $bytes = [long]$item.PrivatePageCount
        $total += $bytes
        $ticks += [long]$item.KernelModeTime + [long]$item.UserModeTime
        switch ($item.Name) {
            'maneki-desktop.exe' { $desktop += $bytes }
            'maneki-runtime.exe' { $runtime += $bytes; $runtimeCount++ }
            'msedgewebview2.exe' { $webview += $bytes }
        }
        "$($item.ProcessId)/$($item.CreationDate.Ticks)"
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
    [pscustomobject]@{
        ElapsedSeconds = [math]::Round($time, 3)
        Processes = $tree.Count
        TotalMiB = [math]::Round($total / 1MB, 3)
        DesktopMiB = [math]::Round($desktop / 1MB, 3)
        WebView2MiB = [math]::Round($webview / 1MB, 3)
        RuntimeMiB = [math]::Round($runtime / 1MB, 3)
        RuntimeProcesses = $runtimeCount
        CpuPercent = $cpu
    }
    if ($time -ge $DurationSeconds) { break }
    $previous = @{ time = $time; ticks = $ticks; identity = $identity }
    # 以起点对齐采样间隔，跨过的时间段不密集补采。
    $next = [math]::Min([double]$DurationSeconds, $IntervalSeconds * (1 + [math]::Floor($time / $IntervalSeconds)))
    $wait = [math]::Ceiling(1000 * ($next - $clock.Elapsed.TotalSeconds))
    if ($wait -gt 0) { Start-Sleep -Milliseconds $wait }
} while ($true)
