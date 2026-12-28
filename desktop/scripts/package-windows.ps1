# Windows x64 release packaging script (GPUI / photo-ui -> pitta.exe)
#
# Usage:
#   pwsh -File scripts/package-windows.ps1 [-Configuration release] [-Version 0.3.0] [-Profile core|bird|full] [-Portable] [-NoBirdTrace] [-NoPlugins] [-VerifyOnly] [-AllowMissingAssets]
#
# Parameters:
#   -Configuration <profile>  Cargo profile, default "release"
#   -Version <semver>         Override version; defaults to desktop/Cargo.toml [workspace.package].version
#   -Profile <core|bird|full> Distribution profile: core (0 AI models), bird (default, BirdDet + BirdTrace), full (all models)
#   -IncludeBirdTrace         Explicitly include pitta.classifier.birdtrace (default on in bird/full)
#   -NoBirdTrace              Exclude pitta.classifier.birdtrace (CC BY-NC 4.0)
#   -NoPlugins                Do not build, stage, or bundle any external plugins (host-only package)
#   -Portable                 Include starter PT.toml next to pitta.exe so the package boots in portable mode
#   -VerifyOnly               Validate tools, version, and assets without building/copying/archiving
#   -AllowMissingAssets       Warn instead of failing when gitignored large assets (weights/catalog/taxon) are absent (CI use)
#
# Output:
#   dist/pitta-<Version>-windows-x64.zip
#   dist/pitta-<Version>-windows-x64.zip.sha256
#
# Runtime layout:
#   - Read-only assets next to pitta.exe: plugins/ (preinstalled plugins per -Profile, staged by pitta-pack;
#     process plugins bundle bin/photo-plugin-vision.exe), data/bird_catalog.db,
#     data/taxon/ (base metadata), exiftool/windows/, icon.png, NOTICE, LICENSE, LICENSE-AGPL-3.0.txt,
#     photo-inference-broker.exe (shared ONNX Runtime service used by process plugins)
#   - Writable state:
#       * Standard mode: %APPDATA%\pt\ (config.toml, logs/, global.db, import_ledger.db) and
#         %LOCALAPPDATA%\pt\thumbs\ (thumbnail/preview cache)
#       * Portable mode (-Portable / PT.toml next to pitta.exe): all state stays in the extracted folder

[CmdletBinding()]
param(
    [string]$Configuration = "release",
    [string]$Version = "",
    [ValidateSet("core", "bird", "full")]
    [string]$Profile = "bird",
    [switch]$IncludeBirdTrace,
    [switch]$NoBirdTrace,
    [switch]$NoPlugins,
    [switch]$Portable,
    [switch]$VerifyOnly,
    [switch]$AllowMissingAssets
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$bundleBirdTrace = (-not $NoBirdTrace) -or $IncludeBirdTrace

$root = Split-Path -Parent $PSScriptRoot          # desktop/
$repoRoot = Split-Path -Parent $root              # nest monorepo root
$manifest = Join-Path $root "Cargo.toml"

# Use RuntimeInformation rather than $IsWindows for Windows PowerShell 5.1 + pwsh 7 compatibility.
$isWindowsHost = [System.Runtime.InteropServices.RuntimeInformation]::IsOSPlatform(
    [System.Runtime.InteropServices.OSPlatform]::Windows)
$exeSuffix = if ($isWindowsHost) { ".exe" } else { "" }
$exeName = "pitta$exeSuffix"
$visionBinName = "photo-plugin-vision$exeSuffix"
$toolsBinName = "photo-plugin-tools$exeSuffix"
$brokerBinName = "photo-inference-broker$exeSuffix"

# Guard against any Unix-only build.rustc-wrapper in user/workspace Cargo config on Windows hosts.
$cargoCommonArgs = @()
if ($isWindowsHost) {
    $cargoCommonArgs += @("--config", 'build.rustc-wrapper=""')
}

$pluginBinSpecs = @(
    @("external-plugins/photo-plugin-xmp/Cargo.toml", "photo-plugin-xmp"),
    @("external-plugins/photo-plugin-records/Cargo.toml", "photo-plugin-records"),
    @("external-plugins/photo-plugin-studio/Cargo.toml", "photo-plugin-studio"),
    @("external-plugins/photo-plugin-archive/Cargo.toml", "photo-plugin-archive"),
    @("external-plugins/photo-plugin-birdreport/Cargo.toml", "photo-plugin-birdreport"),
    @("external-plugins/photo-plugin-ebird/Cargo.toml", "photo-plugin-ebird"),
    @("external-plugins/photo-plugin-footprint/Cargo.toml", "photo-plugin-footprint"),
    @("external-plugins/photo-plugin-atlas/Cargo.toml", "photo-plugin-atlas"),
    @("external-plugins/photo-plugin-recognition-workbench/Cargo.toml", "photo-plugin-recognition-workbench")
)

# 0. Prerequisite checks
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Missing required command: cargo (please install the Rust toolchain)"
}

