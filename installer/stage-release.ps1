param(
    [string]$OutDir = "dist\Shear-x64",
    [switch]$SkipBuild,
    [switch]$BuildSetup
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path

if ([System.IO.Path]::IsPathRooted($OutDir)) {
    $StageDir = [System.IO.Path]::GetFullPath($OutDir)
} else {
    $StageDir = [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $OutDir))
}

function Find-VcVars64 {
    $candidates = New-Object System.Collections.Generic.List[string]

    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vswhere) {
        $latestPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($latestPath) {
            foreach ($p in @($latestPath)) {
                if ($p) {
                    $candidates.Add((Join-Path $p "VC\Auxiliary\Build\vcvars64.bat"))
                }
            }
        }
        $allPaths = & $vswhere -all -products * -property installationPath 2>$null
        if ($allPaths) {
            foreach ($p in @($allPaths)) {
                if ($p) {
                    $candidates.Add((Join-Path $p "VC\Auxiliary\Build\vcvars64.bat"))
                }
            }
        }
    }

    foreach ($year in @("2022", "2019")) {
        foreach ($edition in @("BuildTools", "Community", "Professional", "Enterprise")) {
            foreach ($progRoot in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
                if ($progRoot) {
                    $candidates.Add((Join-Path $progRoot "Microsoft Visual Studio\$year\$edition\VC\Auxiliary\Build\vcvars64.bat"))
                }
            }
        }
    }

    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c)) {
            return $c
        }
    }
    return $null
}

