param(
    [string]$SourceDir = "",
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Shear"),
    [switch]$NoRegistry,
    [switch]$NoStartMenu,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$AppName = "Shear"
$AppVersion = "0.1.0"
$AppPublisher = "Shear Contributors"
$ManifestFileName = ".shear-manifest.json"
$SupportedExtensions = @(
    ".mp4", ".mkv", ".mov", ".ts", ".m2ts", ".webm", ".avi", ".m4v",
    ".mp3", ".flac", ".wav", ".m4a", ".opus"
)

function Resolve-NormalizedPath {
    param([string]$PathValue)
    $full = [System.IO.Path]::GetFullPath($PathValue)
    $root = [System.IO.Path]::GetPathRoot($full)
    if ($full.Length -gt $root.Length) {
        return $full.TrimEnd('\', '/')
    }
    return $full
}

if (-not $SourceDir) {
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot "shear.exe")) {
        $SourceDir = $PSScriptRoot
    } else {
        $repoDist = Join-Path (Split-Path $PSScriptRoot -Parent) "dist\Shear-x64"
        $SourceDir = $repoDist
    }
}

$ResolvedSource = Resolve-NormalizedPath $SourceDir
$ResolvedInstall = Resolve-NormalizedPath $InstallDir

$srcExe = Join-Path $ResolvedSource "shear.exe"
$srcMpv = Join-Path $ResolvedSource "bin\libmpv-2.dll"
if (-not (Test-Path -LiteralPath $srcExe)) {
    throw "Source payload missing shear.exe at '$srcExe'. Run installer\stage-release.ps1 first or pass -SourceDir."
}
if (-not (Test-Path -LiteralPath $srcMpv)) {
    throw "Source payload missing bin\libmpv-2.dll at '$srcMpv'. Run installer\stage-release.ps1 first or pass -SourceDir."
}

function Invoke-ShellNotifyAssociationsChanged {
    if (-not ("Shear.ShellNotify" -as [type])) {
        Add-Type -Namespace "Shear" -Name "ShellNotify" -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("shell32.dll", CharSet = System.Runtime.InteropServices.CharSet.Auto, SetLastError = true)]
public static extern void SHChangeNotify(int wEventId, uint uFlags, System.IntPtr dwItem1, System.IntPtr dwItem2);
"@
    }
    [Shear.ShellNotify]::SHChangeNotify(0x08000000, 0x0000, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
}

function Set-RegValue {
    param(
        [string]$KeyPath,
        [string]$Name,
        [object]$Value,
        [string]$Type = "String"
    )
    if ($DryRun) {
        Write-Output ("[DryRun] Registry set {0} :: {1} ({2}) = {3}" -f $KeyPath, $Name, $Type, $Value)
        return
    }
    if (-not (Test-Path -LiteralPath $KeyPath)) {
        New-Item -Path $KeyPath -Force | Out-Null
    }
    if ($Name -eq "(Default)") {
        Set-Item -LiteralPath $KeyPath -Value ([string]$Value) -Force | Out-Null
    } else {
        New-ItemProperty -LiteralPath $KeyPath -Name $Name -Value $Value -PropertyType $Type -Force | Out-Null
    }
}

