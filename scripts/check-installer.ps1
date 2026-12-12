<#
.SYNOPSIS
    Собирает макет установщика marinPDF и снимает с его экранов.

.ОПИСАНИЕ
    Настоящий установщик собирается минут двадцать: сначала Rust, потом
    NSIS. Макет собирается за секунды — тем же makensis, с теми же
    страницами, шрифтами и графикой, но без файлов приложения.

    Макет повторяет и пути, и подключения настоящей сборки: его собственный
    скрипт лежит в другом каталоге, а наш файл подключается по абсолютному
    пути — ровно так, как это делает Tauri. Поэтому макет ловит и ошибки
    путей: если код начнут искать относительно каталога скрипта, макет
    упадёт, а настоящая сборка — тем более.

    Скриншоты снимаются в src-tauri\target\installer-check\.

.ПРИМЕРЫ
    .\scripts\check-installer.ps1
    .\scripts\check-installer.ps1 -NoRun
#>
param(
    [switch]$NoRun,
    [ValidateSet('Russian', 'English')]
    [string]$Language = 'Russian'
)

$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Work = Join-Path $RepoRoot 'src-tauri\target\installer-check'
$NsisRoot = Join-Path $env:LOCALAPPDATA 'tauri\NSIS'
$Makensis = Join-Path $NsisRoot 'makensis.exe'
$Art = Join-Path $RepoRoot 'src-tauri\windows\art'
$Hooks = Join-Path $RepoRoot 'src-tauri\windows\hooks.nsh'
$Languages = Join-Path $RepoRoot 'src-tauri\windows\languages'

if (-not (Test-Path $Makensis)) {
    Write-Host 'x net makensis: postavte Tauri CLI (npm run tauri build)' -ForegroundColor Red
    exit 2
}

# Графика — производная от иконки, собираем её, если её нет.
if (-not (Test-Path (Join-Path $Art 'sidebar.bmp'))) {
    Write-Host 'Sobiraem grafiku...' -ForegroundColor Cyan
    & (Join-Path $RepoRoot 'scripts\make-installer-art.ps1') | Out-Null
}

New-Item -ItemType Directory -Path $Work -Force | Out-Null

# --- Текст макета ----------------------------------------------------------
# Тот же набор страниц, что в нашем шаблоне installer.nsi, и тот же способ
# подключения файлов: по абсолютному пути, как их подставляет Tauri.
$mock = @'
Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2

!define MANUFACTURER "marinpdf"
!define PRODUCTNAME "marinPDF"
!define VERSION "0.1.3"
!define MAINBINARYNAME "marinpdf"
!define SIDEBARIMAGE "{{SIDEBAR}}"
!define HEADERIMAGE "{{HEADER}}"
!define INSTALLERICON "{{ICON}}"
!define INSTALLMODE "currentUser"

; Ключ реестра установки у макета свой: на машине может стоять настоящая
; версия, и первый экран макета показал бы «Обновление 0.1.2 → 0.1.3».
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\marinPDF-mock"

; Ключ с путём установки — тоже свой: настоящий marinPDF на машине стоит,
; и его запись макет трогать не должен.
!define MANUKEY "Software\marinpdfMock"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"

!define ALLOWDOWNGRADES "true"

; Шапка страниц MUI2 — как в настоящем шаблоне: картинка и режим вписывания.
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "{{HEADER}}"
!define /redef MUI_HEADERIMAGE_BITMAP_STRETCH "AspectFitHeight"
!define /redef MUI_HEADERIMAGE_BITMAP_RTL_STRETCH "AspectFitHeight"

; Где MUI2 ищет выбранный язык — как в настоящем шаблоне Tauri.
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "Software\marinpdf\marinPDF"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"
!define MUI_LANGDLL_WINDOWTITLE "marinPDF — Installer Language"
!define MUI_LANGDLL_INFO "Please select a language. / Выберите язык установки."

Var PassiveMode
Var UpdateMode
Var NoShortcutMode
Var WixMode
Var OldMainBinaryName

