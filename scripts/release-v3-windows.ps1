#Requires -Version 5.1
<#
.SYNOPSIS
    Reproducible Windows x64 release packager for Maneki v3 (Pure-Rust).

.DESCRIPTION
    PowerShell 5.1+ and PowerShell 7+ compatible.
    1. Verifies pinned libvpx 1.17.0 notice SHA-256 digests and (if present) all 81 VP9 clips.
    2. Runs workspace Rust tests, VP9 feature tests, clippy -D warnings, and dsh-plugin checks (unless -SkipTests).
    3. Builds release binaries (maneki.exe, maneki-runtime.exe, maneki-desktop.exe with --features vp9 when libvpx is available).
    4. Stages the Official Portable Edition ZIP (with maneki.portable marker + quickstart README.txt).
    5. Compiles the standalone pure-Rust NSIS Setup Installer (when makensis.exe is found on the host).
    6. Packs @maneki-pet/dsh-plugin tarball.
    7. Emits release-v3.json and SHA256SUMS.txt into dist/releases/maneki-<semver>-windows-x64/ and dist/releases/.

.PARAMETER SkipTests
    Skip cargo test / clippy / dsh-plugin tests for fast repackaging.

.PARAMETER SkipBuild
    Reuse existing target\release binaries instead of re-invoking cargo build --release.

.PARAMETER OutputRoot
    Override output root directory (defaults to <repo>\dist\releases).
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [string]$OutputRoot = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Ensure .NET ZipFile API works on both PowerShell 5.1 and 7+
Add-Type -AssemblyName System.IO.Compression.FileSystem

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([System.Environment]::OSVersion.Platform -ne [System.PlatformID]::Win32NT -or -not [System.Environment]::Is64BitOperatingSystem) {
    throw 'release-v3-windows.ps1 requires 64-bit Windows (x64).'
}

function Write-Step([string]$Message) {
    Write-Host "`n==> $Message" -ForegroundColor Cyan
}

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [string]$Label = ''
    )
    $display = if ($Label) { $Label } else { "$FilePath $($Arguments -join ' ')" }
    Write-Host "  $ $display" -ForegroundColor DarkGray
    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed with exit code ${LASTEXITCODE}: $display"
    }
}

function Get-Sha256Hex([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Write-Utf8NoBom([string]$Path, [string]$Content) {
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $utf8NoBom)
}

function Find-MakeNsis {
    $fromPath = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($fromPath -and (Test-Path -LiteralPath $fromPath.Source -PathType Leaf)) {
        return $fromPath.Source
    }
    $candidates = @(
        'C:\Program Files (x86)\NSIS\makensis.exe',
        'C:\Program Files\NSIS\makensis.exe',
        (Join-Path $env:LOCALAPPDATA 'tauri\NSIS\makensis.exe')
    )
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return $candidate
        }
    }
    return $null
}

function Resolve-LibVpxDir {
    if ($env:MANEKI_LIBVPX_DIR) {
        $lib = Join-Path $env:MANEKI_LIBVPX_DIR 'lib\vpx.lib'
        if (Test-Path -LiteralPath $lib -PathType Leaf) {
            return $env:MANEKI_LIBVPX_DIR
        }
    }
    $defaultDir = Join-Path $RepoRoot 'apps\desktop\native\target\vcpkg\installed\x64-windows-static-md'
    if (Test-Path -LiteralPath (Join-Path $defaultDir 'lib\vpx.lib') -PathType Leaf) {
        return $defaultDir
    }
    return $null
}

function Resolve-WorkspaceVersion {
    $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot 'Cargo.toml') -Raw
    if ($cargoToml -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw 'Could not parse [workspace.package].version from Cargo.toml'
}

function Format-ViVersion([string]$Version) {
    if ($Version -match '^(\d+)\.(\d+)\.(\d+)(?:-[A-Za-z]+\.(\d+))?') {
        $b = if ($Matches[4]) { $Matches[4] } else { '0' }
        return "$($Matches[1]).$($Matches[2]).$($Matches[3]).$b"
    }
    return '0.3.0.0'
}

