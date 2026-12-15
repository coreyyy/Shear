param(
    [string]$InstallDir = "",
    [switch]$KeepPrefs,
    [switch]$NoRegistry,
    [switch]$NoStartMenu,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$AppName = "Shear"
$ManifestFileName = ".shear-manifest.json"
$SupportedExtensions = @(
    ".mp4", ".mkv", ".mov", ".ts", ".m2ts", ".webm", ".avi", ".m4v",
    ".mp3", ".flac", ".wav", ".m4a", ".opus"
)

$UserStateFiles = @(
    "prefs.json",
    "recent_files.json",
    "session.log",
    "last-crash.log",
    "staging-journal.tsv"
)

$FallbackOwnedFiles = @(
    "shear.exe",
    "shear_shell_ext.dll",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "CODE_SIGNING_POLICY.md",
    "install-local.ps1",
    "uninstall-local.ps1",
    $ManifestFileName,
    "bin\avutil-61.dll",
    "bin\avcodec-63.dll",
    "bin\avformat-63.dll",
    "bin\avfilter-12.dll",
    "bin\swscale-10.dll",
    "bin\swresample-7.dll",
    "bin\libmpv-2.dll",
    "licenses\Copyright-mpv.txt",
    "licenses\LICENSE-dav1d.txt",
    "licenses\LICENSE-ffmpeg-LGPLv2.1.txt",
    "licenses\LICENSE-ffmpeg.md",
    "licenses\LICENSE-freetype-FTL.txt",
    "licenses\LICENSE-freetype.txt",
    "licenses\LICENSE-fribidi-LGPLv2.1.txt",
    "licenses\LICENSE-geist-OFL-1.1.txt",
    "licenses\LICENSE-glslang-BSD.txt",
    "licenses\LICENSE-GPLv3.txt",
    "licenses\LICENSE-gpui-Apache2.txt",
    "licenses\LICENSE-harfbuzz-MIT.txt",
    "licenses\LICENSE-LGPLv3.txt",
    "licenses\LICENSE-libass-ISC.txt",
    "licenses\LICENSE-libplacebo-LGPLv2.1.txt",
    "licenses\LICENSE-lucide-ISC.txt",
    "licenses\LICENSE-mpv-LGPLv2.1.txt",
    "licenses\LICENSE-shaderc-Apache2.txt",
    "licenses\LICENSE-spirv-cross-MIT.txt",
    "licenses\LICENSE-zimg.txt",
    "licenses\LICENSE-zlib.txt",
    "sparse-pkg\AppxManifest.xml",
    "sparse-pkg\Shear-Shell.msix",
    "sparse-pkg\Assets\Square150x150Logo.png",
    "sparse-pkg\Assets\StoreLogo.png",
    "sparse-pkg\Assets\Square44x44Logo.png"
)

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if ($PSScriptRoot -and ((Test-Path -LiteralPath (Join-Path $PSScriptRoot $ManifestFileName)) -or (Test-Path -LiteralPath (Join-Path $PSScriptRoot "shear.exe")))) {
        $InstallDir = $PSScriptRoot
    } else {
        $InstallDir = Join-Path $env:LOCALAPPDATA "Shear"
    }
}