# Resolve Cargo target directory (respects CARGO_TARGET_DIR / user ~/.cargo/config.toml)
$cargoMetaJson = & cargo @cargoCommonArgs metadata --format-version 1 --no-deps --manifest-path $manifest
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed for $manifest"
}
$targetRoot = ($cargoMetaJson | ConvertFrom-Json).target_directory
$targetProfile = if ($Configuration -eq "dev") { "debug" } else { $Configuration }
$targetDir = Join-Path $targetRoot $targetProfile

# Resolve version from desktop/Cargo.toml [workspace.package].version unless overridden
if ([string]::IsNullOrEmpty($Version)) {
    $toml = Get-Content -Path $manifest -Raw -Encoding UTF8
    if ($toml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Failed to parse [workspace.package].version from $manifest; specify -Version explicitly"
    }
}

$distDir = Join-Path $root "dist"
$stageDir = Join-Path $distDir "pitta"
$zipName = "pitta-$Version-windows-x64.zip"
$zipPath = Join-Path $distDir $zipName
$shaPath = "$zipPath.sha256"

function Write-CheckFailure {
    param([string]$Message)
    if ($AllowMissingAssets) {
        Write-Warning $Message
    } else {
        throw $Message
    }
}

# 1. Build release binary (photo-ui crate emits pitta.exe)
$cargoProfileArgs = @()
if ($Configuration -eq "release") {
    $cargoProfileArgs += "--release"
} elseif ($Configuration -ne "debug" -and $Configuration -ne "dev") {
    $cargoProfileArgs += @("--profile", $Configuration)
}

if ($VerifyOnly) {
    Write-Host "==> -VerifyOnly: skipping cargo build, staging, and archiving (version=$Version, profile=$Profile, noPlugins=$NoPlugins)"
} else {
    $cargoArgs = @($cargoCommonArgs) + @("build", "-p", "photo-ui", "--manifest-path", $manifest) + $cargoProfileArgs
    Write-Host "==> cargo $($cargoArgs -join ' ')"
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }

    if (-not $NoPlugins) {
        $visionManifest = Join-Path $repoRoot "external-plugins/photo-plugin-vision/Cargo.toml"
        $visionCargoArgs = @($cargoCommonArgs) + @("build", "--manifest-path", $visionManifest, "--target-dir", $targetRoot, "--bin", "photo-plugin-vision") + $cargoProfileArgs
        Write-Host "==> cargo $($visionCargoArgs -join ' ')"
        & cargo @visionCargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build photo-plugin-vision failed with exit code $LASTEXITCODE"
        }

        $toolsManifest = Join-Path $repoRoot "external-plugins/photo-plugin-tools/Cargo.toml"
        $toolsCargoArgs = @($cargoCommonArgs) + @("build", "--manifest-path", $toolsManifest, "--target-dir", $targetRoot, "--bin", "photo-plugin-tools") + $cargoProfileArgs
        Write-Host "==> cargo $($toolsCargoArgs -join ' ')"
        & cargo @toolsCargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build photo-plugin-tools failed with exit code $LASTEXITCODE"
        }

        foreach ($spec in $pluginBinSpecs) {
            $pluginManifest = Join-Path $repoRoot $spec[0]
            $pluginBin = $spec[1]
            $pluginCargoArgs = @($cargoCommonArgs) + @("build", "--manifest-path", $pluginManifest, "--target-dir", $targetRoot, "--bin", $pluginBin) + $cargoProfileArgs
            & cargo @pluginCargoArgs
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build $pluginBin failed with exit code $LASTEXITCODE"
            }
        }
    }

    $brokerCargoArgs = @($cargoCommonArgs) + @("build", "-p", "photo-inference-broker", "--bin", "photo-inference-broker", "--manifest-path", $manifest) + $cargoProfileArgs
    Write-Host "==> cargo $($brokerCargoArgs -join ' ')"
    & cargo @brokerCargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build photo-inference-broker failed with exit code $LASTEXITCODE"
    }
}

