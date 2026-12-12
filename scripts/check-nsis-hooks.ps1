<#
.SYNOPSIS
    Проверяет хуки установщика (`src-tauri\windows\hooks.nsh`) без сборки бандла.

.ОПИСАНИЕ
    Tauri вставляет макросы в свой `installer.nsi`, поэтому хуки по отдельности
    не компилируются: нужны `SHCTX`, `MAINBINARYNAME` и `UPDATEFILEASSOC`.
    Здесь они определены, а собранный установщик выполняет те же макросы
    установки, что и настоящий, — и записанные значения сверяются.

    Проверяется не только синтаксис: оболочка получает из макросов путь к
    файлу-шаблону, и ошибка экранирования (`\r` вместо `\\`) уехала бы в адрес
    на полпути к «C:\Program Files\...<возврат каретки>esources\blank.pdf».
    Поэтому готовый установщик запускается, а записанные значения сверяются с
    ожидаемыми.

    Побочный эффект: значения, которые пишет установщик, оказываются в
    реестре пользователя (`HKCU\Software\Classes`) — те же самые, что и при
    настоящей установке. Для сборки бандла ничего не меняется.

.ПРИМЕРЫ
    .\scripts\check-nsis-hooks.ps1
#>
$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Hooks = Join-Path $RepoRoot 'src-tauri\windows\hooks.nsh'
$Art = Join-Path $RepoRoot 'src-tauri\windows\art'
$Sidebar = Join-Path $Art 'sidebar.bmp'
$Header = Join-Path $Art 'header.bmp'
$Icon = Join-Path $RepoRoot 'src-tauri\icons\icon.ico'
$LangRu = Join-Path $RepoRoot 'src-tauri\windows\languages\Russian.nsh'
$Plugins = Join-Path $env:LOCALAPPDATA 'tauri\NSIS\Plugins\x86-unicode\additional'
$Work = Join-Path $env:TEMP 'marinpdf-hooks-check'
# Куда ставится программа: тот же каталог, что и у настоящей установки.
$InstallDir = Join-Path $env:LOCALAPPDATA 'marinPDF'

if (-not (Test-Path $Hooks)) { Write-Host "x net fayla hookov: $Hooks" -ForegroundColor Red; exit 2 }

# Оформление тоже встраивается в установщик, поэтому графика нужна и здесь.
if (-not (Test-Path $Sidebar)) {
    & (Join-Path $RepoRoot 'scripts\make-installer-art.ps1') | Out-Null
}

# makensis ставится вместе с Tauri — ищем в его кэше.
$makensis = @(
    (Join-Path $env:LOCALAPPDATA 'tauri\NSIS\makensis.exe'),
    (Join-Path $env:LOCALAPPDATA 'tauri\NSIS\Bin\makensis.exe')
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $makensis) {
    Write-Host 'x ne nayden makensis: postavte Tauri CLI (npm run tauri build)' -ForegroundColor Red
    exit 2
}

if (Test-Path $Work) { Remove-Item $Work -Recurse -Force }
New-Item -ItemType Directory -Path $Work -Force | Out-Null

# Подстановки, которые даёт Tauri.
$script = @"
!define SHCTX "HKCU"
!define MAINBINARYNAME "marinpdf"
!define INSTDIR "$InstallDir"
; Наш файл hooks.nsh содержит не только хуки, но и оформление установщика:
; ему нужны define'ы Tauri (имя, версия, картинки), MUI2 и плагин Tauri.
!define PRODUCTNAME "marinPDF"
!define VERSION "0.1.3"
!define SIDEBARIMAGE "$Sidebar"
!define HEADERIMAGE "$Header"
!define INSTALLERICON "$Icon"
; Ключ реестра установки: его читает экран приветствия, когда проверяет,
; что на машине уже стоит. В настоящей сборке его задаёт Tauri.
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\marinPDF"
; Ключ с путём установки и издатель: их читает страница «уже установлено».
!define MANUKEY "Software\marinpdf"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define MANUFACTURER "marinpdf"
!define ALLOWDOWNGRADES "true"
; Переменные шаблона Tauri's: страница прежней версии их читает.
Var PassiveMode
Var UpdateMode
Var WixMode
!addplugindir "$Plugins"
!include MUI2.nsh
; Поиск прежней установки WiX сравнивает строки без учёта регистра.
!include StrFunc.nsh
`${StrCase}
`${StrLoc}
!insertmacro MUI_LANGUAGE "Russian"
!include "$LangRu"
!macro UPDATEFILEASSOC
!macroend
; Tauri кладёт этот макрос в utils.nsh — в тесте его заменяет заглушка.
!macro SetLnkAppUserModelId path
!macroend
; И этот тоже: закрывать в проверке нечего.
!macro CheckIfAppIsRunning executablePath productName
!macroend

