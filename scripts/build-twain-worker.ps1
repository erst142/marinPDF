# Собирает 32-разрядный процесс-посредник TWAIN и кладёт его к ресурсам.
#
# Зачем 32 разряда — см. заголовок `src-tauri/twain-worker/src/main.rs`.
# Коротко: устаревший диспетчер `TWAIN_32.DLL`, через который на обычной
# домашней машине только и виден сканер, существует лишь в 32-разрядном виде,
# а драйверы TWAIN исполняются внутри процесса приложения.
#
# Использование:
#     powershell -ExecutionPolicy Bypass -File .\scripts\build-twain-worker.ps1
#     npm run build:twain
#
# Скрипт самодостаточен: он поднимает своё окружение MSVC (x86) в отдельном
# процессе, чтобы не портить переменные текущего сеанса, где обычно уже стоит
# x64 для основной сборки.

param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release"
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $root "src-tauri\twain-worker\Cargo.toml"
$resources = Join-Path $root "src-tauri\resources"
$target = "i686-pc-windows-msvc"

if (-not (Test-Path $manifest)) {
    throw "Не найден $manifest — проверьте, из какого каталога запущен скрипт."
}

# Цель rustup ставится один раз; повторный вызов ничего не ломает и работает
# без сети, если она уже установлена.
$installed = & rustup target list --installed
if ($installed -notcontains $target) {
    Write-Host "Ставим цель $target…" -ForegroundColor DarkGray
    & rustup target add $target
    if ($LASTEXITCODE -ne 0) { throw "Не удалось поставить цель $target." }
}

# Окружение MSVC поднимаем в дочернем процессе: переменные LIB и INCLUDE у
# 32- и 64-разрядной сборок разные, и смешение в одном сеансе даёт не ошибку,
# а тихо неправильную разрядность.
$envScript = Join-Path $PSScriptRoot "msvc-env.ps1"
# У `cargo build` отладочный профиль — это отсутствие ключа, а не `--debug`.
$profileFlag = if ($Profile -eq "release") { "--release" } else { "" }
$inner = @"
`$ErrorActionPreference = 'Stop'
. '$envScript' -Target x86
cargo build --manifest-path '$manifest' --target $target $profileFlag
exit `$LASTEXITCODE
"@

Write-Host "Сборка посредника TWAIN ($target, $Profile)…" -ForegroundColor Cyan
& powershell -NoProfile -ExecutionPolicy Bypass -Command $inner
if ($LASTEXITCODE -ne 0) { throw "Сборка посредника не удалась." }

$built = Join-Path $root "src-tauri\twain-worker\target\$target\$Profile\twain-worker.exe"
if (-not (Test-Path $built)) {
    throw "Сборка прошла, но файл $built не появился."
}

if (-not (Test-Path $resources)) { New-Item -ItemType Directory -Path $resources | Out-Null }
$destination = Join-Path $resources "twain-worker32.exe"
Copy-Item $built $destination -Force

$size = [math]::Round((Get-Item $destination).Length / 1KB)
Write-Host "Готово: $destination ($size КиБ)" -ForegroundColor Green