# 2. Asset discovery and validation
$exe = Join-Path $targetDir $exeName
$visionPluginBinary = Join-Path $targetDir $visionBinName
$toolsPluginBinary = Join-Path $targetDir $toolsBinName
$brokerBinary = Join-Path $targetDir $brokerBinName

# Monorepo layout: desktop/models (or symlink) -> fallback to ../models
$modelsDir = Join-Path $root "models"
if (-not (Test-Path $modelsDir)) {
    $repoModels = Join-Path $repoRoot "models"
    if (Test-Path $repoModels) {
        $modelsDir = $repoModels
    }
}
$catalogDb = Join-Path $root "data/bird_catalog.db"
$taxonDir = Join-Path $root "data/taxon"
$baseTaxonNames = @("zh_names.json", "bird_regions.json", "bird_countries.json", "taxonomy.json")
$cnProtectionJsonl = $null
if (Test-Path (Join-Path $root "data/cn-protection.jsonl")) {
    $cnProtectionJsonl = Join-Path $root "data/cn-protection.jsonl"
} elseif (Test-Path (Join-Path $repoRoot "data/cn-protection.jsonl")) {
    $cnProtectionJsonl = Join-Path $repoRoot "data/cn-protection.jsonl"
}
$pittaPackDir = Join-Path $repoRoot "tools/pitta-pack"
$templatesDir = Join-Path $repoRoot "external-plugins"
$iconPng = Join-Path $root "icon.png"
$iconSvg = Join-Path $root "assets/pitta.svg"
$notice = Join-Path $root "NOTICE"
$license = Join-Path $root "LICENSE"
$agpl = Join-Path $root "LICENSE-AGPL-3.0.txt"
$exifToolRoot = Join-Path $root "local-lib/exiftool"
$exifToolWinDir = Join-Path $exifToolRoot "windows"

# Always-required repository files
foreach ($required in @($notice, $license, $agpl)) {
    if (-not (Test-Path $required)) {
        throw "Missing required repository asset: $required"
    }
}

$externalPluginsDir = if ($env:PITTA_PLUGINS_DIR) {
    $env:PITTA_PLUGINS_DIR
} elseif ($isWindowsHost -and $env:LOCALAPPDATA) {
    Join-Path $env:LOCALAPPDATA "pitta\plugins"
} elseif ($env:XDG_DATA_HOME) {
    Join-Path $env:XDG_DATA_HOME "pitta/plugins"
} elseif ($env:HOME) {
    Join-Path $env:HOME ".local/share/pitta/plugins"
} else {
    Join-Path ([System.Environment]::GetFolderPath("LocalApplicationData")) "pitta/plugins"
}
$birdDetExtDir = Join-Path $externalPluginsDir "pitta.detector.bird"
$generalDetExtDir = Join-Path $externalPluginsDir "pitta.detector.general"
$bioclipExtDir = Join-Path $externalPluginsDir "pitta.classifier.bioclip25"

if (-not $NoPlugins -and $Profile -ne "core" -and -not (Test-Path $modelsDir) -and -not (Test-Path $externalPluginsDir)) {
    Write-CheckFailure "Missing models and external plugins directory: $modelsDir / $externalPluginsDir (-Profile $Profile requires model weights; use -Profile core for 0-AI bundle)"
}