function Add-ManifestEntry {
    param(
        [System.Collections.Generic.HashSet[string]]$Set,
        [string]$RelativePath
    )
    $clean = $RelativePath.Replace('/', '\').TrimStart('\')
    if (-not [string]::IsNullOrWhiteSpace($clean)) {
        [void]$Set.Add($clean)
    }
}

function Copy-PayloadDirectory {
    param(
        [string]$FromDir,
        [string]$ToDir,
        [string]$RelativePrefix,
        [System.Collections.Generic.HashSet[string]]$ManifestSet
    )
    if (-not (Test-Path -LiteralPath $FromDir)) {
        return
    }
    $fromNorm = (Resolve-NormalizedPath $FromDir) + "\"
    $files = @(Get-ChildItem -LiteralPath $FromDir -Recurse -File -Force)
    if ($files.Count -eq 0) {
        return
    }
    if ($DryRun) {
        Write-Output ("[DryRun] Copy {0} payload file(s) from '{1}' -> '{2}' (preserving unrelated files)" -f $files.Count, $FromDir, $ToDir)
        foreach ($f in $files) {
            $subRel = $f.FullName.Substring($fromNorm.Length)
            Add-ManifestEntry -Set $ManifestSet -RelativePath (Join-Path $RelativePrefix $subRel)
        }
        return
    }
    if (-not (Test-Path -LiteralPath $ToDir)) {
        New-Item -ItemType Directory -Path $ToDir -Force | Out-Null
    }
    foreach ($f in $files) {
        $subRel = $f.FullName.Substring($fromNorm.Length)
        $dstFile = Join-Path $ToDir $subRel
        $dstParent = Split-Path -Path $dstFile -Parent
        if ($dstParent -and -not (Test-Path -LiteralPath $dstParent)) {
            New-Item -ItemType Directory -Path $dstParent -Force | Out-Null
        }
        Copy-Item -LiteralPath $f.FullName -Destination $dstFile -Force
        Add-ManifestEntry -Set $ManifestSet -RelativePath (Join-Path $RelativePrefix $subRel)
    }
}

function Write-InstallManifest {
    param(
        [string]$TargetDir,
        [System.Collections.Generic.HashSet[string]]$ManifestSet
    )
    Add-ManifestEntry -Set $ManifestSet -RelativePath $ManifestFileName
    $sortedFiles = @($ManifestSet | Sort-Object)
    $manifestPath = Join-Path $TargetDir $ManifestFileName
    if ($DryRun) {
        Write-Output ("[DryRun] Write install manifest '{0}' ({1} entries)" -f $manifestPath, $sortedFiles.Count)
        return
    }
    $payload = [ordered]@{
        schema_version = 1
        app            = $AppName
        version        = $AppVersion
        files          = $sortedFiles
    }
    $json = $payload | ConvertTo-Json -Depth 4
    $tmpPath = "$manifestPath.tmp"
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($tmpPath, $json + "`n", $utf8NoBom)
    Move-Item -LiteralPath $tmpPath -Destination $manifestPath -Force
}

$manifestFiles = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

$rootFiles = @(
    "shear.exe",
    "shear_shell_ext.dll",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
    "CODE_SIGNING_POLICY.md",
    "install-local.ps1",
    "uninstall-local.ps1"
)

$sameDir = $ResolvedSource.TrimEnd('\').Equals($ResolvedInstall.TrimEnd('\'), [System.StringComparison]::OrdinalIgnoreCase)

if ($sameDir) {
    Write-Output "Source and install directories match ($ResolvedInstall); skipping file copy."
    $existingManifestPath = Join-Path $ResolvedInstall $ManifestFileName
    $loadedExistingManifest = $false
    if (Test-Path -LiteralPath $existingManifestPath) {
        try {
            $prev = Get-Content -LiteralPath $existingManifestPath -Raw | ConvertFrom-Json
            if ($null -ne $prev -and $prev.PSObject.Properties['files']) {
                foreach ($entry in @($prev.files)) {
                    if ($entry) {
                        Add-ManifestEntry -Set $manifestFiles -RelativePath ([string]$entry)
                    }
                }
                $loadedExistingManifest = $true
            }
        } catch {
            $loadedExistingManifest = $false
        }
    }
    foreach ($fileName in $rootFiles) {
        $existingFile = Join-Path $ResolvedInstall $fileName
        if (Test-Path -LiteralPath $existingFile) {
            Add-ManifestEntry -Set $manifestFiles -RelativePath $fileName
        }
    }
    $installedUninstallCheck = Join-Path $ResolvedInstall "uninstall-local.ps1"
    if (-not (Test-Path -LiteralPath $installedUninstallCheck)) {
        $fallbackUninstall = Join-Path $PSScriptRoot "uninstall-local.ps1"
        if (Test-Path -LiteralPath $fallbackUninstall) {
            if ($DryRun) {
                Write-Output "[DryRun] Copy '$fallbackUninstall' -> '$installedUninstallCheck'"
            } else {
                Copy-Item -LiteralPath $fallbackUninstall -Destination $installedUninstallCheck -Force
            }
            Add-ManifestEntry -Set $manifestFiles -RelativePath "uninstall-local.ps1"
        }
    }
    if (-not $loadedExistingManifest) {
        $knownInPlaceFiles = @(
            "bin\avutil-61.dll",
            "bin\avcodec-63.dll",
            "bin\avformat-63.dll",
            "bin\avfilter-12.dll",
            "bin\swscale-10.dll",
            "bin\swresample-7.dll",
            "bin\libmpv-2.dll",
            "sparse-pkg\AppxManifest.xml",
            "sparse-pkg\Shear-Shell.msix",
            "sparse-pkg\Assets\Square150x150Logo.png",
            "sparse-pkg\Assets\StoreLogo.png",
            "sparse-pkg\Assets\Square44x44Logo.png"
        )
        foreach ($rel in $knownInPlaceFiles) {
            if (Test-Path -LiteralPath (Join-Path $ResolvedInstall $rel) -PathType Leaf) {
                Add-ManifestEntry -Set $manifestFiles -RelativePath $rel
            }
        }
        $licDir = Join-Path $ResolvedInstall "licenses"
        if (Test-Path -LiteralPath $licDir -PathType Container) {
            foreach ($f in @(Get-ChildItem -LiteralPath $licDir -File -Force)) {
                if ($f.Name -like "LICENSE-*" -or $f.Name -eq "Copyright-mpv.txt") {
                    Add-ManifestEntry -Set $manifestFiles -RelativePath (Join-Path "licenses" $f.Name)
                }
            }
        }
    }
} else {
    if ($DryRun) {
        Write-Output "[DryRun] Ensure install directory '$ResolvedInstall' (preserving existing unrelated files and prefs)"
    } else {
        New-Item -ItemType Directory -Path $ResolvedInstall -Force | Out-Null
    }

    foreach ($fileName in $rootFiles) {
        $srcFile = Join-Path $ResolvedSource $fileName
        if (-not (Test-Path -LiteralPath $srcFile) -and ($fileName -eq "install-local.ps1" -or $fileName -eq "uninstall-local.ps1")) {
            $fallbackScript = Join-Path $PSScriptRoot $fileName
            if (Test-Path -LiteralPath $fallbackScript) {
                $srcFile = $fallbackScript
            }
        }
        if (Test-Path -LiteralPath $srcFile) {
            $dstFile = Join-Path $ResolvedInstall $fileName
            if ($DryRun) {
                Write-Output "[DryRun] Copy '$srcFile' -> '$dstFile'"
            } else {
                Copy-Item -LiteralPath $srcFile -Destination $dstFile -Force
            }
            Add-ManifestEntry -Set $manifestFiles -RelativePath $fileName
        }
    }

    foreach ($subDir in @("bin", "licenses", "sparse-pkg")) {
        Copy-PayloadDirectory `
            -FromDir (Join-Path $ResolvedSource $subDir) `
            -ToDir (Join-Path $ResolvedInstall $subDir) `
            -RelativePrefix $subDir `
            -ManifestSet $manifestFiles
    }
}

Write-InstallManifest -TargetDir $ResolvedInstall -ManifestSet $manifestFiles

$installedExe = Join-Path $ResolvedInstall "shear.exe"
$installedUninstall = Join-Path $ResolvedInstall "uninstall-local.ps1"

if (-not $NoStartMenu) {
    $startMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
    $shortcutPath = Join-Path $startMenuDir "$AppName.lnk"
    if ($DryRun) {
        Write-Output "[DryRun] Create Start Menu shortcut '$shortcutPath' -> '$installedExe'"
    } else {
        New-Item -ItemType Directory -Path $startMenuDir -Force | Out-Null
        $wsh = New-Object -ComObject WScript.Shell
        try {
            $lnk = $wsh.CreateShortcut($shortcutPath)
            $lnk.TargetPath = $installedExe
            $lnk.WorkingDirectory = $ResolvedInstall
            $lnk.IconLocation = "$installedExe,0"
            $lnk.Description = "Shear video and audio editor"
            $lnk.Save()
        } finally {
            [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($wsh)
        }
        Write-Output "Created Start Menu shortcut: $shortcutPath"
    }
}

if (-not $NoRegistry) {
    $openCmd = "`"$installedExe`" `"%1`""
    $iconSpec = "`"$installedExe`",0"

    $appKey = "HKCU:\Software\Classes\Applications\shear.exe"
    Set-RegValue -KeyPath $appKey -Name "FriendlyAppName" -Value $AppName
    Set-RegValue -KeyPath "$appKey\shell\open\command" -Name "(Default)" -Value $openCmd

    $supportedTypesKey = "$appKey\SupportedTypes"
    foreach ($ext in $SupportedExtensions) {
        Set-RegValue -KeyPath $supportedTypesKey -Name $ext -Value ""
    }

    foreach ($ext in $SupportedExtensions) {
        $verbKey = "HKCU:\Software\Classes\SystemFileAssociations\$ext\shell\Shear"
        Set-RegValue -KeyPath $verbKey -Name "(Default)" -Value "Open with Shear"
        Set-RegValue -KeyPath $verbKey -Name "Icon" -Value $iconSpec
        Set-RegValue -KeyPath "$verbKey\command" -Name "(Default)" -Value $openCmd
    }

    $uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Shear"
    $uninstallCmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$installedUninstall`" -InstallDir `"$ResolvedInstall`""
    Set-RegValue -KeyPath $uninstallKey -Name "DisplayName" -Value $AppName
    Set-RegValue -KeyPath $uninstallKey -Name "DisplayIcon" -Value $iconSpec
    Set-RegValue -KeyPath $uninstallKey -Name "DisplayVersion" -Value $AppVersion
    Set-RegValue -KeyPath $uninstallKey -Name "Publisher" -Value $AppPublisher
    Set-RegValue -KeyPath $uninstallKey -Name "InstallLocation" -Value $ResolvedInstall
    Set-RegValue -KeyPath $uninstallKey -Name "UninstallString" -Value $uninstallCmd
    Set-RegValue -KeyPath $uninstallKey -Name "NoModify" -Value 1 -Type "DWord"
    Set-RegValue -KeyPath $uninstallKey -Name "NoRepair" -Value 1 -Type "DWord"

    if ($DryRun) {
        Write-Output "[DryRun] Notify Explorer via SHChangeNotify(SHCNE_ASSOCCHANGED)"
    } else {
        Invoke-ShellNotifyAssociationsChanged
        Write-Output "Registered HKCU Open With, Explorer context menu verbs ($($SupportedExtensions.Count) formats), and Apps & Features uninstall entry."
    }
}

if ($DryRun) {
    Write-Output "Dry-run complete. No files, shortcuts, or registry keys were modified."
} else {
    Write-Output "Shear installed to: $ResolvedInstall"
}

$msixPath = Join-Path $ResolvedInstall "sparse-pkg\Shear-Shell.msix"
if (Test-Path -LiteralPath $msixPath) {
    Write-Output "Next step (optional): Register the signed Windows 11 Explorer Sparse Package with:"
    Write-Output ("  Add-AppxPackage -Path `"{0}`" -ExternalLocation `"{1}`"" -f $msixPath, $ResolvedInstall)
} elseif ($NoRegistry) {
    Write-Output "Classic HKCU Explorer context menu registration was skipped (-NoRegistry)."
} else {
    Write-Output "Classic HKCU Explorer context menu verbs are registered for supported media formats."
}