; Плагин Tauri нужен до первого вызова — как и в настоящем шаблоне.
!addplugindir "{{PLUGINS}}"

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include StrFunc.nsh
!include WordFunc.nsh
${StrCase}
${StrLoc}

; Tauri кладёт этот макрос в utils.nsh — в макете его заменяет заглушка.
!macro SetLnkAppUserModelId path
!macroend

; Закрывать в макете нечего: программы у него нет.
!macro CheckIfAppIsRunning executablePath productName
!macroend

; Наш файл — по абсолютному пути, как это делает Tauri.
!include "{{HOOKS}}"

InstallColors "0 0 0" "255 255 255"

Name "${PRODUCTNAME}"
OutFile "marinpdf-mock.exe"
InstallDir "$LOCALAPPDATA\marinPDF-mock"
RequestExecutionLevel user

; --- Страницы: те же, что в шаблоне ---
; Страницы выбора папки нет: папку выбирают на первом экране.
!insertmacro MARINPDF_WELCOME_PAGE
; Страницы прежней версии и её снятия — те же, что в настоящем шаблоне.
!insertmacro MARINPDF_REINSTALL_PAGE
!insertmacro MARINPDF_REMOVE_PAGE
; Тот же колбэк, что в настоящем шаблоне: строка этапа и шапка.
!define MUI_PAGE_CUSTOMFUNCTION_SHOW MarinPdfInstallShow
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MARINPDF_FINISH_PAGE

; Экран удаления — свой, рисуется в hooks.nsh. В макете он нужен, чтобы
; увидеть деинсталлятор без настоящей установки.
!insertmacro MARINPDF_UNINSTALL_PAGE
!insertmacro MUI_UNPAGE_INSTFILES

; --- Языки: после страниц, как в настоящем шаблоне Tauri ---
; MUI2 оборачивает строки страниц в !ifdef MUI_*PAGE: если язык подключить
; раньше страниц, заголовки и подзаголовки останутся пустыми.
!insertmacro MUI_LANGUAGE "{{LANG1}}"
!insertmacro MUI_LANGUAGE "{{LANG2}}"
!include "{{LANG_RU}}"
!include "{{LANG_EN}}"

; Место под язык подписывается при сборке — как в настоящем шаблоне.
!insertmacro MUI_RESERVEFILE_LANGDLL

; Выбор языка — как в настоящем шаблоне: диалог показывается, только если
; в реестре ещё нет выбора. Внутри функции, иначе makensis ругается.
Function .onInit
  !insertmacro MUI_LANGDLL_DISPLAY
FunctionEnd

; Язык деинсталлятора — как в настоящем шаблоне: он смотрит в реестр,
; где установщик запомнил выбор. Без этого деинсталлятор остаётся на языке
; сборки, и на другой машине говорит не на том языке, что выбрал человек.
Function un.onInit
  !insertmacro MUI_UNGETLANGUAGE

  ${GetOptions} $CMDLINE "/P" $PassiveMode
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
FunctionEnd

Function un.SkipIfPassive
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
FunctionEnd

Section Install
  ; Снятие прежней версии — первый этап, как в настоящем установщике.
  ${If} $MP_REMOVE_OLD = 1
    !insertmacro MARINPDF_STAGE "$(mpStageRemoveOld)"
    Call MarinPdfRemoveOld
  ${EndIf}

  ; Заглушка вместо файлов приложения.
  SetOutPath "$INSTDIR"
  ; Те же вызовы этапов, что в настоящем установщике: макет должен
  ; показывать страницу установки такой же, какой будет у бандла.
  !insertmacro MARINPDF_STAGE "$(mpStageUnpack)"
  ; Пауза: настоящая установка идёт секунды, и страницу установки надо
  ; видеть — без неё снимок ловит переход на следующий экран.
  Sleep 3000
  File /oname=marinpdf-mock.txt "{{README}}"
  ; Файл с именем программы: на нём проверяется, что прежняя версия
  ; действительно снята — снятие ищет его и ругается, если он остался.
  File /oname=marinpdf.exe "{{README}}"
  !insertmacro MARINPDF_STAGE "$(mpStageDone)"
  ; Деинсталлятор нужен макету: его экран удаления мы проверяем.
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Записи о прежней установке: по ним второй запуск макета увидит, что
  ; marinPDF уже стоит, и покажет свои страницы.
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "0.1.2"
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
SectionEnd