if (-not (Test-Path $exe)) {
    if ($VerifyOnly) {
        Write-Host "==> Note: binary not yet built ($exe); allowed under -VerifyOnly"
    } else {
        throw "Missing built binary: $exe"
    }
}

if (-not $NoPlugins) {
    if (-not (Test-Path $visionPluginBinary)) {
        if ($VerifyOnly) {
            Write-Host "==> Note: vision plugin binary not yet built ($visionPluginBinary); allowed under -VerifyOnly"
        } else {
            throw "Missing built vision plugin binary: $visionPluginBinary"
        }
    }

    if (-not (Test-Path $toolsPluginBinary)) {
        if ($VerifyOnly) {
            Write-Host "==> Note: tools plugin binary not yet built ($toolsPluginBinary); allowed under -VerifyOnly"
        } else {
            throw "Missing built tools plugin binary: $toolsPluginBinary"
        }
    }

    foreach ($spec in $pluginBinSpecs) {
        $pluginBin = "$($spec[1])$exeSuffix"
        $pluginBinPath = Join-Path $targetDir $pluginBin
        if (-not (Test-Path $pluginBinPath)) {
            if ($VerifyOnly) {
                Write-Host "==> Note: business plugin binary not yet built ($pluginBinPath); allowed under -VerifyOnly"
            } else {
                throw "Missing built business plugin binary: $pluginBinPath"
            }
        }
    }
}

if (-not (Test-Path $brokerBinary)) {
    if ($VerifyOnly) {
        Write-Host "==> Note: inference broker binary not yet built ($brokerBinary); allowed under -VerifyOnly"
    } else {
        throw "Missing built inference broker binary: $brokerBinary"
    }
}

$hasCatalogDb = Test-Path $catalogDb
if (-not $hasCatalogDb) {
    Write-CheckFailure "Missing catalog database: $catalogDb"
}

$hasTaxonDir = Test-Path $taxonDir
$baseTaxonFiles = @()
if (-not $hasTaxonDir) {
    Write-CheckFailure "Missing taxon pack directory: $taxonDir"
} else {
    if (-not (Test-Path (Join-Path $taxonDir "zh_names.json"))) {
        Write-CheckFailure "data/taxon/ is missing required base metadata: zh_names.json"
    }
    $baseTaxonFiles = @($baseTaxonNames | Where-Object { Test-Path (Join-Path $taxonDir $_) })
}

$hasBirdDet = $false
$hasBirdTrace = $false
$hasOrgDet = $false
$hasBioclip = $false
$birdDetModelPath = $null
$birdDetClassMapPath = $null
$orgDetModelPath = $null
$orgDetClassMapPath = $null
$bioclipAssetPaths = @{}

if (-not $NoPlugins -and ($Profile -eq "bird" -or $Profile -eq "full")) {
    $birdDetModelCandidates = @(
        (Join-Path $birdDetExtDir "bird_det.onnx"),
        (Join-Path $modelsDir "bird_det.onnx")
    )
    $birdDetMapCandidates = @(
        (Join-Path $birdDetExtDir "class_map.json"),
        (Join-Path (Join-Path $templatesDir "pitta.detector.bird") "class_map.json")
    )
    $birdDetModelPath = $birdDetModelCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    $birdDetClassMapPath = $birdDetMapCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($null -ne $birdDetModelPath -and $null -ne $birdDetClassMapPath) {
        $hasBirdDet = $true
        Write-Host "==> [Profile=$Profile] Bird detector plugin: pitta.detector.bird (bird_det.onnx + class_map.json) ready"
    } else {
        Write-CheckFailure "[Profile=$Profile] Missing pitta.detector.bird assets (checked $birdDetExtDir and models/bird_det.onnx + $templatesDir)"
    }

    if ($bundleBirdTrace) {
        if ((Test-Path (Join-Path $modelsDir "birdtrace.onnx")) -and (Test-Path (Join-Path $taxonDir "birdtrace_map.json"))) {
            $hasBirdTrace = $true
            Write-Host "==> [Profile=$Profile] BirdTrace plugin: pitta.classifier.birdtrace ready (CC BY-NC 4.0, non-commercial only)"
        } else {
            Write-CheckFailure "[Profile=$Profile] Missing BirdTrace assets (models/birdtrace.onnx or data/taxon/birdtrace_map.json)"
        }
    } else {
        Write-Host "==> [Profile=$Profile] BirdTrace plugin skipped via -NoBirdTrace"
    }
}

