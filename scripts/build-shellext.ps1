<#
.SYNOPSIS
    Сборка расширения оболочки для нового меню Проводника Windows 11.

.ОПИСАНИЕ
    Три шага:

      1. Собирается COM-DLL (`marinpdf_shellext.dll`) — отдельный крейт
         `src-tauri\shellext`. Это тот самый класс `IExplorerCommand`, который
         оболочка зовёт, когда строит новое меню.

      2. Собирается пакет MSIX: манифест из `src-tauri\windows\shellext`
         плюс картинки. Пакет «разреженный» (sparse): бинарников в нём нет,
         он ссылается на папку установки программы. Поэтому `makeappx` идёт
         с ключом `/nv` — он снимает проверку «файл, названный в манифесте,
         должен лежать в пакете»: DLL и программа лежат снаружи.

      3. DLL и пакет кладутся в `src-tauri\resources`, откуда их забирает
         сборщик Tauri.

.ПРИМЕРЫ
    .\scripts\build-shellext.ps1
    .\scripts\build-shellext.ps1 -Profile debug
#>
param(
    # Профиль cargo: release (по умолчанию) или debug.
    [ValidateSet('release', 'debug')]
    [string]$Profile = 'release',

    # Не собирать DLL, а взять готовую (для отладки).
    [switch]$SkipDll
)

$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
$ManifestDir = Join-Path $RepoRoot 'src-tauri\windows\shellext'
$Resources = Join-Path $RepoRoot 'src-tauri\resources'
$Stage = Join-Path $RepoRoot 'src-tauri\target\shellext-package'

