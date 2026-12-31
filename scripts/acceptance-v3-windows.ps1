#Requires -Version 5.1
<#
.SYNOPSIS
    Automated Isolated Windows x64 E2E Acceptance Suite for Maneki v3 (Pure-Rust).

.DESCRIPTION
    PowerShell 5.1+ and PowerShell 7+ compatible.
    NEVER touches the user's daily %APPDATA%\com.manekipet.desktop, %LOCALAPPDATA%\Maneki,
    HKCU\Environment\Path, daily Run entry, or daily Uninstall registry entry.
    Verifies a pre-flight & post-flight integrity snapshot of all daily host state.

    Tests staged release artifacts end-to-end across 6 suites:
      1. Portable mode isolation (maneki.portable -> ./data/runtime.db, zero registry writes)
      2. Core daemon & memory budget (total < 30 MiB, runtime < 12 MiB, WebView2 == 0, SQLite healthy)
      3. Closed-loop CLI / Hook (10x latency p95 < 200 ms) / Doctor / Test-Ping (< 100 ms) /
         Diagnostics (schema + zero secret leak) / Legacy alpha.10 compat / Live MCP stdio JSON-RPC
      4. dsh-plugin wire compatibility (--assistant status + POST /v1/observations/sessions 202 + 3 headers)
      5. Graceful shutdown & lock cleanup (graceful-stop -> runtime.lock gone -> --assistant status stopped)
      6. NSIS isolated silent install -> live upgrade w/ backup -> silent uninstall preserving user data

.PARAMETER ReleaseDir
    Path to staged release directory (defaults to <repo>\dist\releases\maneki-0.3.0-windows-x64).

.PARAMETER ReportPath
    Optional path to write structured JSON acceptance report.

.PARAMETER KeepTemp
    Preserve isolated temporary workspace for debugging.
#>
[CmdletBinding()]
param(
    [string]$ReleaseDir = '',
    [string]$ReportPath = '',
    [switch]$KeepTemp
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.Net.Http

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([System.Environment]::OSVersion.Platform -ne [System.PlatformID]::Win32NT) {
    throw 'acceptance-v3-windows.ps1 requires Windows.'
}

if (-not $ReleaseDir) {
    $ReleaseDir = Join-Path $RepoRoot 'dist\releases\maneki-0.3.0-windows-x64'
}
if (-not (Test-Path -LiteralPath $ReleaseDir -PathType Container)) {
    throw "Release directory not found: $ReleaseDir. Run scripts/release-v3-windows.ps1 first."
}
if (-not $ReportPath) {
    $ReportPath = Join-Path $ReleaseDir 'acceptance-v3-report.json'
}

function Write-Suite([string]$Name) {
    Write-Host "`n[SUITE] $Name" -ForegroundColor Cyan
}

function Write-Pass([string]$Detail) {
    Write-Host "  [PASS] $Detail" -ForegroundColor Green
}

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) {
        throw "ASSERTION FAILED: $Message"
    }
}

function Get-FreeLoopbackPort {
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try {
        return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
    } finally {
        $listener.Stop()
    }
}

function Get-Sha256OrNull([string]$Path) {
    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    return $null
}

function Get-RegValueOrNull([string]$SubKey, [string]$ValueName) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($SubKey, $false)
    if ($null -eq $key) { return $null }
    try {
        if (-not ($key.GetValueNames() -contains $ValueName)) { return $null }
        return [string]$key.GetValue($ValueName, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $key.Close()
    }
}

function Get-DailyHostSnapshot {
    $dailyInstallJson = Join-Path $env:APPDATA 'com.manekipet.desktop\installation.json'
    return [ordered]@{
        installationJsonSha = Get-Sha256OrNull $dailyInstallJson
        userPath            = Get-RegValueOrNull 'Environment' 'Path'
        runManeki           = Get-RegValueOrNull 'Software\Microsoft\Windows\CurrentVersion\Run' 'Maneki'
        uninstallManekiVer  = Get-RegValueOrNull 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Maneki' 'DisplayVersion'
        uninstallManekiLoc  = Get-RegValueOrNull 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Maneki' 'InstallLocation'
    }
}

function Invoke-NativeProcess {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [string[]]$Arguments = @(),
        [hashtable]$Environment = @{},
        [string]$StdinText = $null,
        [int]$TimeoutMs = 20000
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ($null -ne $StdinText) {
        $psi.RedirectStandardInput = $true
    }
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8

    $quotedArgs = @()
    foreach ($a in $Arguments) {
        if ($a -eq '' -or $a -match '[\s"]') {
            $escaped = $a -replace '(\\*)"', '$1$1\"'
            $escaped = $escaped -replace '(\\+)$', '$1$1'
            $quotedArgs += ('"' + $escaped + '"')
        } else {
            $quotedArgs += $a
        }
    }
    $psi.Arguments = ($quotedArgs -join ' ')

    foreach ($k in $Environment.Keys) {
        $psi.EnvironmentVariables[$k] = [string]$Environment[$k]
    }

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    [void]$proc.Start()
    try {
        if ($null -ne $StdinText) {
            $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
            $writer = New-Object System.IO.StreamWriter($proc.StandardInput.BaseStream, $utf8NoBom)
            $writer.Write($StdinText)
            $writer.Flush()
            $writer.Close()
        }
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        $exited = $proc.WaitForExit($TimeoutMs)
        $sw.Stop()
        if (-not $exited) {
            try { $proc.Kill() } catch {}
            throw "Process timed out after ${TimeoutMs}ms: $FilePath $($psi.Arguments)"
        }
        [void]$proc.WaitForExit()
        return [ordered]@{
            exitCode  = $proc.ExitCode
            stdout    = $stdoutTask.GetAwaiter().GetResult()
            stderr    = $stderrTask.GetAwaiter().GetResult()
            elapsedMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 2)
        }
    } finally {
        $proc.Dispose()
    }
}