!include "$Hooks"

Name "marinPDF hooks check"
OutFile "hooks-check.exe"
InstallDir "$InstallDir"
; NSIS 3 по умолчанию просит повышения прав, а проверке права не нужны.
RequestExecutionLevel user

Section
  ; Регистрация программы по умолчанию проверяется по-настоящему: именно
  ; её ключи оболочка читает, когда marinPDF выбран программой по умолчанию.
  StrCpy `$MP_DEFAULTPDF 1
  !insertmacro MARINPDF_PRINT_VERBS_INSTALL
  !insertmacro MARINPDF_SHELLNEW_INSTALL
  !insertmacro MARINPDF_DEFAULTPDF_REGISTER
  !insertmacro MARINPDF_PDF_ICON_INSTALL
SectionEnd

; Макрос расширения оболочки проверяем только на сборку: он запускает
; программу, а ставить пакет MSIX в проверке синтаксиса не место. Функция
; никогда не вызывается, но макрос в ней раскрывается — ошибка в тексте
; макроса видна как ошибка сборки.
Function shellext_syntax
  !insertmacro MARINPDF_SHELLEXT_INSTALL
  !insertmacro MARINPDF_SHELLEXT_UNINSTALL
FunctionEnd
"@
$scriptPath = Join-Path $Work 'hooks-check.nsi'
[System.IO.File]::WriteAllText($scriptPath, $script, (New-Object System.Text.UTF8Encoding $false))

Write-Host ''
Write-Host 'Sborka testovogo installer...' -ForegroundColor Cyan
$build = & $makensis /V3 $scriptPath 2>&1
if ($LASTEXITCODE -ne 0) {
    $build | ForEach-Object { Write-Host $_ -ForegroundColor DarkGray }
    Write-Host 'x hooki ne sobirayutsya' -ForegroundColor Red
    exit 1
}

Write-Host 'Zapusk...' -ForegroundColor Cyan
$exe = Join-Path $Work 'hooks-check.exe'
& $exe /S | Out-Null
Start-Sleep -Milliseconds 800

# Ожидаемые значения: те же, что установщик пишет по-настоящему.
$expected = @{
    'HKCU:\Software\Classes\PDF Document\shell\print\command' = '"' + $InstallDir + '\marinpdf.exe" --print "%1"'
    'HKCU:\Software\Classes\.pdf\ShellNew\ItemName'          = 'Документ PDF'
    'HKCU:\Software\Classes\.pdf\ShellNew\FileName'          = $InstallDir + '\resources\blank.pdf'
    'HKCU:\Software\Classes\PDF Document\DefaultIcon'        = '"' + $InstallDir + '\resources\pdf-document.ico",0'
    'HKCU:\Software\Classes\Applications\marinpdf.exe\DefaultIcon' = '"' + $InstallDir + '\resources\pdf-document.ico",0'
    'HKCU:\Software\Classes\Applications\marinpdf.exe\shell\open\command' = '"' + $InstallDir + '\marinpdf.exe" "%1"'
}

$problems = @()
foreach ($path in $expected.Keys) {
    if (-not (Test-Path $path)) {
        $problems += "ne zapisan klyuch $path"
        continue
    }
    $value = (Get-Item $path).GetValue('')
    if ($value -ne $expected[$path]) {
        $problems += "$path = '$value', ozhidalos '$($expected[$path])'"
    }
}

Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue

Write-Host ''
if ($problems.Count -gt 0) {
    foreach ($line in $problems) { Write-Host "x $line" -ForegroundColor Red }
    exit 1
}
Write-Host 'v: hooki sobirayutsya i pishut v reestr to, chto ozhidayetsya' -ForegroundColor Green
exit 0
