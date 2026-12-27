#Requires -Version 7.0
# 只观测已启动的 Windows 隔离候选版。不会启动、退出或替换应用，也不读取会话或凭证。
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [int] $DesktopId,
    [Parameter(Mandatory)] [int] $RuntimeId,
    [Parameter(Mandatory)] [string] $OutputFile,
    # 首次采样会包含回调预热。给三套计时各留出余量，验收仍要求均满 24 小时。
    [ValidateRange(10,90000)] [int] $Seconds = 86520,
    [ValidateRange(5,60)] [int] $Interval = 30
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw '请在 Windows x64 PowerShell 7 中运行。' }
$desktop = Get-Process -Id $DesktopId
$runtime = Get-Process -Id $RuntimeId
$bin = Split-Path -Parent $desktop.Path
$version = (Get-Item -LiteralPath $desktop.Path).VersionInfo.ProductVersion
$listener = @(Get-NetTCPConnection -LocalAddress '127.0.0.1' -LocalPort 18110 -State Listen)
if ($desktop.Name -ne 'maneki-desktop' -or $runtime.Path -ne (Join-Path $bin 'maneki-runtime.exe') -or
    $desktop.CommandLine -notmatch '(?:^|\s)--native-trial(?:\s|$)' -or
    $runtime.CommandLine -notmatch '(?:^|\s)--native-trial(?:\s|$)' -or
    $listener.Count -ne 1 -or $listener[0].OwningProcess -ne $RuntimeId -or !$version) {
    throw '需要同一候选目录、独立端口和试用实例，不能采集日用版或其他服务。'
}
if (!('Maneki.UsageProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'usage-probe.cs') }
if (!('Maneki.PetProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'pet-probe.cs') }
if (!('Maneki.SoakProbe' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
namespace Maneki {
    public static class SoakProbe {
        [DllImport("user32.dll")] public static extern uint GetGuiResources(IntPtr process, int kind);
        [DllImport("user32.dll")] static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, int msg, IntPtr w, IntPtr l, int flags, int timeout, out IntPtr result);
        [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint flags);
        [DllImport("kernel32.dll")] static extern bool QueryUnbiasedInterruptTime(out ulong ticks);
        public static bool Responsive(IntPtr window) => window != IntPtr.Zero &&
            SendMessageTimeoutW(window,0,IntPtr.Zero,IntPtr.Zero,2,2000,out _) != IntPtr.Zero;
        public static double Awake() => QueryUnbiasedInterruptTime(out var t) ? t / 10000000.0 : throw new InvalidOperationException("No awake clock");
        // 仅阻止该前台测试期间自动进入睡眠，屏幕仍可关闭，手动睡眠仍生效。
        public static bool RequireSystem(bool required) => SetThreadExecutionState(required ? 0x80000001U : 0x80000000U) != 0;
    }
}
"@
}

function Get-ManekiPayloadHashes {
    $files = @($desktop.Path, $runtime.Path, (Join-Path $bin 'resources/maneki-native-host.mjs'))
    ($files | ForEach-Object { (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash }) -join '/'
}

$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
$hashes = Get-ManekiPayloadHashes
$window = [Maneki.PetProbe]::NativePet($DesktopId)
if (![Maneki.SoakProbe]::Responsive($window)) { throw '没有可响应的原生宠物窗口。' }
$stream = [IO.File]::Open($target,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
try {
    $writer = [IO.StreamWriter]::new($stream,[Text.UTF8Encoding]::new($false))
    $writer.AutoFlush = $true
    if (![Maneki.SoakProbe]::RequireSystem($true)) { throw '无法设置测试期间的电源请求。' }
    $writer.WriteLine(([ordered]@{
        kind='start'; at=[DateTimeOffset]::UtcNow.ToString('o'); seconds=$Seconds; interval=$Interval
        version=$version; hashes=$hashes; desktop=$DesktopId; runtime=$RuntimeId
    } | ConvertTo-Json -Compress))
    $awake = [Maneki.SoakProbe]::Awake()
    $report = [Maneki.UsageProbe]::Observe($DesktopId,$RuntimeId,$Seconds,$Interval,[Action[object]]{
        param($sample)
        $desktop.Refresh()
        $runtime.Refresh()
        $item = [ordered]@{
            kind='sample'; at=[DateTimeOffset]::UtcNow.ToString('o')
            awake=[math]::Round([Maneki.SoakProbe]::Awake()-$awake,3)
            desktopHandles=$desktop.HandleCount; runtimeHandles=$runtime.HandleCount
            gdi=[Maneki.SoakProbe]::GetGuiResources($desktop.Handle,0)
            user=[Maneki.SoakProbe]::GetGuiResources($desktop.Handle,1)
            responsive=([Maneki.PetProbe]::NativePet($DesktopId) -eq $window -and [Maneki.SoakProbe]::Responsive($window))
            healthy=$false; data=$sample
        }
        try {
            $result = Invoke-RestMethod -NoProxy -Uri 'http://127.0.0.1:18110/v1/health' -TimeoutSec 3 -MaximumRedirection 0
            $item.healthy = $result.status -eq 'ok' -and $result.version -ceq $version
        } catch { $item.healthy = $false }
        $writer.WriteLine(($item | ConvertTo-Json -Depth 4 -Compress))
    })
    if ((Get-ManekiPayloadHashes) -cne $hashes) { throw '候选程序发生变化。' }
    $writer.WriteLine(([ordered]@{
        kind='end'; at=[DateTimeOffset]::UtcNow.ToString('o'); hashes=$hashes; version=$version
        samples=$report.Samples; missed=$report.MissedReads; gapMs=$report.MaxGapMs
    } | ConvertTo-Json -Compress))
    "已保存 $($report.Samples) 个样本。请用 summarize-native-soak.mjs 核对覆盖时长和预算。"
} finally {
    $null = [Maneki.SoakProbe]::RequireSystem($false)
    if ($writer) { $writer.Dispose() }
    $stream.Dispose()
    $desktop.Dispose()
    $runtime.Dispose()
}
