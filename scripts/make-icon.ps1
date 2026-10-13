# Regenerates assets\liteshell.ico from the bar launcher mark (src/chrome.rs paint_start_mark):
# 36 DIP tile, mark = tile shrunk by 7, radius 6, 2 DIP outside stroke in the theme text colour,
# on the dark panel fill. Sizes 16 / 32 / 48 (32-bit DIB) and 256 (PNG).
#   pwsh -NoProfile -File scripts\make-icon.ps1

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$panel = [System.Drawing.Color]::FromArgb(255, 0x20, 0x21, 0x24)   # chrome::COLOR_PANEL
$text = [System.Drawing.Color]::FromArgb(255, 0xe8, 0xea, 0xed)    # chrome::COLOR_TEXT
$tile = 36.0

function New-RoundRect([single]$x, [single]$y, [single]$w, [single]$h, [single]$r) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = [Math]::Min($r * 2, [Math]::Min($w, $h))
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    $path
}

function New-MarkBitmap([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
    $g.Clear([System.Drawing.Color]::Transparent)
    $k = $size / $tile

    $bg = New-RoundRect 0 0 $size $size (8.0 * $k)
    $fill = New-Object System.Drawing.SolidBrush($panel)
    $g.FillPath($fill, $bg)

    # Outside stroke of the 22 DIP mark = centre line half a stroke further out.
    $stroke = [Math]::Max(2.0 * $k, 1.5)
    $inset = 7.0 * $k - $stroke / 2
    $side = $size - 2 * $inset
    $mark = New-RoundRect $inset $inset $side $side (6.0 * $k + $stroke / 2)
    $pen = New-Object System.Drawing.Pen($text, [single]$stroke)
    $g.DrawPath($pen, $mark)

    $pen.Dispose(); $fill.Dispose(); $mark.Dispose(); $bg.Dispose(); $g.Dispose()
    $bmp
}

# 32-bit BGRA DIB entry: BITMAPINFOHEADER (height doubled), bottom-up rows, empty AND mask.
function Get-DibBytes([System.Drawing.Bitmap]$bmp) {
    $size = $bmp.Width
    $ms = New-Object System.IO.MemoryStream
    $w = New-Object System.IO.BinaryWriter($ms)
    $w.Write([uint32]40); $w.Write([int32]$size); $w.Write([int32]($size * 2))
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]0)
    $w.Write([uint32]0); $w.Write([int32]0); $w.Write([int32]0); $w.Write([uint32]0); $w.Write([uint32]0)
    for ($y = $size - 1; $y -ge 0; $y--) {
        for ($x = 0; $x -lt $size; $x++) {
            $w.Write([int32]$bmp.GetPixel($x, $y).ToArgb())
        }
    }
    $maskRow = [int]([Math]::Ceiling($size / 32.0) * 4)
    $w.Write((New-Object byte[] ($maskRow * $size)))
    $w.Flush()
    , $ms.ToArray()
}

function Get-PngBytes([System.Drawing.Bitmap]$bmp) {
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    , $ms.ToArray()
}

$sizes = 16, 32, 48, 256
$images = foreach ($size in $sizes) {
    $bmp = New-MarkBitmap $size
    $bytes = if ($size -ge 256) { Get-PngBytes $bmp } else { Get-DibBytes $bmp }
    $bmp.Dispose()
    [pscustomobject]@{ Size = $size; Bytes = $bytes }
}

$out = Join-Path (Split-Path $PSScriptRoot -Parent) "assets\liteshell.ico"
New-Item -ItemType Directory -Force (Split-Path $out -Parent) | Out-Null
$fs = [System.IO.File]::Create($out)
$w = New-Object System.IO.BinaryWriter($fs)
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$images.Count)
$offset = 6 + 16 * $images.Count
foreach ($image in $images) {
    $dim = if ($image.Size -ge 256) { 0 } else { $image.Size }
    $w.Write([byte]$dim); $w.Write([byte]$dim); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32)
    $w.Write([uint32]$image.Bytes.Length); $w.Write([uint32]$offset)
    $offset += $image.Bytes.Length
}
foreach ($image in $images) { $w.Write([byte[]]$image.Bytes) }
$w.Dispose(); $fs.Dispose()
Write-Host "wrote $out ($((Get-Item $out).Length) bytes)"