if (-not $NoPlugins -and $Profile -eq "full") {
    $orgDetModelCandidates = @(
        (Join-Path $generalDetExtDir "org_det.onnx"),
        (Join-Path $modelsDir "org_det.onnx")
    )
    $orgDetMapCandidates = @(
        (Join-Path $generalDetExtDir "class_map.json"),
        (Join-Path (Join-Path $templatesDir "pitta.detector.general") "class_map.json")
    )
    $orgDetModelPath = $orgDetModelCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    $orgDetClassMapPath = $orgDetMapCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($null -ne $orgDetModelPath -and $null -ne $orgDetClassMapPath) {
        $hasOrgDet = $true
        Write-Host "==> [Profile=full] General detector plugin: pitta.detector.general (org_det.onnx + class_map.json) ready"
    } else {
        Write-CheckFailure "[Profile=full] Missing pitta.detector.general assets (checked $generalDetExtDir and models/org_det.onnx + $templatesDir)"
    }

    $bioclipRequired = @(
        @{ Name = "bioclip25h_visual_int8.onnx"; FallbackDir = $modelsDir },
        @{ Name = "txt_emb_bioclip-2.5.npy"; FallbackDir = $taxonDir },
        @{ Name = "txt_emb_bioclip-2.5.json"; FallbackDir = $taxonDir },
        @{ Name = "VERSION"; FallbackDir = $taxonDir }
    )
    $bioclipMissing = @()
    foreach ($item in $bioclipRequired) {
        $extCandidate = Join-Path $bioclipExtDir $item.Name
        $fallbackCandidate = Join-Path $item.FallbackDir $item.Name
        if (Test-Path $extCandidate) {
            $bioclipAssetPaths[$item.Name] = $extCandidate
        } elseif (Test-Path $fallbackCandidate) {
            $bioclipAssetPaths[$item.Name] = $fallbackCandidate
        } else {
            $bioclipMissing += $item.Name
        }
    }
    if ($bioclipMissing.Count -gt 0) {
        Write-CheckFailure "[Profile=full] Missing pitta.classifier.bioclip25 assets ($($bioclipMissing -join ', ')) in $bioclipExtDir or host models/data/taxon"
    } else {
        $hasBioclip = $true
        Write-Host "==> [Profile=full] BioCLIP 2.5 plugin: pitta.classifier.bioclip25 ready"
        $taxonVersion = Get-Content -Path $bioclipAssetPaths["VERSION"] -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach ($key in @("schema", "dim", "labels")) {
            $prop = $taxonVersion.PSObject.Properties[$key]
            if ($null -eq $prop -or $null -eq $prop.Value) {
                throw "pitta.classifier.bioclip25 VERSION is missing required field: $key"
            }
        }
        Write-Host "==> Taxon pack: schema $($taxonVersion.schema) / dim $($taxonVersion.dim) / labels $($taxonVersion.labels)"
    }
}

if ($NoPlugins) {
    Write-Host "==> -NoPlugins: skipping all external plugin builds and staging"
} elseif ($Profile -eq "core") {
    Write-Host "==> [Profile=core] Lightweight core bundle: 0 AI weights, preinstalled business plugins"
}

if ($null -ne $cnProtectionJsonl) {
    Write-Host "==> Protection catalog: cn-protection.jsonl ready"
}
foreach ($optTaxon in @("bird_regions.json", "bird_countries.json", "taxonomy.json")) {
    if ($hasTaxonDir -and (Test-Path (Join-Path $taxonDir $optTaxon))) {
        Write-Host "==> Base taxon metadata: data/taxon/$optTaxon ready"
    }
}