Section Uninstall
  ; Макет удаляет только свои файлы — настоящую установку не трогаем.
  Delete "$INSTDIR\marinpdf-mock.txt"
  Delete "$INSTDIR\marinpdf.exe"
  RMDir "$INSTDIR"
  DeleteRegKey SHCTX "${UNINSTKEY}"
  DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
  ${If} $DeleteAppDataCheckboxState = 1
    RMDir /r "$APPDATA\marinPDF-mock"
  ${EndIf}

  ; Метка: деинсталлятор отработал. Её смотрит проверка второго запуска —
  ; по ней видно, что прежняя версия была снята по-настоящему.
  FileOpen $0 "$TEMP\marinpdf-mock-uninstalled.txt" "w"
  FileWrite $0 "removed"
  FileClose $0
SectionEnd
'@

$mock = $mock.Replace('{{SIDEBAR}}', (Join-Path $Art 'sidebar.bmp'))
$mock = $mock.Replace('{{HEADER}}', (Join-Path $Art 'header.bmp'))
$mock = $mock.Replace('{{ICON}}', (Join-Path $RepoRoot 'src-tauri\icons\icon.ico'))
# Tauri переписывает языковые файлы в служебный каталог и добавляет BOM —
# без него NSIS читает кириллицу в ANSI. Макет делает так же.
$LangDir = Join-Path $Work 'lang'
New-Item -ItemType Directory -Path $LangDir -Force | Out-Null
foreach ($lang in @('Russian', 'English')) {
    $src = Join-Path $Languages ($lang + '.nsh')
    $dst = Join-Path $LangDir ($lang + '.nsh')
    $text = [System.IO.File]::ReadAllText($src, [System.Text.Encoding]::UTF8)
    [System.IO.File]::WriteAllText($dst, $text, (New-Object System.Text.UTF8Encoding $true))
}
$mock = $mock.Replace('{{LANG_RU}}', (Join-Path $LangDir 'Russian.nsh'))
$mock = $mock.Replace('{{LANG_EN}}', (Join-Path $LangDir 'English.nsh'))
$mock = $mock.Replace('{{HOOKS}}', $Hooks)
# Язык по умолчанию — первый в списке MUI2: так установщик и выбирает.
if ($Language -eq 'Russian') {
    $mock = $mock.Replace('{{LANG1}}', 'Russian').Replace('{{LANG2}}', 'English')
} else {
    $mock = $mock.Replace('{{LANG1}}', 'English').Replace('{{LANG2}}', 'Russian')
}
$mock = $mock.Replace('{{PLUGINS}}', (Join-Path $NsisRoot 'Plugins\x86-unicode\additional'))
$mock = $mock.Replace('{{README}}', (Join-Path $RepoRoot 'README.md'))

$scriptPath = Join-Path $Work 'mock.nsi'
[System.IO.File]::WriteAllText($scriptPath, $mock, (New-Object System.Text.UTF8Encoding $true))

Write-Host ''
Write-Host 'Soborka maketa installer...' -ForegroundColor Cyan
$build = & $Makensis -INPUTCHARSET UTF8 -OUTPUTCHARSET UTF8 /V3 $scriptPath 2>&1
if ($LASTEXITCODE -ne 0) {
    $build | ForEach-Object { Write-Host $_ -ForegroundColor DarkGray }
    Write-Host 'x maketa ne sobirayetsya' -ForegroundColor Red
    exit 1
}
$build | Where-Object { $_ -match 'warning|error' } | ForEach-Object { Write-Host $_ -ForegroundColor DarkYellow }

$exe = Join-Path $Work 'marinpdf-mock.exe'
if (-not (Test-Path $exe)) { Write-Host 'x net exe maketa' -ForegroundColor Red; exit 1 }
Write-Host ('v: maketa sobran ({0} bayt)' -f (Get-Item $exe).Length) -ForegroundColor Green

if ($NoRun) { exit 0 }