function Get-SemverCore([string]$Version) {
    if ($Version -match '^(\d+\.\d+\.\d+)') {
        return $Matches[1]
    }
    return $Version
}

Push-Location -LiteralPath $RepoRoot
try {
    $Version = Resolve-WorkspaceVersion
    $SemverCore = Get-SemverCore $Version
    $ViVersion = Format-ViVersion $Version

    $GitCommit = (& git rev-parse HEAD).Trim()
    if ($LASTEXITCODE -ne 0) { throw 'git rev-parse HEAD failed' }
    $GitShort = $GitCommit.Substring(0, 7)
    $GitStatusLines = @(& git status --porcelain)
    $GitDirty = ($GitStatusLines.Count -gt 0)

    $LibVpxDir = Resolve-LibVpxDir
    $HasLibVpx = ($null -ne $LibVpxDir)

    $Vp9SourceDir = Join-Path $RepoRoot 'apps\desktop\native\target\vp9'
    $Vp9IndexPath = Join-Path $RepoRoot 'apps\desktop\native\target\vp9-index.json'
    $HasVp9Assets = (Test-Path -LiteralPath $Vp9SourceDir -PathType Container) -and (Test-Path -LiteralPath $Vp9IndexPath -PathType Leaf)
    $IncludeVp9 = $HasLibVpx -and $HasVp9Assets

    Write-Step "Maneki v3 Windows x64 Release Packager (version=$Version, tag=$SemverCore, commit=$GitShort, vp9=$IncludeVp9)"

    # 1. Verify pinned libvpx 1.17.0 & x86inc notices
    Write-Step 'Verifying third-party notices and license files'
    $NoticesDir = Join-Path $RepoRoot 'crates\maneki-render\notices'
    $ExpectedNoticeHashes = [ordered]@{
        'libvpx-LICENSE.txt' = '8267348d5af1262c11d1a08de2f5afc77457755f1ac658627dd9acf71011d615'
        'libvpx-PATENTS.txt' = 'cc3273e0694ea5896145e0677699b53471b03ea43021ddc50e7923fbb9f5023c'
        'x86inc-LICENSE.txt' = '719d8fa235f2068e0ae6d6a7dceb0a7720d7840f0f0ebed29957989e6ded3cd8'
    }
    $NoticeHashes = [ordered]@{}
    foreach ($noticeName in $ExpectedNoticeHashes.Keys) {
        $noticePath = Join-Path $NoticesDir $noticeName
        if (-not (Test-Path -LiteralPath $noticePath -PathType Leaf)) {
            throw "Missing required notice file: $noticePath"
        }
        $actualHash = Get-Sha256Hex $noticePath
        if ($actualHash -ne $ExpectedNoticeHashes[$noticeName]) {
            throw "Notice SHA-256 mismatch for ${noticeName}: expected $($ExpectedNoticeHashes[$noticeName]), got $actualHash"
        }
        $NoticeHashes[$noticeName] = $actualHash
    }
    $AssetLicensePath = Join-Path $RepoRoot 'apps\desktop\public\packs\ASSET-LICENSE.txt'
    if (-not (Test-Path -LiteralPath $AssetLicensePath -PathType Leaf)) {
        throw "Missing ASSET-LICENSE.txt at $AssetLicensePath"
    }
    $NoticeHashes['ASSET-LICENSE.txt'] = Get-Sha256Hex $AssetLicensePath

    # 2. Validation gate (unless -SkipTests)
    if (-not $SkipTests) {
        Write-Step 'Running Rust workspace tests and clippy gate'
        Invoke-Checked cargo @('test', '--workspace', '--locked')
        if ($HasLibVpx) {
            Invoke-Checked cargo @('test', '-p', 'maneki-render', '--features', 'vp9', '--locked')
            Invoke-Checked cargo @('test', '-p', 'maneki-desktop', '--features', 'vp9', '--locked')
        }
        Invoke-Checked cargo @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings')
        if ($HasLibVpx) {
            Invoke-Checked cargo @('clippy', '-p', 'maneki-render', '-p', 'maneki-desktop', '--features', 'vp9', '--all-targets', '--', '-D', 'warnings')
        }
    } else {
        Write-Step 'Skipping Rust tests/clippy (-SkipTests)'
    }

    # 3. Build release binaries
    if (-not $SkipBuild) {
        Write-Step 'Building Pure-Rust v3 release binaries'
        Invoke-Checked cargo @('build', '--release', '--locked', '-p', 'maneki-cli', '-p', 'maneki-runtime')
        if ($HasLibVpx) {
            Invoke-Checked cargo @('build', '--release', '--locked', '-p', 'maneki-desktop', '--features', 'vp9')
        } else {
            Write-Warning 'Static libvpx 1.17.0 not found; building maneki-desktop without --features vp9 (portrait fallback mode).'
            Invoke-Checked cargo @('build', '--release', '--locked', '-p', 'maneki-desktop')
        }
    } else {
        Write-Step 'Reusing prebuilt target\release binaries (-SkipBuild)'
    }

    $TargetRelease = Join-Path $RepoRoot 'target\release'
    $RequiredBins = @('maneki-desktop.exe', 'maneki-runtime.exe', 'maneki.exe')
    $BinarySizes = [ordered]@{}
    foreach ($binName in $RequiredBins) {
        $binPath = Join-Path $TargetRelease $binName
        if (-not (Test-Path -LiteralPath $binPath -PathType Leaf)) {
            throw "Missing release binary: $binPath"
        }
        $BinarySizes[$binName] = (Get-Item -LiteralPath $binPath).Length
    }

    # 4. Validate and pack apps/dsh-plugin
    Write-Step 'Validating @maneki-pet/dsh-plugin'
    $DshPkg = Get-Content -LiteralPath (Join-Path $RepoRoot 'apps\dsh-plugin\package.json') -Raw | ConvertFrom-Json
    $DshVersion = [string]$DshPkg.version
    Invoke-Checked pnpm @('--filter', '@maneki-pet/dsh-plugin...', 'build')
    if (-not $SkipTests) {
        Invoke-Checked pnpm @('--filter', '@maneki-pet/dsh-plugin...', 'typecheck')
        Invoke-Checked pnpm @('--filter', '@maneki-pet/dsh-plugin...', 'test')
    }

    # 5. Prepare output directories
    $ReleasesBase = if ($OutputRoot) { $OutputRoot } else { Join-Path $RepoRoot 'dist\releases' }
    $ReleaseDirName = "maneki-$SemverCore-windows-x64"
    $ReleaseDir = Join-Path $ReleasesBase $ReleaseDirName
    $StageRoot = Join-Path $RepoRoot "dist\stage-v3-$SemverCore"
    $PortableStage = Join-Path $StageRoot "Maneki-$SemverCore-windows-x64-portable"
    $InstallerStage = Join-Path $StageRoot 'installer-payload'

    foreach ($dir in @($ReleaseDir, $StageRoot)) {
        if (Test-Path -LiteralPath $dir) {
            Remove-Item -LiteralPath $dir -Recurse -Force
        }
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    New-Item -ItemType Directory -Force -Path $InstallerStage | Out-Null

    # 6. Stage canonical payload (binaries, shim, variants, packs, notices, optional verified VP9 clips)
    Write-Step 'Staging canonical pure-Rust payload and verifying asset integrity'
    foreach ($binName in $RequiredBins) {
        Copy-Item -LiteralPath (Join-Path $TargetRelease $binName) -Destination (Join-Path $InstallerStage $binName) -Force
    }
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'installer\maneki.cmd') -Destination (Join-Path $InstallerStage 'maneki.cmd') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination (Join-Path $InstallerStage 'LICENSE.txt') -Force

    New-Item -ItemType Directory -Force -Path (Join-Path $InstallerStage 'variants') | Out-Null
    $VariantsCount = 0
    foreach ($portrait in @('starlight.png', 'monkey.png', 'dragon.png')) {
        $src = Join-Path $RepoRoot "apps\desktop\public\variants\$portrait"
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
            throw "Missing required character portrait: $src"
        }
        Copy-Item -LiteralPath $src -Destination (Join-Path $InstallerStage "variants\$portrait") -Force
        $VariantsCount++
    }

    New-Item -ItemType Directory -Force -Path (Join-Path $InstallerStage 'packs') | Out-Null
    Copy-Item -LiteralPath $AssetLicensePath -Destination (Join-Path $InstallerStage 'packs\ASSET-LICENSE.txt') -Force

    New-Item -ItemType Directory -Force -Path (Join-Path $InstallerStage 'notices') | Out-Null
    foreach ($noticeName in $ExpectedNoticeHashes.Keys) {
        Copy-Item -LiteralPath (Join-Path $NoticesDir $noticeName) -Destination (Join-Path $InstallerStage "notices\$noticeName") -Force
    }

    $Vp9ClipCount = 0
    $Vp9TotalBytes = [int64]0
    if ($IncludeVp9) {
        $Vp9DstDir = Join-Path $InstallerStage 'vp9'
        New-Item -ItemType Directory -Force -Path $Vp9DstDir | Out-Null
        Copy-Item -LiteralPath $Vp9IndexPath -Destination (Join-Path $Vp9DstDir 'vp9-index.json') -Force

        $vp9IndexObj = Get-Content -LiteralPath $Vp9IndexPath -Raw | ConvertFrom-Json
        foreach ($charProp in $vp9IndexObj.PSObject.Properties) {
            $charId = $charProp.Name
            foreach ($clipProp in $charProp.Value.PSObject.Properties) {
                $clipId = $clipProp.Name
                $meta = $clipProp.Value
                $fileName = "$charId.$clipId.vp9"
                $srcClip = Join-Path $Vp9SourceDir $fileName
                if (-not (Test-Path -LiteralPath $srcClip -PathType Leaf)) {
                    throw "Missing VP9 clip listed in vp9-index.json: $srcClip"
                }
                $actualBytes = (Get-Item -LiteralPath $srcClip).Length
                if ($actualBytes -ne [int64]$meta.bytes) {
                    throw "VP9 size mismatch for ${fileName}: expected $($meta.bytes), got $actualBytes"
                }
                $actualDigest = Get-Sha256Hex $srcClip
                if ($actualDigest -ne ([string]$meta.sha256).ToLowerInvariant()) {
                    throw "VP9 SHA-256 mismatch for ${fileName}: expected $($meta.sha256), got $actualDigest"
                }
                Copy-Item -LiteralPath $srcClip -Destination (Join-Path $Vp9DstDir $fileName) -Force
                $Vp9ClipCount++
                $Vp9TotalBytes += $actualBytes
            }
        }
        Write-Host "  Verified $Vp9ClipCount VP9+alpha clips ($([Math]::Round($Vp9TotalBytes / 1MB, 2)) MiB)" -ForegroundColor Green
    } else {
        Write-Warning 'VP9 clips not bundled (requires both static libvpx and apps/desktop/native/target/vp9).'
    }

    # 7. Build Official Portable Edition ZIP
    Write-Step 'Building Official Portable Edition ZIP'
    Copy-Item -LiteralPath $InstallerStage -Destination $PortableStage -Recurse -Force
    Write-Utf8NoBom (Join-Path $PortableStage 'maneki.portable') "portable=1`n"
    $PortableReadme = @"