function Import-MsvcEnvironment {
    $hasCl = $null -ne (Get-Command cl.exe -ErrorAction SilentlyContinue)
    $hasLib = $null -ne (Get-Command lib.exe -ErrorAction SilentlyContinue)
    if ($hasCl -and $hasLib) {
        Write-Output "MSVC build tools already present on PATH."
        return
    }

    $vcvars = Find-VcVars64
    if (-not $vcvars) {
        throw "Could not locate MSVC vcvars64.bat. Install Visual Studio Build Tools (C++ x64) or run from an x64 Native Tools Command Prompt."
    }

    Write-Output "Importing MSVC x64 environment from: $vcvars"
    $envLines = & cmd.exe /d /c "`"$vcvars`" >nul 2>&1 && set"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to initialize MSVC environment via $vcvars (exit code $LASTEXITCODE)."
    }

    foreach ($line in $envLines) {
        $eq = $line.IndexOf('=')
        if ($eq -gt 0) {
            $name = $line.Substring(0, $eq)
            $val = $line.Substring($eq + 1)
            [System.Environment]::SetEnvironmentVariable($name, $val, "Process")
        }
    }

    if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
        throw "cl.exe is still unavailable after running $vcvars."
    }
}

function Invoke-Checked {
    param(
        [string]$FilePath,
        [string[]]$Arguments
    )
    Write-Output ("> {0} {1}" -f $FilePath, ($Arguments -join " "))
    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed with exit code ${LASTEXITCODE}: $FilePath $($Arguments -join ' ')"
    }
}

function Test-UnsafeCleanTarget {
    param([string]$TargetPath)
    $norm = [System.IO.Path]::GetFullPath($TargetPath).TrimEnd('\')
    $root = [System.IO.Path]::GetPathRoot($norm).TrimEnd('\')
    if ($norm.Equals($root, [System.StringComparison]::OrdinalIgnoreCase)) {
        return $true
    }
    $repoNorm = [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\')
    if ($norm.Equals($repoNorm, [System.StringComparison]::OrdinalIgnoreCase)) {
        return $true
    }
    return $false
}

function Find-MakeAppx {
    $cmd = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $found = New-Object System.Collections.Generic.List[object]
    foreach ($progRoot in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        if (-not $progRoot) { continue }
        $kitsBin = Join-Path $progRoot "Windows Kits\10\bin"
        if (-not (Test-Path -LiteralPath $kitsBin)) { continue }
        foreach ($verDir in @(Get-ChildItem -LiteralPath $kitsBin -Directory)) {
            $candidate = Join-Path $verDir.FullName "x64\makeappx.exe"
            if (Test-Path -LiteralPath $candidate) {
                $parsedVer = $null
                [void][System.Version]::TryParse($verDir.Name, [ref]$parsedVer)
                $found.Add([PSCustomObject]@{
                    Version = if ($parsedVer) { $parsedVer } else { [System.Version]::new(0, 0) }
                    Path    = $candidate
                })
            }
        }
    }

    if ($found.Count -gt 0) {
        return ($found | Sort-Object -Property Version -Descending | Select-Object -First 1).Path
    }
    return $null
}

function Test-SparsePackageManifest {
    param([string]$SparsePkgDir)

    $manifestPath = Join-Path $SparsePkgDir "AppxManifest.xml"
    if (-not (Test-Path -LiteralPath $manifestPath)) {
        throw "Sparse package manifest missing: $manifestPath"
    }

    [xml]$doc = [System.IO.File]::ReadAllText($manifestPath)
    $ns = New-Object System.Xml.XmlNamespaceManager($doc.NameTable)
    $ns.AddNamespace("appx", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
    $ns.AddNamespace("uap", "http://schemas.microsoft.com/appx/manifest/uap/windows10")

    $logoNode = $doc.SelectSingleNode("/appx:Package/appx:Properties/appx:Logo", $ns)
    if (-not $logoNode -or [string]::IsNullOrWhiteSpace($logoNode.InnerText)) {
        throw "AppxManifest.xml is missing required <Properties><Logo> element: $manifestPath"
    }
    $logoAssetPath = Join-Path $SparsePkgDir $logoNode.InnerText.Trim()
    if (-not (Test-Path -LiteralPath $logoAssetPath)) {
        throw "AppxManifest.xml <Logo> references missing file: $logoAssetPath"
    }

    $visualNode = $doc.SelectSingleNode("/appx:Package/appx:Applications/appx:Application/uap:VisualElements", $ns)
    if (-not $visualNode) {
        throw "AppxManifest.xml is missing <uap:VisualElements>: $manifestPath"
    }
    foreach ($attrName in @("Square150x150Logo", "Square44x44Logo")) {
        $rel = $visualNode.GetAttribute($attrName)
        if ([string]::IsNullOrWhiteSpace($rel)) {
            throw "AppxManifest.xml <uap:VisualElements> is missing attribute '$attrName'."
        }
        $assetPath = Join-Path $SparsePkgDir $rel.Trim()
        if (-not (Test-Path -LiteralPath $assetPath)) {
            throw "AppxManifest.xml $attrName references missing file: $assetPath"
        }
    }

    $makeAppx = Find-MakeAppx
    if ($makeAppx) {
        $tempMsix = Join-Path $env:TEMP ("shear-manifest-check-" + [guid]::NewGuid().ToString("N") + ".msix")
        try {
            Write-Output "Validating staged sparse-pkg manifest via makeappx.exe..."
            Invoke-Checked $makeAppx @("pack", "/d", $SparsePkgDir, "/p", $tempMsix, "/nv", "/o")
            if (-not (Test-Path -LiteralPath $tempMsix)) {
                throw "makeappx.exe succeeded but produced no output package at $tempMsix"
            }
            $msixInfo = Get-Item -LiteralPath $tempMsix
            if ($msixInfo.Length -le 0) {
                throw "makeappx.exe produced an empty package at $tempMsix"
            }
            Write-Output ("Verified sparse-pkg AppxManifest.xml via makeappx.exe ({0} bytes test pack, cleaned up)." -f $msixInfo.Length)
        } finally {
            if (Test-Path -LiteralPath $tempMsix) {
                Remove-Item -LiteralPath $tempMsix -Force
            }
        }
    } else {
        Write-Warning "Windows SDK makeappx.exe not found; skipped MSIX schema pack validation (XML asset checks passed)."
    }
}

Push-Location -LiteralPath $RepoRoot
try {
    if (-not $SkipBuild) {
        Import-MsvcEnvironment
        Invoke-Checked "cargo" @("build", "--release", "--bin", "shear")
        Invoke-Checked "cargo" @("build", "--profile", "shell-release", "-p", "shear-shell-ext")
        Invoke-Checked "cargo" @("build", "--release", "-p", "shear-lgpl-verify")
    }

    $exeSrc = Join-Path $RepoRoot "target\release\shear.exe"
    $shellDllSrc = Join-Path $RepoRoot "target\shell-release\shear_shell_ext.dll"
    $verifyExe = Join-Path $RepoRoot "target\release\shear-lgpl-verify.exe"
    $mediaBinSrc = Join-Path $RepoRoot ".local-media\bin"
    $mediaLicensesSrc = Join-Path $RepoRoot ".local-media\licenses"
    $repoLicensesSrc = Join-Path $RepoRoot "licenses"
    $sparseDirSrc = Join-Path $RepoRoot "installer\sparse-pkg"
    $sparseManifestSrc = Join-Path $sparseDirSrc "AppxManifest.xml"
    $sparseAssetsSrc = Join-Path $sparseDirSrc "Assets"

    $requiredFiles = @(
        $exeSrc,
        $shellDllSrc,
        $verifyExe,
        (Join-Path $mediaBinSrc "libmpv-2.dll"),
        (Join-Path $RepoRoot "LICENSE"),
        (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md"),
        $repoLicensesSrc,
        $sparseManifestSrc,
        (Join-Path $sparseAssetsSrc "Square150x150Logo.png"),
        (Join-Path $sparseAssetsSrc "StoreLogo.png"),
        (Join-Path $sparseAssetsSrc "Square44x44Logo.png"),
        (Join-Path $RepoRoot "installer\install-local.ps1"),
        (Join-Path $RepoRoot "installer\uninstall-local.ps1")
    )
    foreach ($req in $requiredFiles) {
        if (-not (Test-Path -LiteralPath $req)) {
            throw "Required release artifact missing: $req"
        }
    }

    $dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($dumpbin) {
        $exports = & $dumpbin.Source /nologo /exports $shellDllSrc
        if ($LASTEXITCODE -ne 0) {
            throw "dumpbin /exports failed for $shellDllSrc (exit code $LASTEXITCODE)."
        }
        $exportText = $exports -join "`n"
        foreach ($sym in @("DllGetClassObject", "DllCanUnloadNow")) {
            if ($exportText -notmatch "\b$sym\b") {
                throw "Expected COM export '$sym' missing from $shellDllSrc."
            }
        }
        Write-Output "Verified COM exports in shear_shell_ext.dll: DllGetClassObject, DllCanUnloadNow"
    }

    if (Test-UnsafeCleanTarget $StageDir) {
        throw "Refusing to clean unsafe staging path: $StageDir"
    }
    if (Test-Path -LiteralPath $StageDir) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force
    }

    $stageBin = Join-Path $StageDir "bin"
    $stageSparse = Join-Path $StageDir "sparse-pkg"
    $stageSparseAssets = Join-Path $stageSparse "Assets"
    New-Item -ItemType Directory -Path $StageDir, $stageBin, $stageSparseAssets -Force | Out-Null

    Copy-Item -LiteralPath $exeSrc -Destination (Join-Path $StageDir "shear.exe") -Force
    Copy-Item -LiteralPath $shellDllSrc -Destination (Join-Path $StageDir "shear_shell_ext.dll") -Force

    $dllFiles = @(Get-ChildItem -LiteralPath $mediaBinSrc -Filter "*.dll" -File)
    if ($dllFiles.Count -eq 0) {
        throw "No DLLs found in $mediaBinSrc"
    }
    foreach ($dll in $dllFiles) {
        Copy-Item -LiteralPath $dll.FullName -Destination (Join-Path $stageBin $dll.Name) -Force
    }

    $stageLicenses = Join-Path $StageDir "licenses"
    New-Item -ItemType Directory -Path $stageLicenses -Force | Out-Null
    if (Test-Path -LiteralPath $mediaLicensesSrc) {
        foreach ($licItem in @(Get-ChildItem -LiteralPath $mediaLicensesSrc -Force)) {
            Copy-Item -LiteralPath $licItem.FullName -Destination (Join-Path $stageLicenses $licItem.Name) -Recurse -Force
        }
    }
    foreach ($licItem in @(Get-ChildItem -LiteralPath $repoLicensesSrc -Force)) {
        Copy-Item -LiteralPath $licItem.FullName -Destination (Join-Path $stageLicenses $licItem.Name) -Recurse -Force
    }

    Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $StageDir "LICENSE") -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md") -Destination (Join-Path $StageDir "THIRD_PARTY_NOTICES.md") -Force
    $signingPolicy = Join-Path $RepoRoot "CODE_SIGNING_POLICY.md"
    if (Test-Path -LiteralPath $signingPolicy) {
        Copy-Item -LiteralPath $signingPolicy -Destination (Join-Path $StageDir "CODE_SIGNING_POLICY.md") -Force
    }

    Copy-Item -LiteralPath $sparseManifestSrc -Destination (Join-Path $stageSparse "AppxManifest.xml") -Force
    $sparsePngs = @(Get-ChildItem -LiteralPath $sparseAssetsSrc -Filter "*.png" -File)
    if ($sparsePngs.Count -eq 0) {
        throw "No PNG assets found in $sparseAssetsSrc"
    }
    foreach ($png in $sparsePngs) {
        Copy-Item -LiteralPath $png.FullName -Destination (Join-Path $stageSparseAssets $png.Name) -Force
    }

    Copy-Item -LiteralPath (Join-Path $RepoRoot "installer\install-local.ps1") -Destination (Join-Path $StageDir "install-local.ps1") -Force
    Copy-Item -LiteralPath (Join-Path $RepoRoot "installer\uninstall-local.ps1") -Destination (Join-Path $StageDir "uninstall-local.ps1") -Force

    Test-SparsePackageManifest -SparsePkgDir $stageSparse

    Write-Output "Running LGPL compliance and bundle gate against staged directory: $StageDir"
    Invoke-Checked $verifyExe @($stageBin, "--bundle", $StageDir)

    if ($BuildSetup) {
        $iscc = Get-Command iscc.exe -ErrorAction SilentlyContinue
        $isccPath = if ($iscc) { $iscc.Source } else { $null }
        if (-not $isccPath) {
            foreach ($cand in @(
                (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
                (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
            )) {
                if ($cand -and (Test-Path -LiteralPath $cand)) {
                    $isccPath = $cand
                    break
                }
            }
        }
        if ($isccPath) {
            Invoke-Checked $isccPath @("/DStageDir=$StageDir", (Join-Path $RepoRoot "installer\setup.iss"))
        } else {
            Write-Warning "Inno Setup (iscc.exe) not found; skipping installer\setup.iss build."
        }
    }

    $stagedFiles = @(Get-ChildItem -LiteralPath $StageDir -Recurse -File)
    $totalBytes = ($stagedFiles | Measure-Object -Property Length -Sum).Sum
    Write-Output ("Staged Shear bundle successfully in {0} ({1} files, {2:N2} MiB)." -f $StageDir, $stagedFiles.Count, ($totalBytes / 1MB))
} finally {
    Pop-Location
}