$fullInstall = [System.IO.Path]::GetFullPath($InstallDir)
$installRoot = [System.IO.Path]::GetPathRoot($fullInstall)
$ResolvedInstall = if ($fullInstall.Length -gt $installRoot.Length) { $fullInstall.TrimEnd('\', '/') } else { $fullInstall }

function Invoke-ShellNotifyAssociationsChanged {
    if (-not ("Shear.ShellNotify" -as [type])) {
        Add-Type -Namespace "Shear" -Name "ShellNotify" -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("shell32.dll", CharSet = System.Runtime.InteropServices.CharSet.Auto, SetLastError = true)]
public static extern void SHChangeNotify(int wEventId, uint uFlags, System.IntPtr dwItem1, System.IntPtr dwItem2);
"@
    }
    [Shear.ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
}

function Remove-RegKeyIfPresent {
    param([string]$KeyPath)
    if (Test-Path -LiteralPath $KeyPath) {
        if ($DryRun) {
            Write-Output "[DryRun] Remove registry key: $KeyPath"
        } else {
            Remove-Item -LiteralPath $KeyPath -Recurse -Force
        }
    } elseif ($DryRun) {
        Write-Output "[DryRun] Registry key already absent: $KeyPath"
    }
}

function Test-UnsafeUninstallTarget {
    param([string]$TargetPath)
    $norm = [System.IO.Path]::GetFullPath($TargetPath).TrimEnd('\')
    $root = [System.IO.Path]::GetPathRoot($norm).TrimEnd('\')
    if ($norm.Equals($root, [System.StringComparison]::OrdinalIgnoreCase)) {
        return $true
    }
    foreach ($protected in @($env:LOCALAPPDATA, $env:APPDATA, $env:USERPROFILE, $env:TEMP, $env:SystemRoot)) {
        if ($protected) {
            $pNorm = [System.IO.Path]::GetFullPath($protected).TrimEnd('\')
            if ($norm.Equals($pNorm, [System.StringComparison]::OrdinalIgnoreCase)) {
                return $true
            }
        }
    }
    return $false
}

function Assert-BinaryNotLocked {
    param(
        [string]$FilePath,
        [string]$DisplayName
    )
    if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) {
        return
    }
    $stream = $null
    try {
        $stream = [System.IO.File]::Open(
            $FilePath,
            [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::ReadWrite,
            [System.IO.FileShare]::None
        )
    } catch [System.IO.IOException] {
        throw "Shear appears to be running ($DisplayName is locked). Close Shear and try again."
    } catch [System.UnauthorizedAccessException] {
        throw "Shear appears to be running ($DisplayName is locked). Close Shear and try again."
    } finally {
        if ($null -ne $stream) {
            $stream.Dispose()
        }
    }
}

function Resolve-SafeChildPath {
    param(
        [string]$BaseDir,
        [string]$RelativePath
    )
    if ([string]::IsNullOrWhiteSpace($RelativePath)) {
        return $null
    }
    if ([System.IO.Path]::IsPathRooted($RelativePath)) {
        return $null
    }
    $baseNorm = [System.IO.Path]::GetFullPath($BaseDir).TrimEnd('\')
    $candidate = [System.IO.Path]::GetFullPath((Join-Path $baseNorm $RelativePath))
    if (-not $candidate.StartsWith($baseNorm + "\", [System.StringComparison]::OrdinalIgnoreCase)) {
        return $null
    }
    return $candidate
}

function Get-OwnedRelativeFiles {
    param([string]$TargetDir)
    $set = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $manifestPath = Join-Path $TargetDir $ManifestFileName
    $loadedManifest = $false

    if (Test-Path -LiteralPath $manifestPath -PathType Leaf) {
        $parsed = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
        if ($null -ne $parsed -and $parsed.PSObject.Properties['files']) {
            foreach ($entry in @($parsed.files)) {
                if ($entry) {
                    $clean = ([string]$entry).Replace('/', '\').TrimStart('\')
                    if (-not [string]::IsNullOrWhiteSpace($clean)) {
                        [void]$set.Add($clean)
                    }
                }
            }
            [void]$set.Add($ManifestFileName)
            $loadedManifest = $true
        }
    }

    if (-not $loadedManifest) {
        foreach ($entry in $FallbackOwnedFiles) {
            [void]$set.Add($entry)
        }
    }

    if (-not $KeepPrefs) {
        foreach ($stateFile in $UserStateFiles) {
            [void]$set.Add($stateFile)
        }
        foreach ($diag in @(Get-ChildItem -LiteralPath $TargetDir -Filter "shear-diagnostics-*.txt" -File -ErrorAction SilentlyContinue)) {
            [void]$set.Add($diag.Name)
        }
    }

    return @($set)
}

function Move-OutOfTargetDirectory {
    param([string]$TargetDir)
    $loc = Get-Location
    if ($loc.Provider.Name -ne "FileSystem") {
        return
    }
    $cwdNorm = [System.IO.Path]::GetFullPath($loc.ProviderPath).TrimEnd('\')
    $instNorm = $TargetDir.TrimEnd('\')
    if ($cwdNorm.Equals($instNorm, [System.StringComparison]::OrdinalIgnoreCase) -or $cwdNorm.StartsWith("$instNorm\", [System.StringComparison]::OrdinalIgnoreCase)) {
        Set-Location -LiteralPath $env:TEMP
    }
}

function Remove-DirectoryIfEmpty {
    param([string]$DirPath)
    if (-not (Test-Path -LiteralPath $DirPath -PathType Container)) {
        return
    }
    $remaining = @(Get-ChildItem -LiteralPath $DirPath -Force)
    if ($remaining.Count -eq 0) {
        if ($DryRun) {
            Write-Output "[DryRun] Remove empty directory: $DirPath"
        } else {
            Remove-Item -LiteralPath $DirPath -Force
        }
    }
}

if (Test-UnsafeUninstallTarget $ResolvedInstall) {
    throw "Refusing to uninstall unsafe directory: $ResolvedInstall"
}

$installDirExists = Test-Path -LiteralPath $ResolvedInstall -PathType Container
$filesToRemove = @()

if ($installDirExists) {
    $manifestCheck = Join-Path $ResolvedInstall $ManifestFileName
    $exeCheck = Join-Path $ResolvedInstall "shear.exe"
    if (-not (Test-Path -LiteralPath $manifestCheck -PathType Leaf) -and -not (Test-Path -LiteralPath $exeCheck -PathType Leaf)) {
        throw "Refusing to uninstall: '$ResolvedInstall' does not look like a Shear installation (neither $ManifestFileName nor shear.exe found)."
    }

    Assert-BinaryNotLocked -FilePath $exeCheck -DisplayName "shear.exe"
    Assert-BinaryNotLocked -FilePath (Join-Path $ResolvedInstall "shear_shell_ext.dll") -DisplayName "shear_shell_ext.dll"

    $filesToRemove = Get-OwnedRelativeFiles -TargetDir $ResolvedInstall
}

if (-not $NoRegistry) {
    Remove-RegKeyIfPresent "HKCU:\Software\Classes\Applications\shear.exe"
    foreach ($ext in $SupportedExtensions) {
        Remove-RegKeyIfPresent "HKCU:\Software\Classes\SystemFileAssociations\$ext\shell\Shear"
    }
    Remove-RegKeyIfPresent "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Shear"

    if ($DryRun) {
        Write-Output "[DryRun] Notify Explorer via SHChangeNotify(SHCNE_ASSOCCHANGED)"
    } else {
        Invoke-ShellNotifyAssociationsChanged
        Write-Output "Removed HKCU Shear registry entries and notified Explorer."
    }
}

if (-not $NoStartMenu) {
    $shortcutPath = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\$AppName.lnk"
    if (Test-Path -LiteralPath $shortcutPath) {
        if ($DryRun) {
            Write-Output "[DryRun] Remove Start Menu shortcut: $shortcutPath"
        } else {
            Remove-Item -LiteralPath $shortcutPath -Force
            Write-Output "Removed Start Menu shortcut: $shortcutPath"
        }
    } elseif ($DryRun) {
        Write-Output "[DryRun] Start Menu shortcut already absent: $shortcutPath"
    }
}

if ($installDirExists) {
    $deferredLast = New-Object System.Collections.Generic.List[string]
    $regularFiles = New-Object System.Collections.Generic.List[string]

    foreach ($relPath in $filesToRemove) {
        $resolved = Resolve-SafeChildPath -BaseDir $ResolvedInstall -RelativePath $relPath
        if (-not $resolved) {
            continue
        }
        if ($relPath.Equals($ManifestFileName, [System.StringComparison]::OrdinalIgnoreCase) -or
            $relPath.Equals("uninstall-local.ps1", [System.StringComparison]::OrdinalIgnoreCase)) {
            $deferredLast.Add($resolved)
        } else {
            $regularFiles.Add($resolved)
        }
    }

    if ($KeepPrefs) {
        foreach ($stateFile in $UserStateFiles) {
            $statePath = Join-Path $ResolvedInstall $stateFile
            if (Test-Path -LiteralPath $statePath -PathType Leaf) {
                if ($DryRun) {
                    Write-Output "[DryRun] Preserve user file: $statePath"
                }
            }
        }
    }

    foreach ($filePath in $regularFiles) {
        if (Test-Path -LiteralPath $filePath -PathType Leaf) {
            if ($DryRun) {
                Write-Output "[DryRun] Remove file: $filePath"
            } else {
                Remove-Item -LiteralPath $filePath -Force
            }
        }
    }

    foreach ($filePath in $deferredLast) {
        if (Test-Path -LiteralPath $filePath -PathType Leaf) {
            if ($DryRun) {
                Write-Output "[DryRun] Remove file: $filePath"
            } else {
                Remove-Item -LiteralPath $filePath -Force
            }
        }
    }

    $candidateDirs = @(
        (Join-Path $ResolvedInstall "sparse-pkg\Assets"),
        (Join-Path $ResolvedInstall "sparse-pkg"),
        (Join-Path $ResolvedInstall "licenses"),
        (Join-Path $ResolvedInstall "bin")
    )
    foreach ($dirPath in $candidateDirs) {
        Remove-DirectoryIfEmpty -DirPath $dirPath
    }

    if (-not $DryRun) {
        $remaining = @(Get-ChildItem -LiteralPath $ResolvedInstall -Force)
        if ($remaining.Count -eq 0) {
            Move-OutOfTargetDirectory -TargetDir $ResolvedInstall
            Remove-Item -LiteralPath $ResolvedInstall -Force
            Write-Output "Removed Shear install directory: $ResolvedInstall"
        } else {
            Write-Output "Removed Shear files from $ResolvedInstall (preserved remaining user files)."
        }
    } else {
        Write-Output "[DryRun] Would remove $ResolvedInstall only if empty after deleting Shear-owned files."
    }
} elseif ($DryRun) {
    Write-Output "[DryRun] Install directory already absent: $ResolvedInstall"
}

if ($DryRun) {
    Write-Output "Dry-run complete. No files, shortcuts, or registry keys were modified."
} else {
    Write-Output "Shear uninstall complete."
}
