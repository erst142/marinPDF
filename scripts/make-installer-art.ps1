<#
.SYNOPSIS
    Собирает графику установщика marinPDF.

.ОПИСАНИЕ
    NSIS умеет встраивать только BMP (PNG через LoadImage не читается),
    поэтому все картинки делаются в BMP. Источник — иконка приложения:
    правка иконки меняет и установщик.

    Две картинки:
      sidebar.bmp — левая панель своих экранов: подложка, логотип, название;
      header.bmp  — шапка страниц MUI2: логотип и название.

    Пути к файлам установщику передаёт сам Tauri (bundle.windows.nsis.
    sidebarImage и headerImage) — он подставляет абсолютные пути, а NSIS
    относительные пути ищет не от каталога скрипта, а от рабочего
    каталога сборки, где лежит служебный installer.nsi. Поэтому файлы
    лежат в src-tauri\windows\art\ и в .gitignore: производные
    бинарники в истории не хранятся.

.ПРИМЕРЫ
    .\scripts\make-installer-art.ps1
#>
param(
    [switch]$Preview
)

$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Source = Join-Path $RepoRoot 'src-tauri\icons\icon.png'
$OutDir = Join-Path $RepoRoot 'src-tauri\windows\art'
$PreviewDir = Join-Path $RepoRoot 'src-tauri\target\installer-art'

if (-not (Test-Path $Source)) { Write-Host "x net ikonki: $Source" -ForegroundColor Red; exit 2 }

New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

Add-Type -AssemblyName System.Drawing

# Цвета берём из палитры приложения (src/index.css): тот же акцент, тот же
# текст, та же подложка. Установщик должен выглядеть частью программы.
$Accent   = [System.Drawing.Color]::FromArgb(255, 59, 130, 246)
$Text     = [System.Drawing.Color]::FromArgb(255, 20, 20, 22)
$Muted    = [System.Drawing.Color]::FromArgb(255, 90, 90, 102)
$Panel    = [System.Drawing.Color]::FromArgb(255, 245, 246, 248)
$White    = [System.Drawing.Color]::FromArgb(255, 255, 255, 255)

# Размеры совпадают с макетом экранов в marinpdf-ui (там же объявлены).
$SidebarW = 150
$SidebarH = 261
$HeaderW  = 57
$HeaderH  = 57

function New-Bitmap([int]$W, [int]$H) {
    $bmp = New-Object System.Drawing.Bitmap $W, $H
    $bmp.SetResolution(96, 96)
    return $bmp
}

function Save-Bmp($Bmp, [string]$Path) {
    $Bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Bmp)
}

$icon = [System.Drawing.Image]::FromFile($Source)

# --- Панель своих экранов: подложка, логотип, название -------------------
$side = New-Bitmap $SidebarW $SidebarH
$g = [System.Drawing.Graphics]::FromImage($side)
$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$g.Clear($Panel)
$g.DrawImage($icon, (New-Object System.Drawing.Rectangle 34, 28, 96, 96))
$font = New-Object System.Drawing.Font('Segoe UI Semibold', 20, [System.Drawing.FontStyle]::Regular, [System.Drawing.GraphicsUnit]::Pixel)
$brush = New-Object System.Drawing.SolidBrush $Text
$fmt = New-Object System.Drawing.StringFormat
$fmt.Alignment = [System.Drawing.StringAlignment]::Center
$g.DrawString('marinPDF', $font, $brush, (New-Object System.Drawing.RectangleF 0, 140, $SidebarW, 30), $fmt)
$g.Dispose()
Save-Bmp $side (Join-Path $OutDir 'sidebar.bmp')
$side.Dispose()

# --- Шапка страниц MUI2: только логотип ----------------------------------
# Название здесь не рисуем: MUI2 вписывает картинку в свою полосу
# (AspectFitHeight), и надпись поверх иконки превращалась в кашу.
# Название живёт на панели своих экранов (sidebar.bmp).
$head = New-Bitmap $HeaderW $HeaderH
$g = [System.Drawing.Graphics]::FromImage($head)
$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
$g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
$g.Clear($White)
$headIcon = $HeaderH - 10
$g.DrawImage($icon, (New-Object System.Drawing.Rectangle 5, 5, $headIcon, $headIcon))
$g.Dispose()
Save-Bmp $head (Join-Path $OutDir 'header.bmp')
$head.Dispose()

$icon.Dispose()

Write-Host "v: grafika sobrana v $OutDir" -ForegroundColor Green
Get-ChildItem $OutDir | ForEach-Object { Write-Host ("   {0} ({1} bayt)" -f $_.Name, $_.Length) }

# --- Превью: BMP установщик не показывает, PNG показывает ----------------
if ($Preview) {
    New-Item -ItemType Directory -Path $PreviewDir -Force | Out-Null
    Get-ChildItem $OutDir -Filter *.bmp | ForEach-Object {
        $img = [System.Drawing.Image]::FromFile($_.FullName)
        $img.Save((Join-Path $PreviewDir ($_.BaseName + '.png')), [System.Drawing.Imaging.ImageFormat]::Png)
        $img.Dispose()
    }
    Write-Host "v: preview v $PreviewDir" -ForegroundColor Green
}