if (-not (Test-Path $iconPng)) {
    Write-Warning "Icon not found at $iconPng"
}

$hasExifToolWin = Test-Path $exifToolWinDir
$hasExifToolRoot = Test-Path $exifToolRoot
if ($hasExifToolWin) {
    Write-Host "==> ExifTool Windows runtime: $exifToolWinDir ready (bundled as exiftool/windows/)"
} elseif ($hasExifToolRoot) {
    Write-Host "==> ExifTool runtime directory: $exifToolRoot ready (bundled as exiftool/)"
} else {
    Write-Host "==> ExifTool runtime: local-lib/exiftool not found (runtime falls back to PATH / FlashRaw)"
}

# -VerifyOnly ends here with a clear manifest preview
if ($VerifyOnly) {
    Write-Host ""
    Write-Host "==> Verification passed (version=$Version, config=$Configuration, profile=$Profile, noPlugins=$NoPlugins, portable=$Portable)"
    Write-Host "==> Planned archive contents ($zipName):"
    Write-Host "    $exeName (built from photo-ui)"
    if (Test-Path $brokerBinary) {
        Write-Host "    $brokerBinName (photo-inference-broker; shared ONNX Runtime service next to $exeName)"
    } else {
        Write-Host "    $brokerBinName (not built yet; allowed under -VerifyOnly)"
    }
    Write-Host "    *.dll from $targetDir (e.g. DirectML.dll; onnxruntime is statically linked)"
    if ($hasCatalogDb) {
        Write-Host "    data/bird_catalog.db"
    }
    if ($null -ne $cnProtectionJsonl) {
        Write-Host "    data/cn-protection.jsonl"
    }
    foreach ($metaFile in $baseTaxonFiles) {
        Write-Host "    data/taxon/$metaFile"
    }
    if ($NoPlugins) {
        Write-Host "    (-NoPlugins: skipping preinstalled plugins and plugin binaries)"
    } else {
        $visionPluginBinRel = "bin/$visionBinName"
        Write-Host "    plugins/ (profile=$Profile)"
        Write-Host "    plugins/<bird-pose-tagger|model plugins>/$visionPluginBinRel"
        Write-Host "    plugins/<business plugins>/bin/{$toolsBinName,photo-plugin-xmp$exeSuffix,photo-plugin-records$exeSuffix,photo-plugin-studio$exeSuffix,photo-plugin-archive$exeSuffix,photo-plugin-footprint$exeSuffix,photo-plugin-birdreport$exeSuffix,photo-plugin-ebird$exeSuffix,photo-plugin-atlas$exeSuffix,photo-plugin-recognition-workbench$exeSuffix}"
        if ($Profile -ne "core") {
            if ($hasBirdDet) { Write-Host "    plugins/pitta.detector.bird/{plugin.toml,bird_det.onnx,class_map.json,$visionPluginBinRel}" }
            if ($hasBirdTrace) { Write-Host "    plugins/pitta.classifier.birdtrace/{plugin.toml,birdtrace.onnx,birdtrace_map.json,$visionPluginBinRel}" }
            if ($hasOrgDet) { Write-Host "    plugins/pitta.detector.general/{plugin.toml,org_det.onnx,class_map.json,$visionPluginBinRel}" }
            if ($hasBioclip) { Write-Host "    plugins/pitta.classifier.bioclip25/{plugin.toml,bioclip25h_visual_int8.onnx,txt_emb_bioclip-2.5.npy,txt_emb_bioclip-2.5.json,VERSION,$visionPluginBinRel}" }
        }
    }
    if ($hasExifToolWin) {
        Write-Host "    exiftool/windows/ (+ VERSION.txt if present)"
    } elseif ($hasExifToolRoot) {
        Write-Host "    exiftool/"
    }
    if (Test-Path $iconPng) { Write-Host "    icon.png" }
    if (Test-Path $iconSvg) { Write-Host "    pitta.svg" }
    Write-Host "    NOTICE / LICENSE / LICENSE-AGPL-3.0.txt"
    if ($Portable) {
        Write-Host "    PT.toml (portable mode marker; stores config/logs/thumbs next to pitta.exe)"
    }
    Write-Host ""
    Write-Host "==> Planned outputs:"
    Write-Host "    $zipPath"
    Write-Host "    $shaPath"
    Write-Host ""
    Write-Host "==> -VerifyOnly complete (no build, copy, or archive performed)"
    exit 0
}

