#Requires -Version 7.0
# 在仓库根目录完成 pnpm -r build 后运行。只打独立预览包，不写注册表或日用安装目录。
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$native = Join-Path $repo 'apps/desktop/native'
$target = Join-Path $native 'target'
function Invoke-ManekiTool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE) { throw "$Tool failed ($LASTEXITCODE)" }
}
function Get-SourceRevision {
    $revision = Invoke-ManekiTool git @('rev-parse', 'HEAD')
    if ($revision -cnotmatch '^[a-f0-9]{40}$' -or (Invoke-ManekiTool git @('status','--porcelain'))) {
        throw '请用已提交且工作区干净的源代码建立可追溯的预览包。'
    }
    $revision
}
function Get-Digest([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
function Copy-PreviewFile([string]$Source, [string]$Relative) {
    $path = Join-Path $destination $Relative
    [IO.File]::Copy($Source, $path, $false)
    $files[$Relative] = Get-Digest $path
}

Push-Location -LiteralPath $repo
try {
    if (!$IsWindows -or (Invoke-ManekiTool node @('-p', 'process.platform+"/"+process.arch+"/"+process.version')) -cne 'win32/x64/v24.12.0') {
        throw '需要 Windows 和 Node 24.12.0 x64。'
    }
    $revision = Get-SourceRevision
    $manifest = Join-Path $native 'Cargo.toml'
    $meta = Invoke-ManekiTool cargo @('metadata','--format-version','1','--locked','--no-deps','--manifest-path',$manifest) | ConvertFrom-Json
    $version = $meta.packages[0].version
    if ($version -cnotmatch '^(\d+)\.(\d+)\.(\d+)-alpha\.(\d+)$' -or $meta.target_directory -ne $target) {
        throw '预览版本或 Cargo 输出目录不符合预期。'
    }
    $numeric = $Matches[1..4] -join ','
    $name = "maneki-$version-windows-x64-native-" + $revision.Substring(0,7)
    $destination = Join-Path $repo "dist/releases/$name"
    foreach ($path in $destination, "$destination.zip", "$destination.zip.sha256") {
        if (Test-Path -LiteralPath $path) { throw "已存在同一提交的预览产物，请保留原件并检查路径 $path" }
    }
    $sdk = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10).KitsRoot10
    $rc = Get-ChildItem -LiteralPath (Join-Path $sdk 'bin') -Directory |
        Where-Object Name -Match '^10\.0\.\d+\.\d+$' | Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64/rc.exe' } | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
    if (!$rc) { throw '缺少 Windows SDK x64 资源编译器。' }

    Invoke-ManekiTool pnpm @('--filter','@maneki-pet/desktop','generate:icons')
    Invoke-ManekiTool node @('apps/desktop/scripts/prepare-native.mjs')
    Invoke-ManekiTool node @('packages/runtime/scripts/build-native-usage.mjs')
    Invoke-ManekiTool cargo @('test','--release','--locked','--manifest-path',$manifest)

    # 单独给预览交付程序加入图标与版本，常规测试和开发构建不依赖 rc.exe。
    $resource = Join-Path $target 'preview.res'
    $source = Join-Path $target 'preview.rc'
    @"
1 ICON "apps/desktop/src-tauri/icons/icon.ico"
1 VERSIONINFO
FILEVERSION $numeric
PRODUCTVERSION $numeric
FILEOS 0x40004
FILETYPE 1
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "Maneki Native Preview\0"
            VALUE "ProductName", "Maneki\0"
            VALUE "OriginalFilename", "maneki-native.exe\0"
            VALUE "ProductVersion", "$version\0"
            VALUE "FileVersion", "$version\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"@ | Set-Content -LiteralPath $source -Encoding ascii
    Invoke-ManekiTool $rc @('/nologo','/fo',$resource,$source)
    Invoke-ManekiTool cargo @('rustc','--bin','maneki-native','--release','--locked','--manifest-path',$manifest,'--','-C',"link-arg=$resource")
    $binary = Join-Path $target 'release/maneki-native.exe'
    if ((Get-Item -LiteralPath $binary).VersionInfo.ProductVersion -cne $version -or (Get-SourceRevision) -ne $revision) {
        throw '编译后的文件版本或源提交不匹配。'
    }

    $null = New-Item -ItemType Directory -Path $destination
    $null = New-Item -ItemType Directory -Path "$destination/atlas", "$destination/resources"
    $files = [ordered]@{}
    Copy-PreviewFile $binary 'maneki-native.exe'
    Copy-PreviewFile "$native/PREVIEW.zh-CN.md" 'PREVIEW.zh-CN.md'
    Copy-PreviewFile "$repo/LICENSE" 'LICENSE.txt'
    Copy-PreviewFile "$repo/apps/desktop/public/packs/ASSET-LICENSE.txt" 'ASSET-LICENSE.txt'
    foreach ($entry in 'maneki-runtime.exe', 'usage.mjs', 'Node-LICENSE.txt') {
        Copy-PreviewFile "$target/resources/$entry" "resources/$entry"
    }
    # 只复制编译进该版本的白名单，不打包输出目录中的其他文件。
    $index = Get-Content -LiteralPath "$target/native-index.json" -Raw | ConvertFrom-Json -AsHashtable
    $count = 0
    foreach ($character in $index.Keys) {
        foreach ($clip in $index[$character].Keys) {
            if ($character -cnotmatch '^[a-z-]+$' -or $clip -cnotmatch '^[a-z-]+$') { throw '图集名称异常。' }
            $file = "atlas/$character.$clip.png"
            Copy-PreviewFile "$target/$file" $file
            if ($files[$file] -cne $index[$character][$clip].sha256) { throw '图集内容变化，请重新构建。' }
            $count++
        }
    }
    if ($count -ne 81 -or $index.Count -ne 3) { throw '图集不完整。' }
    [ordered]@{ version=$version; sourceCommit=$revision; platform='windows-x64'; signed=$false; sha256=$files } |
        ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$destination/release.json" -Encoding utf8
    [IO.Compression.ZipFile]::CreateFromDirectory($destination, "$destination.zip", [IO.Compression.CompressionLevel]::Fastest, $true)
    "$(Get-Digest "$destination.zip")  $name.zip" | Set-Content -LiteralPath "$destination.zip.sha256" -Encoding ascii
    "预览包 $destination.zip"
} finally {
    Pop-Location
}
