# Подтягивает окружение MSVC (cl.exe, link.exe, LIB, INCLUDE) в текущий сеанс.
#
# Зачем это нужно: в цепочке зависимостей Tauri есть крейт `vswhom-sys` —
# тонкая обёртка на C над механизмом поиска Visual Studio. Ему нужен `cl.exe`.
# Плюс сам rustc берёт из окружения `link.exe` и библиотеки Windows SDK.
#
# Если в системе установлены нативные x64-инструменты (Hostx64), cargo находит
# всё сам и этот скрипт не нужен. При установке только x86-хоста — нужен.
#
# Использование:
#     . .\scripts\msvc-env.ps1            # обратите внимание на точку в начале
#     npm run tauri:dev
#
#     . .\scripts\msvc-env.ps1 -Target x86   # окружение для 32-разрядной сборки
#
# Второй режим нужен посреднику TWAIN: он собирается под цель
# `i686-pc-windows-msvc`, и линковщику требуются 32-разрядные библиотеки.
# Смешивать два окружения в одном сеансе нельзя — переменные LIB и INCLUDE
# перетрут друг друга, и сборка молча уедет не в ту разрядность. Поэтому
# 32-разрядная ветвь всегда запускается в отдельном процессе PowerShell
# (см. `scripts\build-twain-worker.ps1`).

param(
    [ValidateSet("x64", "x86")]
    [string]$Target = "x64"
)

$ErrorActionPreference = "Stop"

function Find-VcVarsAll {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $root = & $vswhere -latest -products * `
            -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
            -property installationPath 2>$null
        if ($root) {
            $candidate = Join-Path $root "VC\Auxiliary\Build\vcvarsall.bat"
            if (Test-Path $candidate) { return $candidate }
        }
    }
    # vswhere может не знать про Build Tools — ищем вручную.
    $globs = @(
        "C:\Program Files (x86)\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvarsall.bat",
        "C:\Program Files\Microsoft Visual Studio\*\*\VC\Auxiliary\Build\vcvarsall.bat"
    )
    foreach ($g in $globs) {
        $hit = Get-ChildItem $g -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    return $null
}

$vcvars = Find-VcVarsAll
if (-not $vcvars) {
    Write-Error @"
Не найден vcvarsall.bat.
Установите «Visual Studio Build Tools» с рабочей нагрузкой «Разработка классических
приложений на C++», включая компонент «Windows 11 SDK».
Скачать: https://visualstudio.microsoft.com/visual-cpp-build-tools/
"@
}

# На хосте x64 предпочитаем нативные инструменты; если установлен только
# x86-хост — используем кросс-режим x86_amd64, он собирает те же x64-бинарники.
#
# Для 32-разрядной цели никакого кросс-режима не нужно вовсе: `x86` — это
# как раз x86-хост с x86-выходом, то есть самая обычная нативная связка.
$hostx64 = Get-ChildItem (Join-Path (Split-Path (Split-Path (Split-Path $vcvars))) "Tools\MSVC\*\bin\Hostx64") -ErrorAction SilentlyContinue
if ($Target -eq "x86") {
    $arch = "x86"
} elseif ($hostx64) {
    $arch = "x64"
} else {
    $arch = "x86_amd64"
}

Write-Host "MSVC: $vcvars ($arch)" -ForegroundColor DarkGray

# vcvarsall — это .bat, он не может изменить окружение PowerShell напрямую.
# Запускаем его в cmd, печатаем итоговое окружение и переносим переменные к себе.
$dump = cmd /c "`"$vcvars`" $arch >nul 2>&1 && set"
foreach ($line in $dump) {
    if ($line -match "^([^=]+)=(.*)$") {
        Set-Item -Path "env:$($matches[1])" -Value $matches[2] -ErrorAction SilentlyContinue
    }
}

# cargo и rustc живут в `~/.cargo/bin`; без них Tauri не находит тулчейн
# и падает с "failed to run 'cargo metadata' command: program not found".
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $cargoBin) -and ($env:Path -notlike "*$cargoBin*")) {
    $env:Path = "$cargoBin;$env:Path"
}

if (Get-Command cl.exe -ErrorAction SilentlyContinue) {
    Write-Host "Окружение MSVC готово." -ForegroundColor Green
} else {
    Write-Warning "cl.exe так и не найден — проверьте состав установки Build Tools."
}
