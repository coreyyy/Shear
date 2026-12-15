param(
    [string]$OutIco = (Join-Path $PSScriptRoot "..\crates\app\assets\shear.ico"),
    [string]$SparseAssetsDir = (Join-Path $PSScriptRoot "..\installer\sparse-pkg\Assets"),
    [string]$Preview256 = "",
    [string]$ContactSheet = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing

function New-RoundedRectPath {
    param(
        [float]$X,
        [float]$Y,
        [float]$Width,
        [float]$Height,
        [float]$Radius
    )
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = [float]($Radius * 2.0)
    $path.AddArc($X, $Y, $d, $d, 180, 90)
    $path.AddArc($X + $Width - $d, $Y, $d, $d, 270, 90)
    $path.AddArc($X + $Width - $d, $Y + $Height - $d, $d, $d, 0, 90)
    $path.AddArc($X, $Y + $Height - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Render-IconBitmap {
    param([int]$Size)

    # Per-size optical tuning so every icon frame (16px taskbar to 256px Explorer) stays razor-sharp.
    switch ($Size) {
        16  { $inset = 0.5;  $radius = 3.5;  $borderW = 1.0;  $glyphRatio = 0.58; $strokeBoost = 1.00 }
        24  { $inset = 1.0;  $radius = 5.0;  $borderW = 1.0;  $glyphRatio = 0.56; $strokeBoost = 0.96 }
        32  { $inset = 1.5;  $radius = 6.5;  $borderW = 1.0;  $glyphRatio = 0.54; $strokeBoost = 0.92 }
        44  { $inset = 2.0;  $radius = 8.5;  $borderW = 1.25; $glyphRatio = 0.52; $strokeBoost = 0.90 }
        48  { $inset = 2.5;  $radius = 9.5;  $borderW = 1.25; $glyphRatio = 0.52; $strokeBoost = 0.90 }
        50  { $inset = 2.5;  $radius = 10.0; $borderW = 1.25; $glyphRatio = 0.52; $strokeBoost = 0.90 }
        64  { $inset = 3.5;  $radius = 13.0; $borderW = 1.5;  $glyphRatio = 0.52; $strokeBoost = 0.88 }
        150 { $inset = 8.0;  $radius = 29.0; $borderW = 2.0;  $glyphRatio = 0.50; $strokeBoost = 0.87 }
        256 { $inset = 14.0; $radius = 50.0; $borderW = 3.0;  $glyphRatio = 0.50; $strokeBoost = 0.86 }
        default {
            $inset = [float]($Size * 0.055)
            $radius = [float]($Size * 0.195)
            $borderW = [float][Math]::Max(1.0, $Size / 85.0)
            $glyphRatio = 0.52
            $strokeBoost = 0.88
        }
    }

    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.Clear([System.Drawing.Color]::Transparent)
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality

        $plateRectX = [float]$inset
        $plateRectY = [float]$inset
        $plateW = [float]($Size - 2.0 * $inset)
        $plateH = [float]($Size - 2.0 * $inset)

        $fillPath = New-RoundedRectPath -X $plateRectX -Y $plateRectY -Width $plateW -Height $plateH -Radius $radius
        $fillBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0x11, 0x11, 0x14))
        try {
            $g.FillPath($fillBrush, $fillPath)
        } finally {
            $fillBrush.Dispose()
            $fillPath.Dispose()
        }

        $halfB = [float]($borderW * 0.5)
        $borderPath = New-RoundedRectPath `
            -X ($plateRectX + $halfB) `
            -Y ($plateRectY + $halfB) `
            -Width ($plateW - $borderW) `
            -Height ($plateH - $borderW) `
            -Radius ([Math]::Max(1.0, $radius - $halfB))
        $borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 0x2C, 0x2C, 0x32), $borderW)
        try {
            $g.DrawPath($borderPen, $borderPath)
        } finally {
            $borderPen.Dispose()
            $borderPath.Dispose()
        }

        # Centered Lucide scissors mark (#EBEBED), viewBox 24x24, optically centered on (11.2, 12.0).
        $scale = [float](($plateW * $glyphRatio) / 18.0)
        $cx = [float]($Size * 0.5)
        $cy = [float]($Size * 0.5)
        $mapX = { param([float]$vx) [float]($cx + ($vx - 11.2) * $scale) }
        $mapY = { param([float]$vy) [float]($cy + ($vy - 12.0) * $scale) }

        $strokeW = [float][Math]::Max(1.10, (2.0 * $scale * $strokeBoost))
        $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 0xEB, 0xEB, 0xED), $strokeW)
        $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        try {
            # Handle rings: <circle cx="6" cy="6" r="3" /> and <circle cx="6" cy="18" r="3" />
            $r = [float](3.0 * $scale)
            $c1x = (& $mapX 6.0) - $r
            $c1y = (& $mapY 6.0) - $r
            $g.DrawEllipse($pen, $c1x, $c1y, [float](2.0 * $r), [float](2.0 * $r))

            $c2x = (& $mapX 6.0) - $r
            $c2y = (& $mapY 18.0) - $r
            $g.DrawEllipse($pen, $c2x, $c2y, [float](2.0 * $r), [float](2.0 * $r))

            # Blades: M8.12 8.12 12 12, M20 4 8.12 15.88, M14.8 14.8 20 20
            $g.DrawLine($pen, (& $mapX 8.12), (& $mapY 8.12), (& $mapX 12.0), (& $mapY 12.0))
            $g.DrawLine($pen, (& $mapX 20.0), (& $mapY 4.0), (& $mapX 8.12), (& $mapY 15.88))
            $g.DrawLine($pen, (& $mapX 14.8), (& $mapY 14.8), (& $mapX 20.0), (& $mapY 20.0))
        } finally {
            $pen.Dispose()
        }
    } finally {
        $g.Dispose()
    }

    return $bmp
}

function Convert-BitmapToPngBytes {
    param([System.Drawing.Bitmap]$Bitmap)
    $ms = New-Object System.IO.MemoryStream
    try {
        $Bitmap.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        return ,$ms.ToArray()
    } finally {
        $ms.Dispose()
    }
}

$sizes = @(16, 24, 32, 48, 64, 256)
$frames = @()
$bitmaps = @{}

try {
    foreach ($s in $sizes) {
        $bmp = Render-IconBitmap -Size $s
        $bitmaps[$s] = $bmp
        $png = Convert-BitmapToPngBytes -Bitmap $bmp
        $frames += [PSCustomObject]@{
            Size = $s
            Png  = $png
        }
    }

    $icoDir = Split-Path -Parent $OutIco
    if ($icoDir -and -not (Test-Path -LiteralPath $icoDir)) {
        New-Item -ItemType Directory -Path $icoDir -Force | Out-Null
    }

    $fs = [System.IO.File]::Open($OutIco, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write)
    $bw = New-Object System.IO.BinaryWriter($fs)
    try {
        # ICONDIR header (6 bytes)
        $bw.Write([UInt16]0)             # idReserved
        $bw.Write([UInt16]1)             # idType = 1 (ICON)
        $bw.Write([UInt16]$frames.Count) # idCount

        # ICONDIRENTRY table (16 bytes per frame)
        $offset = [UInt32](6 + 16 * $frames.Count)
        foreach ($f in $frames) {
            $dimByte = if ($f.Size -ge 256) { [byte]0 } else { [byte]$f.Size }
            $bw.Write($dimByte)                   # bWidth
            $bw.Write($dimByte)                   # bHeight
            $bw.Write([byte]0)                    # bColorCount
            $bw.Write([byte]0)                    # bReserved
            $bw.Write([UInt16]1)                  # wPlanes
            $bw.Write([UInt16]32)                 # wBitCount
            $bw.Write([UInt32]$f.Png.Length)      # dwBytesInRes
            $bw.Write([UInt32]$offset)            # dwImageOffset
            $offset += [UInt32]$f.Png.Length
        }

        # Embedded PNG payloads
        foreach ($f in $frames) {
            [byte[]]$bytes = $f.Png
            $bw.Write($bytes, 0, $bytes.Length)
        }
        $bw.Flush()
    } finally {
        $bw.Dispose()
        $fs.Dispose()
    }

    $icoInfo = Get-Item -LiteralPath $OutIco
    if ($icoInfo.Length -ne $offset) {
        throw "ICO size mismatch: expected $offset bytes, wrote $($icoInfo.Length) bytes"
    }

    if ($Preview256) {
        $pDir = Split-Path -Parent $Preview256
        if ($pDir -and -not (Test-Path -LiteralPath $pDir)) {
            New-Item -ItemType Directory -Path $pDir -Force | Out-Null
        }
        $bitmaps[256].Save($Preview256, [System.Drawing.Imaging.ImageFormat]::Png)
    }

    if ($ContactSheet) {
        $cDir = Split-Path -Parent $ContactSheet
        if ($cDir -and -not (Test-Path -LiteralPath $cDir)) {
            New-Item -ItemType Directory -Path $cDir -Force | Out-Null
        }
        $sheet = New-Object System.Drawing.Bitmap(560, 320, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $sg = [System.Drawing.Graphics]::FromImage($sheet)
        try {
            $sg.Clear([System.Drawing.Color]::FromArgb(255, 0x22, 0x22, 0x26))
            $sg.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
            $sg.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
            $sg.DrawImage($bitmaps[256], 20, 32, 256, 256)
            $sg.DrawImage($bitmaps[64], 300, 32, 64, 64)
            $sg.DrawImage($bitmaps[48], 380, 48, 48, 48)
            $sg.DrawImage($bitmaps[32], 444, 64, 32, 32)
            $sg.DrawImage($bitmaps[24], 492, 72, 24, 24)
            $sg.DrawImage($bitmaps[16], 530, 80, 16, 16)
            # 2x zoomed inspection row for small sizes (16, 24, 32, 48) on light & dark strips
            $lightBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 0xE8, 0xE8, 0xEC))
            $sg.FillRectangle($lightBrush, 296, 132, 248, 156)
            $lightBrush.Dispose()
            $sg.DrawImage($bitmaps[64], 304, 144, 64, 64)
            $sg.DrawImage($bitmaps[48], 380, 160, 48, 48)
            $sg.DrawImage($bitmaps[32], 440, 176, 32, 32)
            $sg.DrawImage($bitmaps[24], 484, 184, 24, 24)
            $sg.DrawImage($bitmaps[16], 518, 192, 16, 16)
            $sg.DrawImage($bitmaps[16], 304, 230, 48, 48)
            $sg.DrawImage($bitmaps[24], 368, 230, 48, 48)
            $sg.DrawImage($bitmaps[32], 432, 230, 48, 48)
            $sheet.Save($ContactSheet, [System.Drawing.Imaging.ImageFormat]::Png)
        } finally {
            $sg.Dispose()
            $sheet.Dispose()
        }
    }

    Write-Output "Generated $($icoInfo.FullName) ($($icoInfo.Length) bytes) with $($frames.Count) PNG frames:"
    foreach ($f in $frames) {
        Write-Output ("  {0,3}x{0,-3} -> {1} bytes" -f $f.Size, $f.Png.Length)
    }

    if ($SparseAssetsDir) {
        if (-not (Test-Path -LiteralPath $SparseAssetsDir)) {
            New-Item -ItemType Directory -Path $SparseAssetsDir -Force | Out-Null
        }
        $sparseSpecs = @(
            @{ Size = 150; File = "Square150x150Logo.png" },
            @{ Size = 50;  File = "StoreLogo.png" },
            @{ Size = 44;  File = "Square44x44Logo.png" }
        )
        foreach ($spec in $sparseSpecs) {
            $sz = [int]$spec.Size
            $outPath = Join-Path $SparseAssetsDir $spec.File
            $logoBmp = Render-IconBitmap -Size $sz
            try {
                if ($logoBmp.Width -ne $sz -or $logoBmp.Height -ne $sz) {
                    throw "Logo size mismatch for $($spec.File): expected ${sz}x${sz}, got $($logoBmp.Width)x$($logoBmp.Height)"
                }
                $logoBmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
            } finally {
                $logoBmp.Dispose()
            }
            $logoInfo = Get-Item -LiteralPath $outPath
            Write-Output ("Generated {0} ({1}x{1} RGBA PNG, {2} bytes)" -f $logoInfo.FullName, $sz, $logoInfo.Length)
        }
    }
} finally {
    foreach ($bmp in $bitmaps.Values) {
        $bmp.Dispose()
    }
}
