# Загружает библиотеку PDFium в src-tauri/resources.
#
# PDFium — движок отрисовки PDF из Chrome (лицензия BSD-3). Приложение
# подключает его динамически: растеризация страниц, извлечение текста с
# координатами и разбор форм держатся на нём.
#
# Версия здесь закреплена не случайно. Крейт pdfium-render объявляет набор
# функций для конкретной сборки движка; библиотека другой версии может
# разойтись с этим набором и обрушить приложение при первом же вызове.
# Меняя PdfiumBuild, сверяйтесь с фичей pdfium_* в Cargo.toml крейта.

$ErrorActionPreference = "Stop"

$PdfiumBuild = "8125"   # соответствует фиче pdfium_latest в pdfium-render 0.9.6
$Root = Split-Path -Parent $PSScriptRoot
$Resources = Join-Path $Root "src-tauri\resources"
$Target = Join-Path $Resources "pdfium.dll"

if (Test-Path $Target) {
    $version = Join-Path $Resources "pdfium-VERSION.txt"
    if (Test-Path $version) {
        $installed = (Get-Content $version | Select-String "BUILD=(\d+)").Matches.Groups[1].Value
        if ($installed -eq $PdfiumBuild) {
            # Лицензии сторонних библиотек PDFium лежат рядом с dll. Если их
            # нет (старый checkout), обновляемся: без них поставка не
            # удовлетворяет условиям этих библиотек.
            if (Test-Path (Join-Path $Resources "licenses\pdfium")) {
                Write-Host "PDFium $PdfiumBuild уже установлен." -ForegroundColor Green
                exit 0
            }
            Write-Host "PDFium $PdfiumBuild на месте, но лицензии сторонних библиотек нет — обновляем." -ForegroundColor Yellow
        }
        Write-Host "Установлена сборка $installed, нужна $PdfiumBuild — обновляем." -ForegroundColor Yellow
    }
}

# Разрядность библиотеки обязана совпадать с разрядностью приложения.
$arch = if ([Environment]::Is64BitOperatingSystem) { "x64" } else { "x86" }
$url = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F$PdfiumBuild/pdfium-win-$arch.tgz"

Write-Host "Загружаем PDFium $PdfiumBuild ($arch)…" -ForegroundColor Cyan

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("pdfium-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $temp -Force | Out-Null
$archive = Join-Path $temp "pdfium.tgz"

try {
    Invoke-WebRequest -Uri $url -OutFile $archive -UseBasicParsing
    # tar входит в состав Windows 10 версии 1803 и новее.
    tar -xzf $archive -C $temp
    if ($LASTEXITCODE -ne 0) { throw "Не удалось распаковать архив" }

    New-Item -ItemType Directory -Path $Resources -Force | Out-Null
    Copy-Item (Join-Path $temp "bin\pdfium.dll") $Target -Force
    Copy-Item (Join-Path $temp "VERSION") (Join-Path $Resources "pdfium-VERSION.txt") -Force
    Copy-Item (Join-Path $temp "LICENSE") (Join-Path $Resources "pdfium-LICENSE.txt") -Force

    # Лицензии библиотек, из которых собран PDFium (abseil, ICU, harfbuzz,
    # freetype и прочие). Их условия требуют воспроизводить при
    # распространении pdfium.dll, поэтому они едут вместе с ней.
    $thirdParty = Join-Path $Resources "licenses\pdfium"
    New-Item -ItemType Directory -Path $thirdParty -Force | Out-Null
    Copy-Item (Join-Path $temp "licenses\*") $thirdParty -Force

    $size = [math]::Round((Get-Item $Target).Length / 1MB, 1)
    Write-Host "Готово: pdfium.dll ($size МБ) в src-tauri\resources" -ForegroundColor Green
}
finally {
    Remove-Item $temp -Recurse -Force -ErrorAction SilentlyContinue
}
