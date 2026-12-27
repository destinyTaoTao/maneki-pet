#Requires -Version 7.0
# 在同一显示器分别对日用版和原生预览执行。请保持星夜小招待机、关闭漫游与菜单。
# 只比较角色矩形内相邻屏幕读数，不保存像素、标题或屏幕截图。资源采样应另行执行。
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [ValidateRange(1, 2147483647)] [int] $DesktopId,
    [ValidateRange(3, 180)] [int] $Seconds = 30
)

$ErrorActionPreference = 'Stop'
$p = Get-Process -Id $DesktopId
if ($p.ProcessName -notin 'maneki-native','maneki-desktop') {
    throw '请指定可见的 Maneki 主窗口进程。'
}
if (-not ('Maneki.PetProbe' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'pet-probe.cs')
}
$window = [Maneki.PetProbe]::NativePet($DesktopId)
$native = $window -ne [IntPtr]::Zero
if (!$native) { $window = $p.MainWindowHandle }
$frames = [Maneki.PetProbe]::Measure($window, $DesktopId, $native, $Seconds)
$gaps = @()
$polls = @()
$last = $null
for ($i = 1; $i -lt $frames.Count; $i++) {
    $polls += $frames[$i].Ms - $frames[$i-1].Ms
    if ($frames[$i].Changed) {
        if ($null -ne $last) { $gaps += $frames[$i].Ms - $last }
        $last = $frames[$i].Ms
    }
}
if ($gaps.Count -lt $Seconds) { throw '未采到足够的画面变化。请确认窗口无遮挡、未暂停、未开启减少动画。' }
function Get-ManekiPercentile($Values, $Percentile) {
    $ordered = @($Values | Sort-Object)
    [math]::Round($ordered[[math]::Ceiling($ordered.Count * $Percentile) - 1], 3)
}
[pscustomobject]@{
    Desktop = $p.ProcessName
    Native = $native
    Edge = $frames[0].Edge
    DurationSeconds = [math]::Round($frames[-1].Ms / 1000, 3)
    ScreenSamples = $frames.Count
    SampleGapP95Ms = Get-ManekiPercentile $polls .95
    SampleGapMaxMs = Get-ManekiPercentile $polls 1
    VisibleChanges = $gaps.Count + 1
    VisibleChangesPerSecond = [math]::Round(($gaps.Count+1) * 1000 / $frames[-1].Ms, 3)
    ChangeGapMedianMs = Get-ManekiPercentile $gaps .50
    ChangeGapP95Ms = Get-ManekiPercentile $gaps .95
    ChangeGapP99Ms = Get-ManekiPercentile $gaps .99
    ChangeGapMaxMs = Get-ManekiPercentile $gaps 1
    Over55Ms = @($gaps | Where-Object { $_ -gt 55 }).Count
    Over100Ms = @($gaps | Where-Object { $_ -gt 100 }).Count
}