# --- Инструменты Windows SDK ------------------------------------------------
# makeappx лежит в Windows Kits; путь ищем сами: версий SDK бывает много.
# Кроме стандартных папок смотрим `MARINPDF_SDK_BIN` и `D:\bib\bin`.
function Find-SdkTool([string]$Name) {
    $roots = @(
        # Явное указание папки с инструментами SDK — на случай, когда он
        # распакован в нестандартное место. На этой машине SDK лежит в
        # `D:\bib\bin`, поэтому он назван последним.
        $env:MARINPDF_SDK_BIN,
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin',
        'D:\bib\bin'
    ) | Where-Object { $_ -and (Test-Path $_) }
    foreach ($root in $roots) {
        $found = Get-ChildItem $root -Recurse -Filter "$Name.exe" -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw "Не найден $Name.exe: поставьте Windows SDK (10.0.26100.0 или новее)"
}

# --- 1. DLL ------------------------------------------------------------------
if (-not $SkipDll) {
    Write-Host 'Собираю COM-DLL...' -ForegroundColor Cyan
    $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (-not (Test-Path $cargo)) { throw "Не найден cargo: $cargo" }
    $env:CARGO_TARGET_DIR = Join-Path $RepoRoot 'src-tauri\target'
    # Cargo пишет в stderr всё, что не является ошибкой: «Compiling»,
    # «Finished», предупреждения. PowerShell 5.1 при перехваченном выводе
    # превращает это в NativeCommandError, а при `$ErrorActionPreference =
    # 'Stop'` скрипт падал бы на первой же строке «Compiling» — и код
    # возврата cargo до проверки не дошёл бы. Поэтому на время сборки
    # ошибки не прерывают скрипт: решение принимает `$LASTEXITCODE`.
    $ErrorActionPreference = 'Continue'
    & $cargo build --offline --manifest-path (Join-Path $RepoRoot 'src-tauri\shellext\Cargo.toml') -j 1 --$Profile
    if ($LASTEXITCODE -ne 0) { throw "Сборка DLL упала (код $LASTEXITCODE)" }
}

$dllName = 'marinpdf_shellext.dll'
$dllSource = Join-Path $RepoRoot "src-tauri\target\$Profile\$dllName"
if (-not (Test-Path $dllSource)) { throw "Нет собранной DLL: $dllSource" }

# --- 2. Пакет ----------------------------------------------------------------
Write-Host 'Собираю пакет MSIX...' -ForegroundColor Cyan

if (Test-Path $Stage) { Remove-Item $Stage -Recurse -Force }
New-Item -ItemType Directory -Path $Stage | Out-Null
New-Item -ItemType Directory -Path (Join-Path $Stage 'Assets') | Out-Null

# Версия пакета — версия программы: Windows не обновляет пакет с той же
# версией, а обновлять его нужно (в пакете лежит новая DLL).
$config = Get-Content (Join-Path $RepoRoot 'src-tauri\tauri.conf.json') -Raw | ConvertFrom-Json
$parts = ($config.version -split '\.')
while ($parts.Count -lt 4) { $parts += '0' }
$version = ($parts[0..3] -join '.')

$manifest = Get-Content (Join-Path $ManifestDir 'AppxManifest.xml') -Raw
$manifest = $manifest -replace 'Version="0\.0\.0\.0"', "Version=`"$version`""
[IO.File]::WriteAllText((Join-Path $Stage 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding($false)))

$icons = Join-Path $RepoRoot 'src-tauri\icons'
Copy-Item (Join-Path $icons '32x32.png') (Join-Path $Stage 'Assets\StoreLogo.png') -Force
Copy-Item (Join-Path $icons '128x128.png') (Join-Path $Stage 'Assets\Square150x150Logo.png') -Force
Copy-Item (Join-Path $icons '32x32.png') (Join-Path $Stage 'Assets\Square44x44Logo.png') -Force

# DLL — часть пакета, а не файл рядом с программой: COM-сервер пакета должен
# лежать в пакете, а путь к нему в манифесте относительный, от корня пакета.
# Если оставить DLL снаружи, COM получит относительный путь, не найдёт файл
# и ответит `0x80070003`, а оболочка молча пропустит пункт меню.
Copy-Item $dllSource (Join-Path $Stage $dllName) -Force

$msix = Join-Path $Resources 'marinpdf-shell.msix'
$makeappx = Find-SdkTool 'makeappx'
# Без `/nv`: все файлы, названные в манифесте, теперь лежат в пакете, и
# makeappx должен это проверить.
# Как и с cargo: вывод makeappx перехватывается, поэтому stderr не должен
# обрывать скрипт — решение принимает `$LASTEXITCODE`.
$ErrorActionPreference = 'Continue'
& $makeappx pack /d $Stage /p $msix /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makeappx не собрал пакет (код $LASTEXITCODE)" }
$ErrorActionPreference = 'Stop'

# --- Самоподписанный сертификат --------------------------------------------
# Тот же сертификат, что делает `New-SelfSignedCertificate`: `CN=marinPDF`, ключ
# RSA 2048, подпись SHA256, срок десять лет.
#
# Расширений два. Первое — «подпись кода» (1.3.6.1.5.5.7.3.3): без него пакет с
# COM-расширением оболочки Windows не принимается. Второе — назначение ключа
# «цифровая подпись»: им сертификат подписывает пакет.
#
# Ключ берём из CAPI (`RSACryptoServiceProvider`), а не из `RSA.Create()`: ключ
# последнего живёт только в памяти, и в хранилище сертификат попадает без
# приватной части — подписать им пакет нечем.
function New-MarinPdfSigningCertificate {
    $rsa = New-Object System.Security.Cryptography.RSACryptoServiceProvider 2048
    $request = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
        'CN=marinPDF',
        $rsa,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)

    $usage = [System.Security.Cryptography.OidCollection]::new()
    $usage.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3')) | Out-Null
    $request.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($usage, $true))
    $request.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
            [System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature, $true))

    return $request.CreateSelfSigned(
        [DateTimeOffset]::UtcNow.AddDays(-1),
        [DateTimeOffset]::UtcNow.AddYears(10))
}

# --- 3. Подпись --------------------------------------------------------------
# Пакет с COM-расширением оболочки Windows не принимает неподписанным:
# неподписанным разрешаются только обычные приложения. Значит, подпись нужна.
#
# Сертификат — свой, самоподписанный, лежит в `Cert:\CurrentUser\My` машины,
# на которой собирают. Публичная его часть (`marinpdf-shell.cer`) едет с
# программой: её программа добавляет в «Доверенные корни», и Windows один
# раз спрашивает об этом человека.
Write-Host 'Подписываю пакет...' -ForegroundColor Cyan
$signtool = Find-SdkTool 'signtool'

# Хранилище сертификатов берём через .NET, а не через диск `Cert:`.
# Диск живёт в модуле `Microsoft.PowerShell.Security`, и на сборочном сервере
# GitHub этот модуль не грузится: Windows PowerShell наследует от PowerShell 7
# путь модулей седьмой версии, а тот модуль собран под .NET и в Windows
# PowerShell не грузится. Диска `Cert:` в сеансе нет, и `Get-ChildItem
# `Cert:\...` падает с «Cannot find drive». Тот же провайдер нужен и
# `New-SelfSignedCertificate`, поэтому сертификат создаём сами.
$store = [System.Security.Cryptography.X509Certificates.X509Store]::new('My', 'CurrentUser')
$store.Open('ReadWrite')
try {
    $cert = $store.Certificates |
        Where-Object { $_.Subject -eq 'CN=marinPDF' -and $_.HasPrivateKey } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1
}
finally {
    $store.Close()
}

if ($cert) {
    # Сертификат уже лежит в хранилище: подписываем им, ключ signtool находит
    # там сам.
    # Без метки времени: подпись живёт, пока жив сертификат (десять лет).
    $ErrorActionPreference = 'Continue'
    & $signtool sign /sha1 $cert.Thumbprint /fd SHA256 $msix | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "signtool не подписал пакет (код $LASTEXITCODE)" }
    $ErrorActionPreference = 'Stop'
}
else {
    # Сертификата в хранилище нет — создаём свой. Ключ, созданный в памяти,
    # в хранилище не остаётся, и signtool по отпечатку его не найдёт:
    # подписываем файлом ключа (PFX) с одноразовым паролем.
    $cert = New-MarinPdfSigningCertificate
    Write-Host "Создан сертификат: $($cert.Thumbprint)" -ForegroundColor DarkGray
    $password = [Guid]::NewGuid().ToString('N')
    $pfx = Join-Path ([System.IO.Path]::GetTempPath()) 'marinpdf-signing.pfx'
    try {
        [IO.File]::WriteAllBytes($pfx, $cert.Export(
            [System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $password))
        $ErrorActionPreference = 'Continue'
        & $signtool sign /f $pfx /p $password /fd SHA256 $msix | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "signtool не подписал пакет (код $LASTEXITCODE)" }
        $ErrorActionPreference = 'Stop'
    }
    finally {
        Remove-Item $pfx -Force -ErrorAction SilentlyContinue
    }
}

$cer = Join-Path $Resources 'marinpdf-shell.cer'
# Публичная часть — тот же DER, что Windows кладёт в «Доверенные корни».
[IO.File]::WriteAllBytes($cer, $cert.Export(
    [System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))

# --- 4. Ресурсы --------------------------------------------------------------
# DLL в ресурсы программы больше не копируется: она лежит внутри пакета MSIX,
# и второй экземпляр рядом с программой только путает — COM-сервер пакета
# должен быть один, и он в пакете.
Write-Host ''
Write-Host '✓ Расширение оболочки собрано' -ForegroundColor Green
Write-Host "  DLL:   $dllName (внутри пакета)" -ForegroundColor DarkGray
Write-Host "  Пакет: marinpdf-shell.msix (версия $version)" -ForegroundColor DarkGray
Write-Host "  Сертификат: $cer" -ForegroundColor DarkGray
Write-Host "  Папка: $Resources" -ForegroundColor DarkGray
