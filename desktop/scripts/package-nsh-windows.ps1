# Package the Pitta nsh desktop app for Windows x64 (directory + pitta-<version>-windows-x64.zip + .sha256).
#
# Usage:
#   pwsh -File desktop/scripts/package-nsh-windows.ps1 [-Out <dir>] [-Version <ver>] [-NoModels] [-Portable]
#   pwsh -File desktop/scripts/package-nsh-windows.ps1 [-Lto thin|fat|off] [-SkipZip] [-SyncTo D:\Tool\Pitta]
#   pwsh -File desktop/scripts/package-nsh-windows.ps1 -UiOnly [-SyncTo D:\Tool\Pitta]
#
# Parameters:
#   -Out <dir>       Output directory (default: <repo>/desktop/dist)
#   -Version <ver>   Override app version (default: [workspace.package].version from desktop/Cargo.toml)
#   -NoModels        Skip bundling local models/*.onnx weights into Pitta/models/
#   -Portable        Write PT.toml next to Pitta.exe so config/logs/thumbs stay inside the extracted folder
#   -Fast            Kept for compatibility (default is already thin LTO, codegen-units=16)
#   -Lto <mode>      Runner LTO mode: thin (default, cgu=16) | fat (smallest exe, cgu=1) | off (fastest local, cgu=16)
#   -UiOnly          TSX/TS-only hot update (~5-10s): rebuild nsh/bundle.nshc via `nsh build --release` only
#   -SkipZip         Skip Step 4 .zip and .sha256 archive creation
#   -SyncTo <dir>    Stop Pitta/broker running under <dir> and sync output there (incremental robocopy /MIR)