# --- Запуск и снимки экрана ----------------------------------------------
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

# Снимок берётся с экрана, поэтому окно макета должно быть на переднем плане:
# иначе в кадр попадает то, что лежит под ним (обычно редактор).
if (-not ('MarinPdf.Win' -as [type])) {
    Add-Type @'
using System;
using System.Text;
using System.Runtime.InteropServices;
namespace MarinPdf {
  public static class Win {
    public delegate bool EnumProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder s, int max);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hWnd, StringBuilder s, int max);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool RedrawWindow(IntPtr hWnd, IntPtr rect, IntPtr rgn, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  }
}
'@
}

function Get-AppWindow([int]$ProcId) {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $cond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $ProcId)
    $wins = $root.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)
    foreach ($w in $wins) {
        if ($w.Current.ControlType -eq [System.Windows.Automation.ControlType]::Window) { return $w }
    }
    return $null
}

# Все окна системы: деинсталлятор NSIS запускает себя из временной папки,
# и его окно принадлежит другому процессу — по номеру запущенного процесса
# его не найти.
function Get-TopWindows {
    $list = New-Object System.Collections.ArrayList
    $cb = [MarinPdf.Win+EnumProc]{
        param($h, $l)
        $sb = New-Object System.Text.StringBuilder 512
        [void][MarinPdf.Win]::GetWindowTextW($h, $sb, 512)
        $cn = New-Object System.Text.StringBuilder 256
        [void][MarinPdf.Win]::GetClassNameW($h, $cn, 256)
        $wpid = 0
        [void][MarinPdf.Win]::GetWindowThreadProcessId($h, [ref]$wpid)
        [void]$list.Add([pscustomobject]@{
            Handle = $h; Title = $sb.ToString(); Class = $cn.ToString()
            ProcessId = $wpid; Visible = [MarinPdf.Win]::IsWindowVisible($h)
        })
        return $true
    }
    [void][MarinPdf.Win]::EnumWindows($cb, [IntPtr]::Zero)
    return $list
}

function Focus-Window($Window, [int]$ProcId) {
    $h = [IntPtr]$Window.Current.NativeWindowHandle
    if ($h -ne [IntPtr]::Zero) {
        [void][MarinPdf.Win]::ShowWindow($h, 5)
        [void][MarinPdf.Win]::BringWindowToTop($h)
        [void][MarinPdf.Win]::SetForegroundWindow($h)
    }
    try {
        Add-Type -AssemblyName Microsoft.VisualBasic -ErrorAction SilentlyContinue
        [Microsoft.VisualBasic.Interaction]::AppActivate($ProcId) | Out-Null
    } catch { }
}

function Invoke-Button($Window, [string[]]$Names) {
    $cond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::Button)
    $buttons = $Window.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond)
    foreach ($name in $Names) {
        foreach ($b in $buttons) {
            if ($b.Current.Name -eq $name -and $b.Current.IsEnabled) {
                $pattern = $b.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
                $pattern.Invoke()
                return $true
            }
        }
    }
    return $false
}

# Снимок окна, а не экрана: PrintWindow рисует само окно, даже если оно
# перекрыто. Снимок экрана из фоновой сессии попадает в чужое приложение.
function Save-Window([string]$Path, $Window) {
    $h = [IntPtr]$Window.Current.NativeWindowHandle
    $rect = New-Object MarinPdf.Win+RECT
    [void][MarinPdf.Win]::GetWindowRect($h, [ref]$rect)
    $w = $rect.Right - $rect.Left
    $ht = $rect.Bottom - $rect.Top
    if ($w -le 0 -or $ht -le 0) { return 0 }
    $bmp = New-Object System.Drawing.Bitmap $w, $ht
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    [void][MarinPdf.Win]::PrintWindow($h, $hdc, 2)
    $g.ReleaseHdc($hdc)
    $g.Dispose()
    $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    # Средняя яркость кадра: у окна, которое ещё не нарисовано, она
    # близка к нулю. По ней видно, что снимок не удался.
    $sum = 0.0
    $count = 0
    for ($y = 0; $y -lt $ht; $y += 8) {
        for ($x = 0; $x -lt $w; $x += 8) {
            $c = $bmp.GetPixel($x, $y)
            $sum += (0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B)
            $count++
        }
    }
    $bmp.Dispose()
    if ($count -eq 0) { return 0 }
    return [int]($sum / $count)
}