Maneki 小招 v3 ($Version) · Windows x64 官方便携版 (Portable Edition)
====================================================================

快速开始 (Quick Start):
1. 将本压缩包完整解压至任意本地目录（保留目录内的 maneki.portable 标记文件）。
2. 双击 maneki-desktop.exe 即可唤醒小招。
3. 便携模式不写入注册表、不修改用户 PATH、不设置开机自启，所有数据与凭证
   均保存在当前目录的 .\data\ 下，删除文件夹即可干净卸载。

常用命令行 (CLI):
- .\maneki.cmd doctor                 本机健康自检（只读）
- .\maneki.cmd setup codex            接入 Codex 守夜 Hook
- .\maneki.cmd setup claude-code      接入 Claude Code 守夜 Hook
- .\maneki.cmd test-ping --host codex 端到端测试招手验证
- .\maneki.cmd graceful-stop          优雅停止共享本机 Runtime

开源与素材声明:
- LICENSE.txt                         Maneki MIT 许可证
- packs\ASSET-LICENSE.txt             角色动作素材声明
- notices\                            libvpx 1.17.0 / x86inc 许可证与专利声明
"@
    Write-Utf8NoBom (Join-Path $PortableStage 'README.txt') $PortableReadme

    $PortableZipName = "Maneki-$SemverCore-windows-x64-portable.zip"
    $PortableZipPath = Join-Path $ReleaseDir $PortableZipName
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $PortableStage,
        $PortableZipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )
    Write-Host "  Portable ZIP: $PortableZipPath ($([Math]::Round((Get-Item -LiteralPath $PortableZipPath).Length / 1MB, 2)) MiB)" -ForegroundColor Green

    # 8. Compile Pure-Rust NSIS Setup Installer (if makensis.exe is available)
    $MakeNsis = Find-MakeNsis
    $SetupExeName = "Maneki-$SemverCore-windows-x64-setup.exe"
    $SetupExePath = Join-Path $ReleaseDir $SetupExeName
    $InstallerBuilt = $false
    if ($MakeNsis) {
        Write-Step "Compiling Pure-Rust NSIS Installer via $MakeNsis"
        $nsisArgs = @(
            '/INPUTCHARSET', 'UTF8',
            "/DVERSION=$Version",
            "/DVI_VERSION=$ViVersion",
            "/DSTAGE_DIR=$InstallerStage",
            "/DOUT_FILE=$SetupExePath",
            "/DINCLUDE_VP9=$(if ($IncludeVp9) { '1' } else { '0' })"
        )
        $iconPath = Join-Path $RepoRoot 'apps\desktop\src-tauri\icons\icon.ico'
        if (Test-Path -LiteralPath $iconPath -PathType Leaf) {
            $nsisArgs += "/DICON_FILE=$iconPath"
        }
        $nsisArgs += (Join-Path $RepoRoot 'installer\maneki-v3.nsi')
        Invoke-Checked $MakeNsis $nsisArgs 'makensis installer/maneki-v3.nsi'
        if (-not (Test-Path -LiteralPath $SetupExePath -PathType Leaf)) {
            throw "NSIS reported success but installer was not created at $SetupExePath"
        }
        $InstallerBuilt = $true
        Write-Host "  Setup EXE: $SetupExePath ($([Math]::Round((Get-Item -LiteralPath $SetupExePath).Length / 1MB, 2)) MiB)" -ForegroundColor Green
    } else {
        Write-Warning 'makensis.exe not found in PATH, Program Files (x86)\NSIS, or %LOCALAPPDATA%\tauri\NSIS — skipping NSIS setup build.'
    }

    # 9. Pack @maneki-pet/dsh-plugin tarball + copy docs & license
    Write-Step 'Packing @maneki-pet/dsh-plugin and release documentation'
    Invoke-Checked pnpm @('--filter', '@maneki-pet/dsh-plugin', 'pack', '--pack-destination', $ReleaseDir)
    $DshTarballName = "maneki-pet-dsh-plugin-$DshVersion.tgz"
    if (-not (Test-Path -LiteralPath (Join-Path $ReleaseDir $DshTarballName) -PathType Leaf)) {
        throw "Expected packed dsh-plugin tarball missing: $DshTarballName"
    }
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'docs\install-windows.md') -Destination (Join-Path $ReleaseDir 'INSTALL.zh-CN.md') -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot 'LICENSE') -Destination (Join-Path $ReleaseDir 'LICENSE.txt') -Force

    # 10. Emit release-v3.json and SHA256SUMS.txt
    Write-Step 'Computing SHA-256 checksums and emitting release-v3.json'
    $releaseFiles = Get-ChildItem -LiteralPath $ReleaseDir -File | Sort-Object Name
    $manifestFiles = @()
    foreach ($f in $releaseFiles) {
        $manifestFiles += [ordered]@{
            name   = $f.Name
            bytes  = $f.Length
            mib    = [Math]::Round($f.Length / 1MB, 2)
            sha256 = Get-Sha256Hex $f.FullName
        }
    }

    $coreBinsBytes = [int64]$BinarySizes['maneki-desktop.exe'] + [int64]$BinarySizes['maneki-runtime.exe'] + [int64]$BinarySizes['maneki.exe']
    $metadata = [ordered]@{
        schemaVersion    = 3
        product          = 'Maneki'
        version          = $Version
        releaseTag       = $SemverCore
        platform         = 'windows-x64'
        architecture     = 'pure-rust-v3'
        signed           = $false
        generatedAt      = [DateTime]::UtcNow.ToString('o')
        gitCommit        = $GitCommit
        gitShort         = $GitShort
        gitDirty         = $GitDirty
        vp9Enabled       = $IncludeVp9
        installerBuilt   = $InstallerBuilt
        dshPluginVersion = $DshVersion
        binaries         = [ordered]@{
            totalBytes = $coreBinsBytes
            totalMib   = [Math]::Round($coreBinsBytes / 1MB, 2)
            sizes      = $BinarySizes
        }
        assets           = [ordered]@{
            portraitsCount = $VariantsCount
            vp9ClipsCount  = $Vp9ClipCount
            vp9TotalBytes  = $Vp9TotalBytes
            vp9TotalMib    = [Math]::Round($Vp9TotalBytes / 1MB, 2)
        }
        noticeHashes     = $NoticeHashes
        files            = $manifestFiles
    }

    $metadataJson = ($metadata | ConvertTo-Json -Depth 6) + "`n"
    $ReleaseJsonPath = Join-Path $ReleaseDir 'release-v3.json'
    Write-Utf8NoBom $ReleaseJsonPath $metadataJson

    $checksumLines = @()
    foreach ($entry in $manifestFiles) {
        $checksumLines += "$($entry.sha256)  $($entry.name)"
    }
    $checksumLines += "$(Get-Sha256Hex $ReleaseJsonPath)  release-v3.json"
    $Sha256SumsPath = Join-Path $ReleaseDir 'SHA256SUMS.txt'
    Write-Utf8NoBom $Sha256SumsPath (($checksumLines -join "`n") + "`n")

    # Also mirror top-level release-v3.json & SHA256SUMS.txt in dist/releases/ for convenience
    Write-Utf8NoBom (Join-Path $ReleasesBase 'release-v3.json') $metadataJson
    $topSums = @()
    foreach ($entry in $manifestFiles) {
        $topSums += "$($entry.sha256)  $ReleaseDirName/$($entry.name)"
    }
    $topSums += "$(Get-Sha256Hex $ReleaseJsonPath)  $ReleaseDirName/release-v3.json"
    Write-Utf8NoBom (Join-Path $ReleasesBase 'SHA256SUMS.txt') (($topSums -join "`n") + "`n")

    # Clean up temporary staging folder
    if (Test-Path -LiteralPath $StageRoot) {
        Remove-Item -LiteralPath $StageRoot -Recurse -Force
    }

    Write-Step "Release artifacts ready in $ReleaseDir"
    foreach ($entry in $manifestFiles) {
        Write-Host ("  {0,-44} {1,8:N2} MiB  {2}" -f $entry.name, $entry.mib, $entry.sha256.Substring(0, 16))
    }
}
finally {
    Pop-Location
}