# 3. Assemble staging directory
if (Test-Path $stageDir) {
    Remove-Item -Recurse -Force $stageDir
}
New-Item -ItemType Directory -Force -Path (Join-Path $stageDir "data/taxon"), (Join-Path $stageDir "plugins") | Out-Null

Copy-Item -Path $exe -Destination (Join-Path $stageDir $exeName)
Copy-Item -Path $brokerBinary -Destination (Join-Path $stageDir $brokerBinName)

# Collect runtime DLLs from Cargo output directory (primarily DirectML.dll)
Get-ChildItem -Path $targetDir -Filter "*.dll" -File -ErrorAction SilentlyContinue | ForEach-Object {
    Copy-Item -Path $_.FullName -Destination $stageDir
}

# Base catalog DB & metadata (no ONNX/NPY weights in data/)
if ($hasCatalogDb) {
    Copy-Item -Path $catalogDb -Destination (Join-Path $stageDir "data/bird_catalog.db")
}
if ($null -ne $cnProtectionJsonl) {
    Copy-Item -Path $cnProtectionJsonl -Destination (Join-Path $stageDir "data/cn-protection.jsonl")
}
foreach ($metaFile in $baseTaxonFiles) {
    Copy-Item -Path (Join-Path $taxonDir $metaFile) -Destination (Join-Path $stageDir "data/taxon/$metaFile")
}

# Preinstalled plugins (all profiles) are staged exclusively by pitta-pack.
# The host only supports 'process' driver plugins, so no inline fallback manifests are generated here.
if (-not $NoPlugins) {
    $pluginsOutDir = Join-Path $stageDir "plugins"
    $pittaPackBin = if ($env:PITTA_PACK_BIN -and (Test-Path $env:PITTA_PACK_BIN)) {
        $env:PITTA_PACK_BIN
    } else {
        if (-not (Test-Path $pittaPackDir)) {
            throw "Missing plugin packager source dir: $pittaPackDir"
        }
        $goCmd = Get-Command go -ErrorAction SilentlyContinue
        if ($null -eq $goCmd) {
            throw "Preinstalled plugins (-Profile $Profile) require Go toolchain to build $pittaPackDir (or set PITTA_PACK_BIN)"
        }
        $builtPackBin = Join-Path $root "target/pitta-pack.exe"
        $builtPackParent = Split-Path -Parent $builtPackBin
        if (-not (Test-Path $builtPackParent)) {
            New-Item -ItemType Directory -Force -Path $builtPackParent | Out-Null
        }
        Push-Location $pittaPackDir
        try {
            & $goCmd.Source build -o $builtPackBin .
            if ($LASTEXITCODE -ne 0) {
                throw "go build pitta-pack failed with exit code $LASTEXITCODE"
            }
        } finally {
            Pop-Location
        }
        $builtPackBin
    }
    $packArgs = @("stage", "--profile", $Profile, "--out", $pluginsOutDir, "--vision-plugin-binary", $visionPluginBinary, "--tools-plugin-binary", $toolsPluginBinary, "--plugin-binaries-dir", $targetDir)
    if ($Profile -ne "core") {
        $packArgs += @("--models-dir", $modelsDir, "--taxon-dir", $taxonDir)
        if (Test-Path $externalPluginsDir) { $packArgs += @("--external-plugins-dir", $externalPluginsDir) }
        if ($AllowMissingAssets) { $packArgs += "--allow-missing" }
    }
    & $pittaPackBin @packArgs
    if ($LASTEXITCODE -ne 0) {
        throw "pitta-pack stage failed with exit code $LASTEXITCODE"
    }
    if ($Profile -ne "core") {
        $btDir = Join-Path $pluginsOutDir "pitta.classifier.birdtrace"
        if (-not $bundleBirdTrace -and (Test-Path $btDir)) {
            Remove-Item -Recurse -Force $btDir
        }
    }
} else {
    $pluginsOutDir = Join-Path $stageDir "plugins"
    if (Test-Path $pluginsOutDir) {
        Remove-Item -Recurse -Force $pluginsOutDir
    }
}