# Снимок с проверкой: окно во время установки иногда остаётся
# непрорисованным, и PrintWindow даёт чёрный прямоугольник. Тогда ждём
# и снимаем снова.
function Save-WindowLive([string]$Path, $Window) {
    for ($i = 0; $i -lt 6; $i++) {
        $h = [IntPtr]$Window.Current.NativeWindowHandle
        Redraw-Hwnd $h
        $bright = Save-Window $Path $Window
        if ($bright -gt 12) { return $true }
        Start-Sleep -Milliseconds 400
    }
    return $false
}

# То же, но по ручке окна: так снимаем окно чужого процесса.
function Save-Hwnd([string]$Path, [IntPtr]$Handle) {
    $rect = New-Object MarinPdf.Win+RECT
    [void][MarinPdf.Win]::GetWindowRect($Handle, [ref]$rect)
    $w = $rect.Right - $rect.Left
    $ht = $rect.Bottom - $rect.Top
    if ($w -le 0 -or $ht -le 0) { return $false }
    $bmp = New-Object System.Drawing.Bitmap $w, $ht
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    [void][MarinPdf.Win]::PrintWindow($Handle, $hdc, 2)
    $g.ReleaseHdc($hdc)
    $g.Dispose()
    $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    return $true
}

function Focus-Hwnd([IntPtr]$Handle) {
    [void][MarinPdf.Win]::ShowWindow($Handle, 5)
    [void][MarinPdf.Win]::BringWindowToTop($Handle)
    [void][MarinPdf.Win]::SetForegroundWindow($Handle)
}

# Окно перерисовываем целиком, со всеми дочерними окнами, и ждём отрисовки.
#
# Без этого снимок получается пустым: окно успевает показаться, но текст в
# нём ещё не нарисован. PrintWindow рисует окно само, и если в этот момент
# идёт перерисовка, в кадр попадают одни полосы.
function Redraw-Hwnd([IntPtr]$Handle) {
    [void][MarinPdf.Win]::RedrawWindow($Handle, [IntPtr]::Zero, [IntPtr]::Zero, 0x0185)
    Start-Sleep -Milliseconds 700
}

# Русский язык макета: MUI2 читает выбор из реестра, как это делает Tauri.
New-Item -Path 'HKCU:\Software\marinpdf\marinPDF' -Force | Out-Null
Set-ItemProperty -Path 'HKCU:\Software\marinpdf\marinPDF' -Name 'Installer Language' -Value $Language

# Имя снимка: для русского — как раньше, для другого языка — с пометкой.
$Suffix = ''
if ($Language -ne 'Russian') { $Suffix = '-' + $Language.ToLower() }

$proc = Start-Process -FilePath $exe -PassThru
$win = $null
$deadline = (Get-Date).AddSeconds(25)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 400
    $win = Get-AppWindow $proc.Id
    if ($win) { break }
}
if (-not $win) { Write-Host 'x okno maketa ne pokazalos' -ForegroundColor Red; Stop-Process -Id $proc.Id -Force; exit 1 }

Start-Sleep -Milliseconds 700
Redraw-Hwnd ([IntPtr]$win.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "01-welcome$Suffix.png") $win | Out-Null
Write-Host 'v: snimok 01-welcome.png' -ForegroundColor Green

Invoke-Button $win @('Установить', 'Install', 'Обновить', 'Update', 'Переустановить', 'Reinstall') | Out-Null
# Снимок берём, пока идёт установка: в конце секции NSIS пересоздаёт
# внутренний диалог MUI2, и строка этапа на нём исчезает.
Start-Sleep -Milliseconds 700
Redraw-Hwnd ([IntPtr]$win.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "02-installing$Suffix.png") $win | Out-Null
Write-Host 'v: snimok 02-installing.png' -ForegroundColor Green

