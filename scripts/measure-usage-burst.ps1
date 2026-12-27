#Requires -Version 7.0
# 短时采样树内所有已观察到的进程。不会自动打开菜单或刷新用量。
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [ValidateRange(1, 2147483647)] [int] $DesktopId,
    [Parameter(Mandatory)] [ValidateRange(1, 2147483647)] [int] $RuntimeId,
    [ValidateRange(1, 60)] [int] $Seconds = 15
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw '请使用 Windows 64 位 PowerShell。' }
if (!('Maneki.UsageProbe' -as [type])) {
    Add-Type -Path (Join-Path $PSScriptRoot 'usage-probe.cs')
}
Write-Verbose "开始采样 $Seconds 秒。现在可打开用量或手动刷新。"
[Maneki.UsageProbe]::Measure($DesktopId, $RuntimeId, $Seconds)
