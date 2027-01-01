#Requires -Version 7.0
# 只观测已启动的 Windows 隔离候选版。不会启动、退出或替换应用，也不读取会话或凭证。
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [int] $DesktopId,
    [Parameter(Mandatory)] [int] $RuntimeId,
    [Parameter(Mandatory)] [string] $OutputFile,
    # 首次采样会包含回调预热。给三套计时各留出余量，验收仍要求均满 24 小时。
    [ValidateRange(10,90000)] [int] $Seconds = 86520,
    [ValidateRange(5,60)] [int] $Interval = 30,
    [ValidateRange(1,65535)] [int] $Port = 18110,
    # 允许正常自动休眠。发生睡眠的时段仍不能通过连续驻留验收。
    [switch] $AllowSleep
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw '请在 Windows x64 PowerShell 7 中运行。' }
$desktop = Get-Process -Id $DesktopId
$runtime = Get-Process -Id $RuntimeId
$bin = Split-Path -Parent $desktop.Path
$version = (Get-Item -LiteralPath $desktop.Path).VersionInfo.ProductVersion
$indexFile = Join-Path $bin 'vp9/vp9-index.json'
$v3 = Test-Path -LiteralPath $indexFile -PathType Leaf
$listener = @(Get-NetTCPConnection -LocalAddress '127.0.0.1' -LocalPort $Port -State Listen)
$trialFlag = if ($v3) { '(?:^|\s)"?--(?:native-)?trial"?(?:\s|$)' } else { '(?:^|\s)--native-trial(?:\s|$)' }
if ($desktop.Name -ne 'maneki-desktop' -or $runtime.Path -ne (Join-Path $bin 'maneki-runtime.exe') -or
    $desktop.CommandLine -notmatch $trialFlag -or $runtime.CommandLine -notmatch $trialFlag -or
    $listener.Count -ne 1 -or $listener[0].OwningProcess -ne $RuntimeId) {
    throw '需要同一候选目录、独立端口和试用实例，不能采集日用版或其他服务。'
}
$healthUri = "http://127.0.0.1:$Port/v1/health"
if ($v3) {
    # Rust 可执行文件未必带 VERSIONINFO。只从已核对监听 PID 的回环服务读取公开健康信息。
    $health = Invoke-RestMethod -NoProxy -Uri $healthUri -TimeoutSec 3 -MaximumRedirection 0
    $version = $health.version
    if ($health.status -ne 'ok' -or $health.boundPort -ne $Port -or !$health.instanceId) {
        throw '试用 Runtime 健康检查失败。'
    }
}
if (!$version) { throw '未取得候选版本号。' }
if (!('Maneki.UsageProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'usage-probe.cs') }
if (!('Maneki.PetProbe' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'pet-probe.cs') }
if (!('Maneki.SoakProbe' -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
namespace Maneki {
    public static class SoakProbe {
        [DllImport("shell32.dll", CharSet=CharSet.Unicode)] static extern IntPtr CommandLineToArgvW(string command, out int count);
        [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr ptr);
        [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr GetPropW(IntPtr hwnd, string name);
        public static int Scene(IntPtr window) => GetPropW(window, "ManekiV3.TrialScene").ToInt32();
        public static string[] Arguments(string command) {
            var argv = CommandLineToArgvW(command, out int count);
            if (argv == IntPtr.Zero) throw new InvalidOperationException("无法核对候选进程的参数。");
            try {
                var values = new string[count];
                for (int i=0; i<count; i++) values[i] = Marshal.PtrToStringUni(Marshal.ReadIntPtr(argv, i*IntPtr.Size));
                return values;
            } finally { LocalFree(argv); }
        }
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

function Get-ManekiTrialDirectory([string]$CommandLine) {
    $arguments = [Maneki.SoakProbe]::Arguments($CommandLine)
    $effectivePort = 18110
    $config = Join-Path $env:APPDATA 'com.manekipet.desktop.trial/runtime'
    $trial = $false
    for ($i = 1; $i -lt $arguments.Length; $i++) {
        switch -CaseSensitive ($arguments[$i]) {
            '--trial'        { $trial = $true }
            '--native-trial' { $trial = $true }
            '--portable'     { throw '便携模式与试用验收不可混用。' }
            '--port'         { $effectivePort = [int]$arguments[(++$i)] }
            '--config-dir'   { $config = $arguments[(++$i)] }
        }
    }
    if (!$trial -or $effectivePort -ne $Port -or ![IO.Path]::IsPathFullyQualified($config)) {
        throw '候选进程的试用端口不匹配或配置目录不是绝对路径。'
    }
    [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($config))
}

if ($v3) {
    if ((Test-Path -LiteralPath (Join-Path $bin 'maneki.portable')) -or
        (Get-ManekiTrialDirectory $desktop.CommandLine) -ne (Get-ManekiTrialDirectory $runtime.CommandLine)) {
        throw '需要同一试用配置目录下的桌宠和 Runtime。'
    }
}

function Get-ManekiPayloadHashes {
    $payload = if ($v3) { $indexFile } else { Join-Path $bin 'resources/maneki-native-host.mjs' }
    $files = @($desktop.Path, $runtime.Path, $payload)
    ($files | ForEach-Object { (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash }) -join '/'
}

$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
$hashes = Get-ManekiPayloadHashes
$window = [Maneki.PetProbe]::NativePet($DesktopId)
if (![Maneki.SoakProbe]::Responsive($window)) { throw '没有可响应的原生宠物窗口。' }
if ($v3 -and ![Maneki.SoakProbe]::Scene($window)) { throw '缺少 v3 试用场景信息。' }
$stream = [IO.File]::Open($target,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
try {
    $writer = [IO.StreamWriter]::new($stream,[Text.UTF8Encoding]::new($false))
    $writer.AutoFlush = $true
    if (!$AllowSleep -and ![Maneki.SoakProbe]::RequireSystem($true)) { throw '无法设置测试期间的电源请求。' }
    $writer.WriteLine(([ordered]@{
        kind='start'; at=[DateTimeOffset]::UtcNow.ToString('o'); seconds=$Seconds; interval=$Interval
        version=$version; hashes=$hashes; desktop=$DesktopId; runtime=$RuntimeId
        profile=$(if ($v3) { 'rust-v3' } else { 'native' })
    } | ConvertTo-Json -Compress))
    $awake = [Maneki.SoakProbe]::Awake()
    $report = [Maneki.UsageProbe]::Observe($DesktopId,$RuntimeId,$Seconds,$Interval,[Action[object]]{
        param($sample)
        # 先取与内存读数相邻的场景，再进行消息探测和健康检查。
        if ($v3) { $scene = [Maneki.SoakProbe]::Scene($window) }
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
        if ($v3) {
            $item.presented = ($scene -shr 18) -band 0xfff
            $item.character = @('unknown','starlight-neko','momo-monkey','taro-dragon')[($scene -shr 16) -band 3]
            $item.edge = ($scene -shr 4) -band 0xfff
            $item.phase = @('unknown','idle','action','overlay','other','fallback')[$scene -band 0xf]
        }
        try {
            $result = Invoke-RestMethod -NoProxy -Uri $healthUri -TimeoutSec 3 -MaximumRedirection 0
            $item.healthy = $result.status -eq 'ok' -and $result.version -ceq $version -and
                (!$v3 -or ($result.instanceId -ceq $health.instanceId -and $result.boundPort -eq $Port))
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
    if (!$AllowSleep) { $null = [Maneki.SoakProbe]::RequireSystem($false) }
    if ($writer) { $writer.Dispose() }
    $stream.Dispose()
    $desktop.Dispose()
    $runtime.Dispose()
}