# Кнопка «Готово» появляется на следующем экране — ждём конца установки.
Start-Sleep -Milliseconds 3500
Focus-Window $win $proc.Id
Start-Sleep -Milliseconds 200

# Галочка «Запустить marinPDF» на последнем экране: у макета нет программы,
# запускать нечего — снимаем её, иначе установщик попытается запустить
# несуществующий файл и останется с ошибкой.
$cbCond = New-Object System.Windows.Automation.PropertyCondition(
    [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
    [System.Windows.Automation.ControlType]::CheckBox)
foreach ($c in $win.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cbCond)) {
    if ($c.Current.Name -like '*marinPDF*' -and $c.Current.IsEnabled) {
        $tp = $c.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        if ($tp.Current.ToggleState -ne [System.Windows.Automation.ToggleState]::Off) { $tp.Toggle() }
    }
}

Invoke-Button $win @('Готово', 'Finish', 'Далее >', 'Next >') | Out-Null
Start-Sleep -Milliseconds 900
Focus-Window $win $proc.Id
Start-Sleep -Milliseconds 500
Redraw-Hwnd ([IntPtr]$win.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "03-finish$Suffix.png") $win | Out-Null
Write-Host 'v: snimok 03-finish.png' -ForegroundColor Green

# Установщик должен дописать деинсталлятор и закрыться.
$proc.WaitForExit(20000) | Out-Null

# --- Вторая запуск: прежняя версия и её снятие -------------------------
#
# Макет запускают ещё раз: на машине уже стоит marinPDF, и установщик
# показывает свои страницы — «уже установлено» и «удаление старой версии».
# Снятие прежней версии должно пройти: метка в $TEMP означает, что
# деинсталлятор отработал, а страница установки дошла до конца.
$mockDir = Join-Path $env:LOCALAPPDATA 'marinPDF-mock'
$marker = Join-Path $env:TEMP 'marinpdf-mock-uninstalled.txt'
Remove-Item $marker -ErrorAction SilentlyContinue

$proc2 = Start-Process -FilePath $exe -PassThru
$win2 = $null
$deadline = (Get-Date).AddSeconds(25)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 400
    $win2 = Get-AppWindow $proc2.Id
    if ($win2) { break }
}
if (-not $win2) { Write-Host 'x okno vtorogo zapuska ne pokazalos' -ForegroundColor Red; Stop-Process -Id $proc2.Id -Force; exit 1 }

Start-Sleep -Milliseconds 700
Focus-Window $win2 $proc2.Id
Start-Sleep -Milliseconds 200
Redraw-Hwnd ([IntPtr]$win2.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "05-update-welcome$Suffix.png") $win2 | Out-Null
Write-Host 'v: snimok 05-update-welcome.png' -ForegroundColor Green

# «Обновить» — дальше страница «уже установлено».
Invoke-Button $win2 @('Обновить', 'Update') | Out-Null
Start-Sleep -Milliseconds 900
Focus-Window $win2 $proc2.Id
Start-Sleep -Milliseconds 200
Redraw-Hwnd ([IntPtr]$win2.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "06-already-installed$Suffix.png") $win2 | Out-Null
Write-Host 'v: snimok 06-already-installed.png' -ForegroundColor Green

# «Далее» — экран снятия прежней версии. Своя кнопка называется «Next»,
# штатная MUI2 — «Next >»: ищем обе.
Invoke-Button $win2 @('Далее', 'Next', 'Next >') | Out-Null
Start-Sleep -Milliseconds 900
Focus-Window $win2 $proc2.Id
Start-Sleep -Milliseconds 200
Redraw-Hwnd ([IntPtr]$win2.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "07-remove-old$Suffix.png") $win2 | Out-Null
Write-Host 'v: snimok 07-remove-old.png' -ForegroundColor Green

# «Удалить» — снятие прежней версии и установка.
Invoke-Button $win2 @('Удалить', 'Uninstall') | Out-Null
Start-Sleep -Milliseconds 4000
Focus-Window $win2 $proc2.Id
Start-Sleep -Milliseconds 200
Redraw-Hwnd ([IntPtr]$win2.Current.NativeWindowHandle)
Save-WindowLive (Join-Path $Work "08-removing$Suffix.png") $win2 | Out-Null
Write-Host 'v: snimok 08-removing.png' -ForegroundColor Green