[CmdletBinding()]
param(
    [string]$Out = "",
    [string]$Version = "",
    [switch]$NoModels,
    [switch]$Portable,
    [switch]$Fast,
    [ValidateSet("thin", "fat", "off")]
    [string]$Lto = "thin",
    [switch]$UiOnly,
    [switch]$SkipZip,
    [string]$SyncTo = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$stopwatch = [System.Diagnostics.Stopwatch]::StartNew()

function Stop-PittaUnderPath {
    param([Parameter(Mandatory)][string]$TargetDir)
    $normalized = $TargetDir.TrimEnd('\', '/') + '\'
    $procs = @(Get-Process -Name Pitta, photo-inference-broker -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -and $_.Path.StartsWith($normalized, [System.StringComparison]::OrdinalIgnoreCase)
    })
    if ($procs.Count -gt 0) {
        Write-Host "== 停止目标目录残留进程：$($procs.Id -join ', ') =="
        $procs | Stop-Process -Force
        Start-Sleep -Milliseconds 800
    }
}

$desktopDir = Split-Path -Parent $PSScriptRoot
$repoRoot = Split-Path -Parent $desktopDir
$nshDir = Join-Path $desktopDir "nsh"
$manifestPath = Join-Path $desktopDir "Cargo.toml"

if ([string]::IsNullOrWhiteSpace($Out)) {
    $Out = Join-Path $desktopDir "dist"
}

# Ensure nsh is discoverable on Windows
if (-not (Get-Command nsh -ErrorAction SilentlyContinue)) {
    foreach ($cand in @(
        (Join-Path $env:LOCALAPPDATA "nsh\bin"),
        (Join-Path $env:USERPROFILE ".local\bin")
    )) {
        if (Test-Path (Join-Path $cand "nsh.exe")) {
            $env:PATH = "$cand;$env:PATH"
            break
        }
    }
}
if (-not (Get-Command nsh -ErrorAction SilentlyContinue)) {
    throw "PATH 上未找到 nsh（已检查 %LOCALAPPDATA%\nsh\bin 与 %USERPROFILE%\.local\bin）。"
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "PATH 上未找到 cargo，请先安装 Rust 工具链。"
}

# Auto-adopt active Windows WinInet HTTP proxy if CLI env lacks HTTP_PROXY/HTTPS_PROXY
if ([string]::IsNullOrWhiteSpace($env:HTTPS_PROXY) -and [string]::IsNullOrWhiteSpace($env:HTTP_PROXY)) {
    $inet = Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings' -ErrorAction SilentlyContinue
    if ($inet -and $inet.ProxyEnable -eq 1 -and -not [string]::IsNullOrWhiteSpace($inet.ProxyServer)) {
        $proxyVal = $inet.ProxyServer.Trim()
        if ($proxyVal -notmatch '://') {
            $proxyVal = "http://$proxyVal"
        }
        $env:HTTP_PROXY = $proxyVal
        $env:HTTPS_PROXY = $proxyVal
        Write-Host "== 自动沿用系统代理：$proxyVal =="
    }
}

# Resolve app version from desktop/Cargo.toml
if ([string]::IsNullOrWhiteSpace($Version)) {
    $tomlText = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8
    if ($tomlText -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = "0.3.6"
    }
}

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$outDir = (Resolve-Path -LiteralPath $Out).Path
$appDir = Join-Path $outDir "Pitta"
$rawNshZip = Join-Path $outDir "Pitta.zip"
$finalZipName = "pitta-$Version-windows-x64.zip"
$finalZipPath = Join-Path $outDir $finalZipName
$shaPath = "$finalZipPath.sha256"

Write-Host "== nsh 版本 =="
& nsh --version

if ($UiOnly) {
    $distExe = Join-Path $appDir "Pitta.exe"
    $syncExe = if (-not [string]::IsNullOrWhiteSpace($SyncTo)) { Join-Path $SyncTo "Pitta.exe" } else { "" }
    $hasDist = Test-Path -LiteralPath $distExe
    $hasSync = ($syncExe -ne "") -and (Test-Path -LiteralPath $syncExe)
    if (-not $hasDist -and -not $hasSync) {
        throw "-UiOnly 需要已存在的 Pitta.exe（未找到 $distExe$(if ($syncExe) { " 或 $syncExe" })）。请先执行一次完整或 -Fast 打包。"
    }

    $tmpBundleDir = Join-Path $env:TEMP ("pitta-nsh-ui-" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $tmpBundleDir | Out-Null
    try {
        Write-Host "== UiOnly: 仅重编前端字节码 bundle.nshc =="
        Push-Location $nshDir
        try {
            & nsh build --release --out $tmpBundleDir
            if ($LASTEXITCODE -ne 0) {
                throw "nsh build --release 失败（退出码 $LASTEXITCODE）"
            }
        } finally {
            Pop-Location
        }
        $builtBundle = Join-Path $tmpBundleDir "bundle.nshc"
        if (-not (Test-Path -LiteralPath $builtBundle)) {
            throw "nsh build --release 未生成 $builtBundle"
        }
        $bundleSize = (Get-Item -LiteralPath $builtBundle).Length
        if ($bundleSize -le 0) {
            throw "生成的 $builtBundle 为空"
        }

        $targets = @()
        if ($hasDist) { $targets += $appDir }
        if ($hasSync) {
            Stop-PittaUnderPath -TargetDir $SyncTo
            $targets += $SyncTo
        }
        foreach ($target in $targets) {
            $dstNshDir = Join-Path $target "nsh"
            New-Item -ItemType Directory -Force -Path $dstNshDir | Out-Null
            $dstBundle = Join-Path $dstNshDir "bundle.nshc"
            Copy-Item -LiteralPath $builtBundle -Destination $dstBundle -Force
            Write-Host "   + 已更新：$dstBundle ($("{0:N0}" -f $bundleSize) bytes)"
        }
    } finally {
        if (Test-Path -LiteralPath $tmpBundleDir) {
            Remove-Item -LiteralPath $tmpBundleDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    $stopwatch.Stop()
    Write-Host ""
    Write-Host "== UiOnly 更新完成（耗时 $("{0:N1}s" -f $stopwatch.Elapsed.TotalSeconds)）=="
    exit 0
}

$effectiveLto = $Lto
$effectiveCgu = if ($effectiveLto -eq "fat") { "1" } else { "16" }

Write-Host "== 1/4 打包 Windows nsh 应用到 $outDir (version=$Version) =="
Write-Host "   [Runner 优化] LTO=$effectiveLto, codegen-units=$effectiveCgu"
if (Test-Path -LiteralPath $appDir) {
    cmd /c "rmdir /s /q `"$appDir`""
    if (Test-Path -LiteralPath $appDir) { Remove-Item -LiteralPath $appDir -Recurse -Force }
}
if (Test-Path -LiteralPath $rawNshZip) {
    Remove-Item -LiteralPath $rawNshZip -Force
}

$prevLto = $env:CARGO_PROFILE_RUNNER_LTO
$prevCgu = $env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS
Push-Location $nshDir
try {
    $env:CARGO_PROFILE_RUNNER_LTO = $effectiveLto
    $env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS = $effectiveCgu
    & nsh package --target windows --app-version $Version --out $outDir
    if ($LASTEXITCODE -ne 0) {
        throw "nsh package --target windows 失败（退出码 $LASTEXITCODE）"
    }
} finally {
    if ($null -eq $prevLto) { Remove-Item Env:CARGO_PROFILE_RUNNER_LTO -ErrorAction SilentlyContinue } else { $env:CARGO_PROFILE_RUNNER_LTO = $prevLto }
    if ($null -eq $prevCgu) { Remove-Item Env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS -ErrorAction SilentlyContinue } else { $env:CARGO_PROFILE_RUNNER_CODEGEN_UNITS = $prevCgu }
    Pop-Location
}

$pittaExe = Join-Path $appDir "Pitta.exe"
if (-not (Test-Path -LiteralPath $pittaExe)) {
    throw "nsh package 未生成 $pittaExe"
}
# Remove nsh's intermediate Pitta.zip; we re-archive after injecting broker/data/models/exiftool
if (Test-Path -LiteralPath $rawNshZip) {
    Remove-Item -LiteralPath $rawNshZip -Force
}

Write-Host "== 2/4 构建推理服务 photo-inference-broker.exe (release + DirectML) =="
$cargoCommonArgs = @("--config", 'build.rustc-wrapper=""')
& cargo @cargoCommonArgs build --release -p photo-inference-broker --bin photo-inference-broker --manifest-path $manifestPath
if ($LASTEXITCODE -ne 0) {
    throw "构建 photo-inference-broker 失败（退出码 $LASTEXITCODE）"
}

$cargoMetaJson = & cargo @cargoCommonArgs metadata --format-version 1 --no-deps --manifest-path $manifestPath
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata 解析失败"
}
$targetRoot = ($cargoMetaJson | ConvertFrom-Json).target_directory
$releaseDir = Join-Path $targetRoot "release"
$brokerBin = Join-Path $releaseDir "photo-inference-broker.exe"
if (-not (Test-Path -LiteralPath $brokerBin)) {
    throw "缺少构建产物：$brokerBin"
}
Copy-Item -LiteralPath $brokerBin -Destination (Join-Path $appDir "photo-inference-broker.exe") -Force

# Copy runtime DLLs (e.g., DirectML.dll downloaded by ort on Windows) next to Pitta.exe & broker
$dllCandidates = @()
if (Test-Path -LiteralPath $releaseDir) {
    $dllCandidates += Get-ChildItem -LiteralPath $releaseDir -Filter "*.dll" -File -ErrorAction SilentlyContinue
}
$releaseDepsDir = Join-Path $releaseDir "deps"
if (Test-Path -LiteralPath $releaseDepsDir) {
    $dllCandidates += Get-ChildItem -LiteralPath $releaseDepsDir -Filter "DirectML.dll" -File -ErrorAction SilentlyContinue
    $dllCandidates += Get-ChildItem -LiteralPath $releaseDepsDir -Filter "onnxruntime*.dll" -File -ErrorAction SilentlyContinue
}
$copiedDllNames = @{}
foreach ($dll in $dllCandidates) {
    if (-not $copiedDllNames.ContainsKey($dll.Name)) {
        Copy-Item -LiteralPath $dll.FullName -Destination (Join-Path $appDir $dll.Name) -Force
        $copiedDllNames[$dll.Name] = $true
        Write-Host "   + 运行时动态库：$($dll.Name)"
    }
}

Write-Host "== 3/4 组装扩展包、名录数据、模型权重、ExifTool 与许可证 =="

# Signed nsh extensions
$extSrcDir = Join-Path $nshDir "extensions"
if (Test-Path -LiteralPath $extSrcDir) {
    $extPkgs = @(Get-ChildItem -LiteralPath $extSrcDir -Filter "com.pitta.ext.*.nshpkg" -File -ErrorAction SilentlyContinue)
    if ($extPkgs.Count -gt 0) {
        $extDst = Join-Path $appDir "nsh\extensions"
        New-Item -ItemType Directory -Force -Path $extDst | Out-Null
        foreach ($pkg in $extPkgs) {
            Copy-Item -LiteralPath $pkg.FullName -Destination (Join-Path $extDst $pkg.Name) -Force
            Write-Host "   + 扩展包：nsh\extensions\$($pkg.Name)"
        }
    }
}

# Catalog DB & taxon metadata
$catalogSrc = Join-Path $desktopDir "data\bird_catalog.db"
if (Test-Path -LiteralPath $catalogSrc) {
    $dataDst = Join-Path $appDir "data"
    New-Item -ItemType Directory -Force -Path $dataDst | Out-Null
    Copy-Item -LiteralPath $catalogSrc -Destination (Join-Path $dataDst "bird_catalog.db") -Force
    Write-Host "   + 名录数据库：data\bird_catalog.db"

    foreach ($protCand in @(
        (Join-Path $desktopDir "data\cn-protection.jsonl"),
        (Join-Path $repoRoot "data\cn-protection.jsonl")
    )) {
        if (Test-Path -LiteralPath $protCand) {
            Copy-Item -LiteralPath $protCand -Destination (Join-Path $dataDst "cn-protection.jsonl") -Force
            Write-Host "   + 保护名录：data\cn-protection.jsonl"
            break
        }
    }

    $taxonSrc = Join-Path $desktopDir "data\taxon"
    if (Test-Path -LiteralPath $taxonSrc) {
        $taxonDst = Join-Path $dataDst "taxon"
        if (Test-Path -LiteralPath $taxonDst) { Remove-Item -LiteralPath $taxonDst -Recurse -Force }
        Copy-Item -LiteralPath $taxonSrc -Destination $taxonDst -Recurse -Force
        Write-Host "   + 名录分类元数据：data\taxon\"
    }
}

# Offline AI weights (models/bird_det.onnx, birdtrace.onnx, etc.)
if (-not $NoModels) {
    $modelsSrc = $null
    foreach ($cand in @(
        (Join-Path $repoRoot "models"),
        (Join-Path $desktopDir "models")
    )) {
        if (Test-Path -LiteralPath (Join-Path $cand "manifest.json")) {
            $modelsSrc = $cand
            break
        }
    }
    if ($null -ne $modelsSrc) {
        $onnxFiles = @(Get-ChildItem -LiteralPath $modelsSrc -Filter "*.onnx*" -File -ErrorAction SilentlyContinue)
        if ($onnxFiles.Count -gt 0) {
            $modelsDst = Join-Path $appDir "models"
            New-Item -ItemType Directory -Force -Path $modelsDst | Out-Null
            Copy-Item -LiteralPath (Join-Path $modelsSrc "manifest.json") -Destination (Join-Path $modelsDst "manifest.json") -Force
            foreach ($w in $onnxFiles) {
                Copy-Item -LiteralPath $w.FullName -Destination (Join-Path $modelsDst $w.Name) -Force
                $mb = "{0:N1} MB" -f ($w.Length / 1MB)
                Write-Host "   + 离线模型：models\$($w.Name) ($mb)"
            }
        }
    }
}

# Bundled Windows ExifTool runtime
$exifRoot = Join-Path $desktopDir "local-lib\exiftool"
$exifWinSrc = Join-Path $exifRoot "windows"
if (Test-Path -LiteralPath $exifWinSrc) {
    $exifDst = Join-Path $appDir "exiftool"
    if (Test-Path -LiteralPath $exifDst) { Remove-Item -LiteralPath $exifDst -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $exifDst | Out-Null
    Copy-Item -LiteralPath $exifWinSrc -Destination (Join-Path $exifDst "windows") -Recurse -Force
    $exifVer = Join-Path $exifRoot "VERSION.txt"
    if (Test-Path -LiteralPath $exifVer) {
        Copy-Item -LiteralPath $exifVer -Destination (Join-Path $exifDst "VERSION.txt") -Force
    }
    Write-Host "   + 便携 ExifTool：exiftool\windows\"
}

# Offline administrative map assets
$mapsSrc = Join-Path $desktopDir "assets\maps"
if (Test-Path -LiteralPath $mapsSrc) {
    $assetsDst = Join-Path $appDir "assets"
    $mapsDst = Join-Path $assetsDst "maps"
    if (Test-Path -LiteralPath $mapsDst) { Remove-Item -LiteralPath $mapsDst -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $assetsDst | Out-Null
    Copy-Item -LiteralPath $mapsSrc -Destination $mapsDst -Recurse -Force
    Write-Host "   + 离线地图资产：assets\maps\"
}

# Legal & license notices
foreach ($docName in @("NOTICE", "LICENSE", "LICENSE-AGPL-3.0.txt")) {
    $docSrc = Join-Path $desktopDir $docName
    if (Test-Path -LiteralPath $docSrc) {
        Copy-Item -LiteralPath $docSrc -Destination (Join-Path $appDir $docName) -Force
    }
}

# Optional portable mode marker
if ($Portable) {
    $portableToml = @"
# Pitta portable configuration
# The presence of PT.toml next to Pitta.exe activates portable mode:
# config, logs/, thumbs/, global.db, and import_ledger.db are stored in this folder.
# Remove PT.toml to use the default per-user directory (%APPDATA%\pt).
"@ + "`n"
    $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText((Join-Path $appDir "PT.toml"), $portableToml, $utf8NoBom)
    Write-Host "   + 便携模式标记：PT.toml"
}

if (-not $SkipZip) {
    Write-Host "== 4/4 生成发行压缩包：$finalZipPath =="
    if (Test-Path -LiteralPath $finalZipPath) { Remove-Item -LiteralPath $finalZipPath -Force }
    if (Test-Path -LiteralPath $shaPath) { Remove-Item -LiteralPath $shaPath -Force }

    $archived = $false
    $tarCmd = Get-Command "$env:SystemRoot\System32\tar.exe" -ErrorAction SilentlyContinue
    if (-not $tarCmd) { $tarCmd = Get-Command tar.exe -ErrorAction SilentlyContinue }
    if ($tarCmd) {
        $tarVer = (& $tarCmd.Source --version 2>&1 | Select-Object -First 1)
        if ($tarVer -match "bsdtar") {
            Push-Location $outDir
            try {
                & $tarCmd.Source -a -c -f $finalZipName "Pitta"
                if ($LASTEXITCODE -eq 0) {
                    $archived = $true
                }
            } finally {
                Pop-Location
            }
        }
    }
    if (-not $archived) {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::CreateFromDirectory(
            $appDir,
            $finalZipPath,
            [System.IO.Compression.CompressionLevel]::Fastest,
            $true
        )
    }

    $hash = (Get-FileHash -LiteralPath $finalZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText($shaPath, "$hash  $finalZipName`n", [System.Text.Encoding]::ASCII)

    $zipMb = "{0:N1} MB" -f ((Get-Item -LiteralPath $finalZipPath).Length / 1MB)
} else {
    Write-Host "== 4/4 跳过压缩归档（-SkipZip） =="
}

if (-not [string]::IsNullOrWhiteSpace($SyncTo)) {
    Write-Host "== 增量同步到 $SyncTo =="
    Stop-PittaUnderPath -TargetDir $SyncTo
    New-Item -ItemType Directory -Force -Path $SyncTo | Out-Null
    & robocopy $appDir $SyncTo /MIR /NFL /NDL /NJH /NJS /NP | Out-Null
    $rc = $LASTEXITCODE
    if ($rc -ge 8) {
        throw "robocopy 同步失败（退出码 $rc）"
    }
    Write-Host "   + 同步完成：$SyncTo"
}

$stopwatch.Stop()
Write-Host ""
Write-Host "== 打包完成（耗时 $("{0:N1}s" -f $stopwatch.Elapsed.TotalSeconds)）=="
Write-Host "   目录产物：$appDir"
if (-not $SkipZip) {
    Write-Host "   压缩归档：$finalZipPath ($zipMb)"
    Write-Host "   SHA-256 ：$hash"
}
if (-not [string]::IsNullOrWhiteSpace($SyncTo)) {
    Write-Host "   同步目标：$SyncTo"
}
