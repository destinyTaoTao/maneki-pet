#Requires -Version 7.0
# vcpkg 将依赖下载、编译和缓存到忽略目录。仅供 Windows x64 构建，运行时无下载。
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw '需要 Windows x64 与 PowerShell 7。' }
$desktop = Join-Path (Split-Path -Parent $PSScriptRoot) 'apps/desktop/native'
$root = Join-Path $desktop 'target/vcpkg'
$revision = '42b4d1e6837c17c1208345c539dc3589fa184084'
$licenses = @{
  'libvpx-LICENSE.txt' = '8267348D5AF1262C11D1A08DE2F5AFC77457755F1AC658627DD9ACF71011D615'
  'libvpx-PATENTS.txt' = 'CC3273E0694EA5896145E0677699B53471B03EA43021DDC50E7923FBB9F5023C'
  'x86inc-LICENSE.txt' = '719D8FA235F2068E0AE6D6A7DCEB0A7720D7840F0F0EBED29957989E6DED3CD8'
}
foreach ($name in $licenses.Keys) {
    if ((Get-FileHash -LiteralPath "$desktop/notices/$name").Hash -ne $licenses[$name]) {
        throw "libvpx 1.17.0 的发行声明与上游不符。"
    }
}

function Invoke-VpxGit([string[]]$Arguments) {
    & git -c core.autocrlf=false @Arguments
    if ($LASTEXITCODE) { throw '准备 vcpkg 失败。' }
}

$previousRoot = $env:VCPKG_ROOT
$previousMetrics = $env:VCPKG_DISABLE_METRICS
try {
    $env:VCPKG_ROOT = $root
    $env:VCPKG_DISABLE_METRICS = '1'
    if (!(Test-Path -LiteralPath $root)) { Invoke-VpxGit @('init','-q',$root) }
    if (!(Test-Path -LiteralPath "$root/.git") -or ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'vcpkg 构建目录不符合预期。'
    }
    $head = git -C $root rev-parse --verify --quiet HEAD
    if (!$head) {
        Invoke-VpxGit @('-C',$root,'fetch','-q','--depth=1','https://github.com/microsoft/vcpkg.git',$revision)
        Invoke-VpxGit @('-C',$root,'checkout','-q','--detach',$revision)
    }
    if ((Invoke-VpxGit @('-C',$root,'rev-parse','HEAD')) -cne $revision -or
        (Invoke-VpxGit @('-C',$root,'status','--porcelain','--untracked-files=no'))) {
        throw 'vcpkg 版本或源文件已变化。请检查原生构建目录。'
    }
    $port = Get-Content -Raw -LiteralPath "$root/ports/libvpx/vcpkg.json" | ConvertFrom-Json
    if ($port.version -cne '1.17.0' -or $port.license -cne 'BSD-3-Clause AND ISC') { throw '请复核 libvpx 版本和许可。' }
    if (!(Test-Path -LiteralPath "$root/vcpkg.exe")) {
        & "$root/bootstrap-vcpkg.bat" -disableMetrics
        if ($LASTEXITCODE) { throw 'vcpkg 初始化失败。' }
    }
    & "$root/vcpkg.exe" install libvpx:x64-windows-static-md --classic --no-print-usage --disable-metrics
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath "$root/installed/x64-windows-static-md/lib/vpx.lib")) {
        throw '未生成静态 libvpx。'
    }
} finally {
    $env:VCPKG_ROOT = $previousRoot
    $env:VCPKG_DISABLE_METRICS = $previousMetrics
}