Stop-Process -Id $proc2.Id -Force -ErrorAction SilentlyContinue

if (-not (Test-Path $marker)) {
    Write-Host 'x prezhnyaya versiya ne snyata: dezinstallyator ne ot Rabotal' -ForegroundColor Red
    exit 1
}
Write-Host 'v: prezhnyaya versiya snyata' -ForegroundColor Green
if (Test-Path (Join-Path $mockDir 'marinpdf.exe')) {
    Write-Host 'v: novaya versiya ustanovlena posle snyatiya' -ForegroundColor Green
} else {
    Write-Host 'x posle snyatiya novaya versiya ne ustanovlena' -ForegroundColor Red
    exit 1
}

# --- Экран удаления --------------------------------------------------------
#
# Деинсталлятор NSIS копирует себя во временную папку и запускается оттуда:
# окно живёт в другом процессе. Поэтому ищем его по всем окнам системы, а не
# по номеру запущенного процесса — иначе окно не находится вовсе.
$uninstaller = Join-Path $env:LOCALAPPDATA 'marinPDF-mock\uninstall.exe'
if (-not (Test-Path $uninstaller)) {
    Write-Host 'x net dezinstallyatora maketa' -ForegroundColor Red
    exit 1
}

$before = @(Get-TopWindows | ForEach-Object { $_.Handle })
$un = Start-Process -FilePath $uninstaller -PassThru
$unWindow = $null
$deadline = (Get-Date).AddSeconds(25)
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 400
    foreach ($w in (Get-TopWindows)) {
        if ($w.Visible -and $w.Class -eq '#32770' -and $before -notcontains $w.Handle) {
            $unWindow = $w
            break
        }
    }
    if ($unWindow) { break }
}
if (-not $unWindow) {
    Write-Host 'x okno dezinstallyatora ne pokazalos' -ForegroundColor Red
    exit 1
}
Write-Host ('v: okno dezinstallyatora: ' + $unWindow.Title) -ForegroundColor Green
Focus-Hwnd $unWindow.Handle
Start-Sleep -Milliseconds 700
Redraw-Hwnd $unWindow.Handle
Save-Hwnd (Join-Path $Work "04-uninstall$Suffix.png") $unWindow.Handle | Out-Null
# Второй снимок поверх первого: окно к этому времени уже нарисовано целиком.
Start-Sleep -Milliseconds 400
Save-Hwnd (Join-Path $Work "04-uninstall$Suffix.png") $unWindow.Handle | Out-Null
Write-Host 'v: snimok 04-uninstall.png' -ForegroundColor Green

Stop-Process -Id $unWindow.ProcessId -Force -ErrorAction SilentlyContinue
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue

# --- Тихий деинсталлятор ----------------------------------------------------
#
# При обновлении установщик удаляет старую версию деинсталлятором в тихом
# режиме: "uninstall.exe /S /P _?=папка". Проверяем ровно такой вызов:
# файлы должны уйти, код — 0. Не уйдут — установщик скажет «Не удалось
# удалить», и обновление будет упираться в это сообщение.
$mockDir = Join-Path $env:LOCALAPPDATA 'marinPDF-mock'
$mockFile = Join-Path $mockDir 'marinpdf-mock.txt'
& $uninstaller /S /P "_?=$mockDir" | Out-Null
$silentCode = $LASTEXITCODE
if ($silentCode -eq 0 -and -not (Test-Path $mockFile)) {
    Write-Host 'v: tihiy dezinstallyator ubral fayly, kod 0' -ForegroundColor Green
} else {
    Write-Host ('x tihiy dezinstallyator: kod ' + $silentCode + ', fayl ' + $(if (Test-Path $mockFile) { 'ostalsya' } else { 'ubran' })) -ForegroundColor Red
    exit 1
}

Write-Host ''
Write-Host ('v: snimki v {0}' -f $Work) -ForegroundColor Green