# Icons & legal notices
if (Test-Path $iconPng) {
    Copy-Item -Path $iconPng -Destination (Join-Path $stageDir "icon.png")
}
if (Test-Path $iconSvg) {
    Copy-Item -Path $iconSvg -Destination (Join-Path $stageDir "pitta.svg")
}
Copy-Item -Path $notice -Destination (Join-Path $stageDir "NOTICE")
Copy-Item -Path $license -Destination (Join-Path $stageDir "LICENSE")
Copy-Item -Path $agpl -Destination (Join-Path $stageDir "LICENSE-AGPL-3.0.txt")

# Bundled ExifTool (prefer Windows-only subtree to avoid shipping Linux Perl scripts)
if ($hasExifToolWin) {
    $stageExif = Join-Path $stageDir "exiftool"
    New-Item -ItemType Directory -Force -Path $stageExif | Out-Null
    Copy-Item -Path $exifToolWinDir -Destination (Join-Path $stageExif "windows") -Recurse -Force
    $exifVer = Join-Path $exifToolRoot "VERSION.txt"
    if (Test-Path $exifVer) {
        Copy-Item -Path $exifVer -Destination (Join-Path $stageExif "VERSION.txt")
    }
} elseif ($hasExifToolRoot) {
    Copy-Item -Path $exifToolRoot -Destination (Join-Path $stageDir "exiftool") -Recurse -Force
}

# Optional portable mode configuration marker (UTF-8 without BOM for Rust toml parser)
if ($Portable) {
    $portableToml = @"
# Pitta portable configuration
# The presence of PT.toml next to pitta.exe activates portable mode:
# config, logs/, thumbs/, global.db, and import_ledger.db are stored in this folder.
# Remove PT.toml to use the default per-user directory (%APPDATA%\pt).
"@ + "`n"
    $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    [System.IO.File]::WriteAllText((Join-Path $stageDir "PT.toml"), $portableToml, $utf8NoBom)
}

# 4. Create ZIP archive
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
if (Test-Path $shaPath) { Remove-Item -Force $shaPath }

$usedBsdtar = $false
$tarCmd = Get-Command tar.exe -ErrorAction SilentlyContinue
if ($null -eq $tarCmd) {
    $tarCmd = Get-Command tar -ErrorAction SilentlyContinue
}
if ($null -ne $tarCmd) {
    $tarVersion = (& $tarCmd.Source --version 2>&1 | Select-Object -First 1)
    if ($tarVersion -match "bsdtar") {
        Push-Location $distDir
        try {
            & $tarCmd.Source -a -c -f $zipName (Split-Path -Leaf $stageDir)
            if ($LASTEXITCODE -ne 0) {
                throw "bsdtar failed with exit code $LASTEXITCODE"
            }
            $usedBsdtar = $true
        } finally {
            Pop-Location
        }
    }
}

if (-not $usedBsdtar) {
    Write-Host "==> bsdtar not found; falling back to .NET ZipFile"
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stageDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Fastest,
        $true
    )
}

# 5. Compute SHA-256 checksum (LF line ending so Linux sha256sum -c verifies cleanly)
$hash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText($shaPath, "$hash  $zipName`n", [System.Text.Encoding]::ASCII)

# 6. Summary
$zipSize = "{0:N1} MB" -f ((Get-Item $zipPath).Length / 1MB)
Write-Host ""
Write-Host "==> Done: $zipPath ($zipSize)"
Write-Host "==> SHA256: $hash ($shaPath)"
Get-ChildItem -Recurse -Depth 2 $stageDir | ForEach-Object {
    Write-Host "    pitta\$($_.FullName.Substring($stageDir.Length + 1))"
}