function Start-IsolatedRuntime {
    param(
        [Parameter(Mandatory = $true)][string]$RuntimeExe,
        [Parameter(Mandatory = $true)][int]$Port,
        [string]$ConfigDir = ''
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $RuntimeExe
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    if ($ConfigDir) {
        $psi.Arguments = "--config-dir `"$ConfigDir`" --port $Port"
    } else {
        $psi.Arguments = "--port $Port"
    }
    $proc = [System.Diagnostics.Process]::Start($psi)
    $script:SpawnedProcesses.Add($proc) | Out-Null

    # Wait for loopback /v1/health to respond
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    $httpClient = New-Object System.Net.Http.HttpClient
    $httpClient.Timeout = [TimeSpan]::FromSeconds(1)
    try {
        while ([DateTime]::UtcNow -lt $deadline) {
            if ($proc.HasExited) {
                throw "maneki-runtime.exe exited prematurely with code $($proc.ExitCode)"
            }
            try {
                $resp = $httpClient.GetAsync("http://127.0.0.1:$Port/v1/health").GetAwaiter().GetResult()
                if ([int]$resp.StatusCode -eq 200) {
                    return $proc
                }
            } catch {
                Start-Sleep -Milliseconds 80
            }
        }
        throw "Timed out waiting for maneki-runtime.exe on 127.0.0.1:$Port"
    } finally {
        $httpClient.Dispose()
    }
}

function Get-Percentile([double[]]$SortedValues, [double]$Percent) {
    if ($SortedValues.Count -eq 0) { return 0.0 }
    $idx = [int][Math]::Ceiling(($Percent / 100.0) * $SortedValues.Count) - 1
    if ($idx -lt 0) { $idx = 0 }
    if ($idx -ge $SortedValues.Count) { $idx = $SortedValues.Count - 1 }
    return [Math]::Round($SortedValues[$idx], 2)
}

function Count-WebView2Children([int[]]$ParentPids) {
    $all = @(Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction SilentlyContinue)
    if ($all.Count -eq 0) { return 0 }
    $set = New-Object 'System.Collections.Generic.HashSet[int]'
    foreach ($p in $ParentPids) { [void]$set.Add($p) }
    $count = 0
    foreach ($proc in $all) {
        if ($set.Contains([int]$proc.ParentProcessId)) {
            $count++
        }
    }
    return $count
}

$TempRoot = Join-Path $env:TEMP ("maneki-v3-accept-" + [Guid]::NewGuid().ToString('N').Substring(0, 12))
New-Item -ItemType Directory -Force -Path $TempRoot | Out-Null
$script:SpawnedProcesses = New-Object System.Collections.ArrayList

$PreFlight = Get-DailyHostSnapshot
$Results = [ordered]@{
    schemaVersion = 1
    timestampUtc  = [DateTime]::UtcNow.ToString('o')
    releaseDir    = $ReleaseDir
    ok            = $false
    suites        = [ordered]@{}
}

try {
    # Locate release artifacts
    $PortableZip = Get-ChildItem -LiteralPath $ReleaseDir -Filter 'Maneki-*-windows-x64-portable.zip' | Select-Object -First 1
    Assert-True ($null -ne $PortableZip) "Portable ZIP not found in $ReleaseDir"
    $SetupExe = Get-ChildItem -LiteralPath $ReleaseDir -Filter 'Maneki-*-windows-x64-setup.exe' | Select-Object -First 1

    # =========================================================================
    # SUITE 1: Portable Mode Isolation
    # =========================================================================
    Write-Suite '1. Portable Mode Isolation'
    $PortableDir = Join-Path $TempRoot 'portable-run'
    [System.IO.Compression.ZipFile]::ExtractToDirectory($PortableZip.FullName, $PortableDir)

    foreach ($req in @('maneki.portable', 'maneki-desktop.exe', 'maneki-runtime.exe', 'maneki.exe', 'maneki.cmd', 'README.txt', 'LICENSE.txt', 'variants\starlight.png', 'variants\monkey.png', 'variants\dragon.png', 'packs\ASSET-LICENSE.txt', 'notices\libvpx-LICENSE.txt', 'notices\libvpx-PATENTS.txt', 'notices\x86inc-LICENSE.txt')) {
        Assert-True (Test-Path -LiteralPath (Join-Path $PortableDir $req)) "Portable archive missing required file: $req"
    }
    $releaseMetaPath = Join-Path $ReleaseDir 'release-v3.json'
    $expectVp9 = $false
    if (Test-Path -LiteralPath $releaseMetaPath -PathType Leaf) {
        $relMeta = Get-Content -LiteralPath $releaseMetaPath -Raw | ConvertFrom-Json
        $expectVp9 = [bool]$relMeta.vp9Enabled
    }
    if ($expectVp9) {
        Assert-True (Test-Path -LiteralPath (Join-Path $PortableDir 'vp9\vp9-index.json') -PathType Leaf) 'Portable archive missing vp9\vp9-index.json'
        $portVp9Count = @(Get-ChildItem -LiteralPath (Join-Path $PortableDir 'vp9') -Filter '*.vp9').Count
        Assert-True ($portVp9Count -eq 81) "Expected 81 VP9 clips in portable archive, found $portVp9Count"
    }

    $Port1 = Get-FreeLoopbackPort
    $PortRtExe = Join-Path $PortableDir 'maneki-runtime.exe'
    $PortCliExe = Join-Path $PortableDir 'maneki.exe'
    $PortProc = Start-IsolatedRuntime -RuntimeExe $PortRtExe -Port $Port1

    $PortDataDir = Join-Path $PortableDir 'data'
    Assert-True (Test-Path -LiteralPath (Join-Path $PortDataDir 'runtime.db') -PathType Leaf) 'Portable mode did not create .\data\runtime.db'
    Assert-True (Test-Path -LiteralPath (Join-Path $PortDataDir 'root-token') -PathType Leaf) 'Portable mode did not create .\data\root-token'
    Assert-True (Test-Path -LiteralPath (Join-Path $PortDataDir 'runtime.lock') -PathType Leaf) 'Portable mode did not create .\data\runtime.lock'

    $midSnap = Get-DailyHostSnapshot
    Assert-True ($midSnap.userPath -eq $PreFlight.userPath) 'Portable mode mutated user PATH!'
    Assert-True ($midSnap.runManeki -eq $PreFlight.runManeki) 'Portable mode mutated HKCU Run!'
    Assert-True ($midSnap.installationJsonSha -eq $PreFlight.installationJsonSha) 'Portable mode mutated daily installation.json!'

    $stopRes1 = Invoke-NativeProcess -FilePath $PortCliExe -Arguments @('graceful-stop', '--port', "$Port1", '--timeout-ms', '5000')
    Assert-True ($stopRes1.exitCode -eq 0) "Portable graceful-stop failed: $($stopRes1.stderr)"
    [void]$PortProc.WaitForExit(5000)
    Assert-True $PortProc.HasExited 'Portable maneki-runtime.exe did not exit cleanly'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $PortDataDir 'runtime.lock'))) 'Portable runtime.lock still exists after graceful-stop'

    $Results.suites.portableIsolation = [ordered]@{
        passed         = $true
        port           = $Port1
        dataDbCreated  = $true
        registryClean  = $true
        lockCleanedUp  = $true
    }
    Write-Pass "Portable ZIP extracted, ./data/runtime.db isolated on port $Port1, zero registry mutation, graceful-stop cleaned lock."

    # =========================================================================
    # SUITE 2: Core Daemon & Memory Budget
    # =========================================================================
    Write-Suite '2. Core Daemon & Memory Budget'
    $BinDir = Join-Path $TempRoot 'e2e-bin'
    Copy-Item -LiteralPath $PortableDir -Destination $BinDir -Recurse -Force
    Remove-Item -LiteralPath (Join-Path $BinDir 'maneki.portable') -Force
    if (Test-Path -LiteralPath (Join-Path $BinDir 'data')) {
        Remove-Item -LiteralPath (Join-Path $BinDir 'data') -Recurse -Force
    }

    $AppDir = Join-Path $TempRoot 'e2e-appdata'
    $RtDir = Join-Path $AppDir 'runtime'
    New-Item -ItemType Directory -Force -Path $RtDir | Out-Null

    $DesktopExe = Join-Path $BinDir 'maneki-desktop.exe'
    $RuntimeExe = Join-Path $BinDir 'maneki-runtime.exe'
    $CliExe = Join-Path $BinDir 'maneki.exe'
    $Port2 = Get-FreeLoopbackPort

    $RtProc = Start-IsolatedRuntime -RuntimeExe $RuntimeExe -Port $Port2 -ConfigDir $RtDir
    $smokeRes = Invoke-NativeProcess -FilePath $DesktopExe -Arguments @('--smoke-test', '--config-dir', $RtDir, '--port', "$Port2")
    Assert-True ($smokeRes.exitCode -eq 0) "maneki-desktop --smoke-test failed (code $($smokeRes.exitCode)): $($smokeRes.stderr)"
    $smoke = $smokeRes.stdout.Trim() | ConvertFrom-Json
    $wv2Count = Count-WebView2Children @($RtProc.Id)

    Assert-True ([bool]$smoke.ok) 'smoke-test reported ok != true'
    Assert-True ([bool]$smoke.sqliteHealthy) 'smoke-test reported sqliteHealthy != true'
    Assert-True ([double]$smoke.runtimePrivateMib -lt 12.0) "Runtime private RAM $($smoke.runtimePrivateMib) MiB >= 12 MiB budget"
    Assert-True ([double]$smoke.totalPrivateMib -lt 30.0) "Total private RAM $($smoke.totalPrivateMib) MiB >= 30 MiB budget"
    Assert-True ($wv2Count -eq 0) "Detected $wv2Count WebView2 child processes (budget is 0)"

    $Results.suites.daemonAndMemory = [ordered]@{
        passed            = $true
        port              = $Port2
        runtimeVersion    = $smoke.runtimeVersion
        desktopPrivateMib = [double]$smoke.desktopPrivateMib
        runtimePrivateMib = [double]$smoke.runtimePrivateMib
        totalPrivateMib   = [double]$smoke.totalPrivateMib
        webview2Processes = $wv2Count
        sqliteHealthy     = [bool]$smoke.sqliteHealthy
    }
    Write-Pass "Smoke test passed: total=$($smoke.totalPrivateMib) MiB (<30), runtime=$($smoke.runtimePrivateMib) MiB (<12), desktop=$($smoke.desktopPrivateMib) MiB, WebView2=0, SQLite healthy."

    # =========================================================================
    # SUITE 3: Closed-Loop CLI / Hook / Doctor / Test-Ping / Legacy Compat / MCP
    # =========================================================================
    Write-Suite '3. Closed-Loop CLI / Hook / Doctor / Test-Ping / Legacy Compat / MCP'
    $IsoEnv = @{
        'MANEKI_CONFIG_DIR'   = $RtDir
        'MANEKI_RUNTIME_PORT' = "$Port2"
        'MANEKI_RUNTIME_URL'  = "http://127.0.0.1:$Port2"
    }

    # 3a. Pair codex-watchdog
    $pairWatchRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('pair', 'codex-watchdog', '--preset', 'watchdog', '--config-dir', $RtDir, '--port', "$Port2") -Environment $IsoEnv
    Assert-True ($pairWatchRes.exitCode -eq 0) "pair codex-watchdog failed: $($pairWatchRes.stderr)"
    $pairWatch = $pairWatchRes.stdout | ConvertFrom-Json
    Assert-True (Test-Path -LiteralPath $pairWatch.tokenFile -PathType Leaf) 'codex-watchdog tokenFile missing'
    $codexCred = Get-Content -LiteralPath $pairWatch.tokenFile -Raw | ConvertFrom-Json
    Assert-True ($pairWatchRes.stdout -notmatch [Regex]::Escape($codexCred.token)) 'Raw token leaked in pair stdout!'
    Write-Pass "Paired codex-watchdog (token hidden from stdout)."

    # 3b. Pair test-bot --preset bot --mcp-config
    $pairBotRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('pair', 'test-bot', '--preset', 'bot', '--mcp-config', '--config-dir', $RtDir, '--port', "$Port2") -Environment $IsoEnv
    Assert-True ($pairBotRes.exitCode -eq 0) "pair test-bot --mcp-config failed: $($pairBotRes.stderr)"
    $mcpCfg = $pairBotRes.stdout | ConvertFrom-Json
    $botTokenFile = [string]$mcpCfg.env.MANEKI_TOKEN_FILE
    Assert-True (Test-Path -LiteralPath $botTokenFile -PathType Leaf) 'test-bot tokenFile missing'
    $botCred = Get-Content -LiteralPath $botTokenFile -Raw | ConvertFrom-Json
    Assert-True ($pairBotRes.stdout -notmatch [Regex]::Escape($botCred.token)) 'SECURITY VIOLATION: raw token appeared in --mcp-config stdout!'
    Assert-True (@($mcpCfg.args) -contains 'mcp') '--mcp-config args missing "mcp"'
    Write-Pass "Paired test-bot (--mcp-config valid JSON, zero raw token in stdout)."

    # 3c. Hook codex x10 latency measurement
    $hookLatencies = New-Object 'System.Collections.Generic.List[double]'
    $hookSession = [Guid]::NewGuid().ToString()
    for ($n = 1; $n -le 10; $n++) {
        $payload = (@{
            hook_event_name = 'PostToolUse'
            session_id      = $hookSession
            cwd             = $TempRoot
            tool_name       = "read_file_$n"
        } | ConvertTo-Json -Compress)
        $hRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('hook', 'codex', '--token-file', $pairWatch.tokenFile) -Environment $IsoEnv -StdinText $payload
        Assert-True ($hRes.exitCode -eq 0) "maneki hook codex run #$n failed with exit code $($hRes.exitCode)"
        $hookLatencies.Add([double]$hRes.elapsedMs)
    }
    $sortedHook = @($hookLatencies | Sort-Object)
    $hookMedian = Get-Percentile $sortedHook 50
    $hookP95 = Get-Percentile $sortedHook 95
    $hookMin = [Math]::Round($sortedHook[0], 2)
    $hookMax = [Math]::Round($sortedHook[$sortedHook.Count - 1], 2)
    Assert-True ($hookP95 -lt 200.0) "Hook CLI p95 latency ${hookP95}ms >= 200ms hard budget"
    Write-Pass "maneki hook codex (10 runs): min=${hookMin}ms, median=${hookMedian}ms, p95=${hookP95}ms, max=${hookMax}ms (<200ms budget)."

    # 3d. test-ping
    $pingRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('test-ping', '--host', 'codex', '--config-dir', $RtDir, '--port', "$Port2", '--json') -Environment $IsoEnv
    Assert-True ($pingRes.exitCode -eq 0) "maneki test-ping failed: $($pingRes.stderr)"
    $pingObj = $pingRes.stdout.Trim() | ConvertFrom-Json
    Assert-True ([bool]$pingObj.ok) 'test-ping ok != true'
    Assert-True ($pingObj.host -eq 'codex') 'test-ping host != codex'
    Assert-True ([double]$pingObj.latencyMs -lt 100.0) "test-ping latency $($pingObj.latencyMs)ms >= 100ms"
    Write-Pass "maneki test-ping --host codex: ok=true, latency=$($pingObj.latencyMs)ms (<100ms)."

    # 3e. doctor --json (isolate USERPROFILE/HOME so host machine's personal agent configs don't skew isolated check)
    $IsoHome = Join-Path $TempRoot 'iso-home'
    New-Item -ItemType Directory -Force -Path $IsoHome | Out-Null
    $DoctorEnv = @{
        'MANEKI_CONFIG_DIR'   = $RtDir
        'MANEKI_RUNTIME_PORT' = "$Port2"
        'HOME'                = $IsoHome
        'USERPROFILE'         = $IsoHome
        'APPDATA'             = $TempRoot
    }
    $docRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('doctor', '--json', '--config-dir', $RtDir, '--port', "$Port2") -Environment $DoctorEnv
    Assert-True ($docRes.exitCode -eq 0) "maneki doctor --json failed (code $($docRes.exitCode)): $($docRes.stdout) $($docRes.stderr)"
    $docObj = $docRes.stdout | ConvertFrom-Json
    Assert-True ([bool]$docObj.healthy) 'maneki doctor reported healthy != true'
    Assert-True ([bool]$docObj.runtime.hmacVerified) 'maneki doctor reported hmacVerified != true'
    Assert-True ([bool]$docObj.sqlite.healthy) 'maneki doctor reported sqlite.healthy != true'
    Write-Pass "maneki doctor --json: healthy=true, hmacVerified=true, sqlite=v$($docObj.sqlite.schemaVersion)."

    # 3f. diagnostics (schema + zero secret leak)
    $diagRes = Invoke-NativeProcess -FilePath $CliExe -Arguments @('diagnostics', '--config-dir', $RtDir, '--port', "$Port2") -Environment $IsoEnv
    Assert-True ($diagRes.exitCode -eq 0) "maneki diagnostics failed: $($diagRes.stderr)"
    $diagObj = $diagRes.stdout | ConvertFrom-Json
    Assert-True ($diagObj.schema -eq 'maneki-diagnostics-v1') "Unexpected diagnostics schema: $($diagObj.schema)"

    $rootTokenSecret = (Get-Content -LiteralPath (Join-Path $RtDir 'root-token') -Raw).Trim()
    $desktopCred = Get-Content -LiteralPath (Join-Path $RtDir 'desktop-client.json') -Raw | ConvertFrom-Json
    foreach ($secret in @($rootTokenSecret, [string]$codexCred.token, [string]$botCred.token, [string]$desktopCred.token)) {
        Assert-True ($secret.Length -ge 16) 'Expected real secret token for leak check'
        Assert-True ($diagRes.stdout -notmatch [Regex]::Escape($secret)) 'SECURITY VIOLATION: secret token leaked in maneki diagnostics output!'
    }
    Write-Pass "maneki diagnostics: schema=maneki-diagnostics-v1, ZERO secrets/tokens in output."

    # 3g. Legacy alpha.10 in-place upgrade compat (nonexistent .mjs path!)
    $legacyPayload = (@{
        hook_event_name = 'Stop'
        session_id      = $hookSession
        cwd             = $TempRoot
    } | ConvertTo-Json -Compress)
    $legacyMjs = 'C:\legacy\resources\maneki-cli-bundle.mjs'
    Assert-True (-not (Test-Path -LiteralPath $legacyMjs)) 'Legacy .mjs path should not exist on disk'
    $legacyRes = Invoke-NativeProcess -FilePath $RuntimeExe -Arguments @($legacyMjs, 'hook', 'codex', '--token-file', $pairWatch.tokenFile) -Environment $IsoEnv -StdinText $legacyPayload
    Assert-True ($legacyRes.exitCode -eq 0) "Legacy alpha.10 compat invocation exited with $($legacyRes.exitCode)"
    Write-Pass "Legacy alpha.10 compat (maneki-runtime.exe C:\legacy\...\maneki-cli-bundle.mjs hook codex) exited 0 with no .mjs on disk."

    # 3h. Live MCP stdio JSON-RPC initialize + tools/list (scope-gated!)
    $mcpPsi = New-Object System.Diagnostics.ProcessStartInfo
    $mcpPsi.FileName = $CliExe
    $mcpPsi.Arguments = 'mcp'
    $mcpPsi.UseShellExecute = $false
    $mcpPsi.CreateNoWindow = $true
    $mcpPsi.RedirectStandardInput = $true
    $mcpPsi.RedirectStandardOutput = $true
    $mcpPsi.RedirectStandardError = $true
    $mcpPsi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $mcpPsi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $mcpPsi.EnvironmentVariables['MANEKI_TOKEN_FILE'] = $botTokenFile
    $mcpPsi.EnvironmentVariables['MANEKI_RUNTIME_URL'] = "http://127.0.0.1:$Port2"

    $mcpProc = New-Object System.Diagnostics.Process
    $mcpProc.StartInfo = $mcpPsi
    [void]$mcpProc.Start()
    $mcpToolNames = @()
    try {
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        $mcpIn = New-Object System.IO.StreamWriter($mcpProc.StandardInput.BaseStream, $utf8NoBom)
        $mcpIn.AutoFlush = $true

        $initReq = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"maneki-acceptance","version":"0.3.0"}}}'
        $mcpIn.WriteLine($initReq)
        $initLineTask = $mcpProc.StandardOutput.ReadLineAsync()
        Assert-True ($initLineTask.Wait(10000)) 'MCP initialize response timed out'
        $initResp = $initLineTask.Result | ConvertFrom-Json
        Assert-True ($initResp.id -eq 1 -and $initResp.result.serverInfo.name -eq 'maneki') "Unexpected MCP initialize response: $($initLineTask.Result)"

        $mcpIn.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized"}')
        $mcpIn.WriteLine('{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}')
        $listLineTask = $mcpProc.StandardOutput.ReadLineAsync()
        Assert-True ($listLineTask.Wait(10000)) 'MCP tools/list response timed out'
        $listResp = $listLineTask.Result | ConvertFrom-Json
        $mcpToolNames = @($listResp.result.tools | ForEach-Object { [string]$_.name })

        $mcpIn.Close()
        [void]$mcpProc.WaitForExit(5000)
    } finally {
        if (-not $mcpProc.HasExited) { try { $mcpProc.Kill() } catch {} }
        $mcpProc.Dispose()
    }

    foreach ($expectedTool in @('maneki_set_state', 'maneki_say', 'maneki_play', 'maneki_get_briefing', 'maneki_remind')) {
        Assert-True ($mcpToolNames -contains $expectedTool) "bot preset MCP tools/list missing expected tool: $expectedTool (got: $($mcpToolNames -join ', '))"
    }
    foreach ($forbiddenTool in @('maneki_report_session', 'maneki_codex_tool_finished')) {
        Assert-True ($mcpToolNames -notcontains $forbiddenTool) "SECURITY VIOLATION: bot preset MCP exposed observe-only tool: $forbiddenTool"
    }
    Write-Pass "Live MCP stdio JSON-RPC: bot preset returned $($mcpToolNames.Count) tools (express+briefing+remind; excluded maneki_report_session)."

    $Results.suites.closedLoopCli = [ordered]@{
        passed            = $true
        hookRuns          = 10
        hookMinMs         = $hookMin
        hookMedianMs      = $hookMedian
        hookP95Ms         = $hookP95
        hookMaxMs         = $hookMax
        testPingLatencyMs = [double]$pingObj.latencyMs
        doctorHealthy     = $true
        diagnosticsSchema = $diagObj.schema
        secretsLeaked     = 0
        legacyCompatExit0 = $true
        mcpToolCount      = $mcpToolNames.Count
        mcpTools          = $mcpToolNames
    }

    # =========================================================================
    # SUITE 4: dsh-plugin Wire Compatibility
    # =========================================================================
    Write-Suite '4. dsh-plugin Wire Compatibility'
    $statusReadyRes = Invoke-NativeProcess -FilePath $DesktopExe -Arguments @('--assistant', 'status', '--config-dir', $RtDir, '--port', "$Port2")
    Assert-True ($statusReadyRes.exitCode -eq 0) "--assistant status failed: $($statusReadyRes.stderr)"
    $statusReady = $statusReadyRes.stdout.Trim() | ConvertFrom-Json
    Assert-True ($statusReady.state -eq 'ready') "Expected --assistant status state=ready, got: $($statusReadyRes.stdout)"

    $httpClient = New-Object System.Net.Http.HttpClient
    try {
        $reqMsg = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Post, "http://127.0.0.1:$Port2/v1/observations/sessions")
        $reqMsg.Headers.Authorization = New-Object System.Net.Http.Headers.AuthenticationHeaderValue('Bearer', [string]$codexCred.token)
        $nowMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        $dshSourceId = [Guid]::NewGuid().ToString().ToLowerInvariant()
        $snapBody = (@{
            host           = 'dsh'
            sourceId       = $dshSourceId
            reportSequence = 1
            profileId      = 'web'
            connected      = $true
            truncated      = $false
            sessions       = @(
                @{
                    sessionId         = 'dsh-sess-1'
                    projectName       = 'maneki-pet'
                    projectParent     = 'myProject'
                    phase             = 'waiting_input'
                    sequence          = 1
                    waitStartSequence = 1
                    observedAt        = $nowMs
                    summary           = '等待用户确认测试'
                }
            )
        } | ConvertTo-Json -Depth 5 -Compress)
        $reqMsg.Content = New-Object System.Net.Http.StringContent($snapBody, [System.Text.Encoding]::UTF8, 'application/json')
        $resp = $httpClient.SendAsync($reqMsg).GetAwaiter().GetResult()
        $statusCode = [int]$resp.StatusCode
        $respBodyText = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
        Assert-True ($statusCode -eq 202) "Expected HTTP 202 from POST /v1/observations/sessions, got $statusCode ($respBodyText)"

        $hParent = ($resp.Headers.GetValues('X-Maneki-Project-Parent') | Select-Object -First 1)
        $hFocus  = ($resp.Headers.GetValues('X-Maneki-Focus-Hint') | Select-Object -First 1)
        $hWait   = ($resp.Headers.GetValues('X-Maneki-Wait-Start') | Select-Object -First 1)
        Assert-True ($hParent -eq '1') "Missing/invalid X-Maneki-Project-Parent header: $hParent"
        Assert-True ($hFocus -eq '1') "Missing/invalid X-Maneki-Focus-Hint header: $hFocus"
        Assert-True ($hWait -eq '1') "Missing/invalid X-Maneki-Wait-Start header: $hWait"
    } finally {
        $httpClient.Dispose()
    }

    $Results.suites.dshWireCompat = [ordered]@{
        passed                 = $true
        assistantStatusReady   = $true
        sessionsHttpStatus     = 202
        xManekiProjectParent   = '1'
        xManekiFocusHint       = '1'
        xManekiWaitStart       = '1'
    }
    Write-Pass '--assistant status={"state":"ready"} and POST /v1/observations/sessions returned 202 with all 3 X-Maneki-* capability headers.'

    # =========================================================================
    # SUITE 5: Graceful Shutdown & Lock Cleanup
    # =========================================================================
    Write-Suite '5. Graceful Shutdown & Lock Cleanup'
    $stopRes2 = Invoke-NativeProcess -FilePath $CliExe -Arguments @('graceful-stop', '--config-dir', $RtDir, '--port', "$Port2", '--timeout-ms', '5000')
    Assert-True ($stopRes2.exitCode -eq 0) "maneki graceful-stop failed: $($stopRes2.stderr)"
    $stopObj2 = $stopRes2.stdout.Trim() | ConvertFrom-Json
    Assert-True ([bool]$stopObj2.stopped) "graceful-stop did not report stopped=true: $($stopRes2.stdout)"
    [void]$RtProc.WaitForExit(5000)
    Assert-True $RtProc.HasExited 'maneki-runtime.exe did not exit after graceful-stop'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $RtDir 'runtime.lock'))) 'runtime.lock was not removed on shutdown'

    $statusStoppedRes = Invoke-NativeProcess -FilePath $DesktopExe -Arguments @('--assistant', 'status', '--config-dir', $RtDir, '--port', "$Port2")
    Assert-True ($statusStoppedRes.exitCode -eq 0) "--assistant status (after stop) failed: $($statusStoppedRes.stderr)"
    $statusStopped = $statusStoppedRes.stdout.Trim() | ConvertFrom-Json
    Assert-True ($statusStopped.state -eq 'stopped') "Expected state=stopped after graceful-stop, got: $($statusStoppedRes.stdout)"

    $Results.suites.gracefulShutdown = [ordered]@{
        passed                = $true
        lockRemoved           = $true
        assistantStatusStopped = $true
    }
    Write-Pass 'graceful-stop exited 0, runtime.lock removed, --assistant status={"state":"stopped"}.'

    # =========================================================================
    # SUITE 6: NSIS Isolated Install / Live Upgrade w/ Backup / Uninstall
    # =========================================================================
    Write-Suite '6. NSIS Isolated Install / Live Upgrade / Uninstall'
    if ($null -ne $SetupExe) {
        $NsisInstDir = Join-Path $TempRoot 'nsis-inst'
        $NsisAppData = Join-Path $TempRoot 'nsis-appdata'
        $NsisRtDir = Join-Path $NsisAppData 'runtime'
        $RegSuffix = '-acceptance-test'

        # 6a. Fresh isolated silent install (/D= MUST be last and unquoted per NSIS spec)
        $instCmd = "/S /APPDATA=`"$NsisAppData`" /REG_SUFFIX=$RegSuffix /NO_SHORTCUTS /NO_PATH /NO_AUTOSTART /D=$NsisInstDir"
        $pInst = Start-Process -FilePath $SetupExe.FullName -ArgumentList $instCmd -PassThru -Wait
        Assert-True ($pInst.ExitCode -eq 0) "NSIS fresh silent install failed with exit code $($pInst.ExitCode)"

        foreach ($f in @('maneki-desktop.exe', 'maneki-runtime.exe', 'maneki.exe', 'maneki.cmd', 'uninstall.exe', 'LICENSE.txt', 'variants\starlight.png', 'variants\monkey.png', 'variants\dragon.png', 'packs\ASSET-LICENSE.txt', 'notices\libvpx-LICENSE.txt', 'notices\libvpx-PATENTS.txt', 'notices\x86inc-LICENSE.txt')) {
            Assert-True (Test-Path -LiteralPath (Join-Path $NsisInstDir $f)) "NSIS install missing expected file: $f"
        }
        if ($expectVp9) {
            Assert-True (Test-Path -LiteralPath (Join-Path $NsisInstDir 'vp9\vp9-index.json') -PathType Leaf) 'NSIS install missing vp9\vp9-index.json'
            $instVp9Count = @(Get-ChildItem -LiteralPath (Join-Path $NsisInstDir 'vp9') -Filter '*.vp9').Count
            Assert-True ($instVp9Count -eq 81) "Expected 81 VP9 clips in NSIS install, found $instVp9Count"
        }
        $isoRegJson = Join-Path $NsisAppData 'installation.json'
        Assert-True (Test-Path -LiteralPath $isoRegJson -PathType Leaf) 'NSIS install did not register isolated installation.json'
        $isoRegObj = Get-Content -LiteralPath $isoRegJson -Raw | ConvertFrom-Json
        Assert-True ($isoRegObj.executable -eq (Join-Path $NsisInstDir 'maneki-desktop.exe')) "Unexpected installation.json executable: $($isoRegObj.executable)"

        $isoUninstVer = Get-RegValueOrNull "Software\Microsoft\Windows\CurrentVersion\Uninstall\Maneki$RegSuffix" 'DisplayVersion'
        Assert-True ($null -ne $isoUninstVer -and $isoUninstVer.Length -gt 0) 'NSIS install did not write isolated Uninstall registry key'
        Write-Pass "NSIS fresh silent install succeeded into $NsisInstDir (isolated installation.json + Uninstall key verified)."

        # 6b. Live upgrade while isolated runtime is running -> graceful stop + pre-v3 backup!
        $Port3 = Get-FreeLoopbackPort
        $NsisRtProc = Start-IsolatedRuntime -RuntimeExe (Join-Path $NsisInstDir 'maneki-runtime.exe') -Port $Port3 -ConfigDir $NsisRtDir
        $samplePrefsPath = Join-Path $NsisRtDir 'native-preferences.json'
        $sampleClientDir = Join-Path $NsisRtDir 'clients'
        New-Item -ItemType Directory -Force -Path $sampleClientDir | Out-Null
        [System.IO.File]::WriteAllText($samplePrefsPath, '{"schemaVersion":1,"values":{"maneki.selectedPack":"momo-monkey"}}', (New-Object System.Text.UTF8Encoding($false)))
        $sampleClientPath = Join-Path $sampleClientDir 'codex-watchdog.json'
        [System.IO.File]::WriteAllText($sampleClientPath, '{"clientId":"sample","scopes":["observe"]}', (New-Object System.Text.UTF8Encoding($false)))

        $upgCmd = "/S /APPDATA=`"$NsisAppData`" /PORT=$Port3 /REG_SUFFIX=$RegSuffix /NO_SHORTCUTS /NO_PATH /NO_AUTOSTART /D=$NsisInstDir"
        $pUpg = Start-Process -FilePath $SetupExe.FullName -ArgumentList $upgCmd -PassThru -Wait
        Assert-True ($pUpg.ExitCode -eq 0) "NSIS live graceful upgrade failed with exit code $($pUpg.ExitCode)"
        [void]$NsisRtProc.WaitForExit(5000)
        Assert-True $NsisRtProc.HasExited 'Running isolated runtime was not stopped during live upgrade'

        $backupDirs = @(Get-ChildItem -LiteralPath (Join-Path $NsisAppData 'backups') -Directory -Filter 'pre-v3-*' -ErrorAction SilentlyContinue)
        Assert-True ($backupDirs.Count -ge 1) 'NSIS live upgrade did not create backups\pre-v3-* directory'
        $latestBackup = $backupDirs | Sort-Object Name -Descending | Select-Object -First 1
        Assert-True (Test-Path -LiteralPath (Join-Path $latestBackup.FullName 'runtime\runtime.db') -PathType Leaf) 'Backup missing runtime.db'
        Assert-True (Test-Path -LiteralPath (Join-Path $latestBackup.FullName 'runtime\native-preferences.json') -PathType Leaf) 'Backup missing native-preferences.json'
        Assert-True (Test-Path -LiteralPath (Join-Path $latestBackup.FullName 'runtime\clients\codex-watchdog.json') -PathType Leaf) 'Backup missing clients\codex-watchdog.json'
        Write-Pass "NSIS live upgrade gracefully paused running runtime and created $($latestBackup.Name) backup."

        # 6c. Silent uninstall preserving user data (_?= runs uninstaller synchronously in-place)
        $uninstExe = Join-Path $NsisInstDir 'uninstall.exe'
        $uninstCmd = "/S /APPDATA=`"$NsisAppData`" /REG_SUFFIX=$RegSuffix /NO_SHORTCUTS /NO_PATH _?=$NsisInstDir"
        $pUninst = Start-Process -FilePath $uninstExe -ArgumentList $uninstCmd -PassThru -Wait
        Assert-True ($pUninst.ExitCode -eq 0) "NSIS silent uninstall failed with exit code $($pUninst.ExitCode)"

        Assert-True (-not (Test-Path -LiteralPath (Join-Path $NsisInstDir 'maneki-desktop.exe'))) 'maneki-desktop.exe remained after uninstall'
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $NsisInstDir 'maneki-runtime.exe'))) 'maneki-runtime.exe remained after uninstall'
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $NsisInstDir 'maneki.exe'))) 'maneki.exe remained after uninstall'
        Assert-True (-not (Test-Path -LiteralPath $isoRegJson)) 'isolated installation.json remained after uninstall'
        $isoUninstAfter = Get-RegValueOrNull "Software\Microsoft\Windows\CurrentVersion\Uninstall\Maneki$RegSuffix" 'DisplayVersion'
        Assert-True ($null -eq $isoUninstAfter) 'Isolated Uninstall registry key remained after uninstall'

        # User data MUST remain 100% intact!
        Assert-True (Test-Path -LiteralPath (Join-Path $NsisRtDir 'runtime.db') -PathType Leaf) 'Uninstall deleted user runtime.db!'
        Assert-True (Test-Path -LiteralPath $samplePrefsPath -PathType Leaf) 'Uninstall deleted user native-preferences.json!'
        Assert-True (Test-Path -LiteralPath $sampleClientPath -PathType Leaf) 'Uninstall deleted user client credentials!'
        Assert-True (Test-Path -LiteralPath $latestBackup.FullName -PathType Container) 'Uninstall deleted pre-v3 backup!'
        Write-Pass 'NSIS silent uninstall removed binaries/registry/installation.json while preserving 100% of user DB, prefs, clients, and backups.'

        $Results.suites.nsisIsolatedLifecycle = [ordered]@{
            passed                 = $true
            installerFile          = $SetupExe.Name
            freshInstallPassed     = $true
            liveUpgradeBackupDir   = $latestBackup.Name
            uninstallPreservedData = $true
        }
    } else {
        Write-Warning 'NSIS setup exe not found in release dir — skipping Suite 6.'
        $Results.suites.nsisIsolatedLifecycle = [ordered]@{
            passed  = $true
            skipped = $true
        }
    }

    # =========================================================================
    # POST-FLIGHT: Verify Zero Mutation to Daily User Installation / Registry
    # =========================================================================
    Write-Suite 'Post-Flight Daily Host Integrity Check'
    $PostFlight = Get-DailyHostSnapshot
    Assert-True ($PostFlight.installationJsonSha -eq $PreFlight.installationJsonSha) 'Daily installation.json was modified!'
    Assert-True ($PostFlight.userPath -eq $PreFlight.userPath) 'Daily user PATH was modified!'
    Assert-True ($PostFlight.runManeki -eq $PreFlight.runManeki) 'Daily HKCU Run\Maneki was modified!'
    Assert-True ($PostFlight.uninstallManekiVer -eq $PreFlight.uninstallManekiVer) 'Daily Uninstall\Maneki DisplayVersion was modified!'
    Assert-True ($PostFlight.uninstallManekiLoc -eq $PreFlight.uninstallManekiLoc) 'Daily Uninstall\Maneki InstallLocation was modified!'
    Write-Pass 'Daily user %APPDATA%, installation.json, PATH, Run, and Uninstall registry are 100% untouched.'

    $Results.ok = $true
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($ReportPath, (($Results | ConvertTo-Json -Depth 8) + "`n"), $utf8NoBom)
    Write-Host "`nALL MANEKI V3 E2E ACCEPTANCE SUITES PASSED! Report written to: $ReportPath" -ForegroundColor Green
}
finally {
    foreach ($p in $script:SpawnedProcesses) {
        if ($null -ne $p -and -not $p.HasExited) {
            try { $p.Kill() } catch {}
        }
        if ($null -ne $p) {
            try { $p.Dispose() } catch {}
        }
    }
    if (-not $KeepTemp -and (Test-Path -LiteralPath $TempRoot)) {
        Start-Sleep -Milliseconds 150
        Remove-Item -LiteralPath $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
