#Requires -Version 5.1
<#
Exercises install.ps1 against a fake release server on localhost.

Nothing here touches GitHub or the real network: the metadata, the binary and
its SHA256SUMS are files this script writes into a temporary folder, and a
HttpListener (in a runspace of this same process) serves them exactly where
install.ps1 expects them. The cases that matter are the happy path, the three
ways an install must be refused (wrong hash, no hash, no binary), and the same
script piped into `iex`, which is how almost everybody will run it.

One case writes the user's PATH, because that is what it checks. The value that
was there is put back at the end, whatever happens.

Windows only, because install.ps1 installs a Windows binary. Anywhere else it
says SKIP and exits 0.

Run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/install-ps1.test.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    Write-Host 'SKIP: install.ps1 only installs on Windows.'
    exit 0
}

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = Split-Path -Parent (Split-Path -Parent $here)
$installer = Join-Path $repoRoot 'install.ps1'

$work = Join-Path ([IO.Path]::GetTempPath()) ('blazer.ps-test.' + [Guid]::NewGuid().ToString('N'))
$release = Join-Path $work 'release'
New-Item -ItemType Directory -Force -Path $release | Out-Null

$failed = 0
# The cases below read the messages in English, whatever this Windows speaks.
$env:BLAZER_LANG = 'en'
function Ok { param([string]$Message) Write-Host "  ok   $Message" }
function NotOk { param([string]$Message) Write-Host "  FAIL $Message"; $script:failed = 1 }

# ---- a release that looks real --------------------------------------------

$exeName = 'blazer-windows-x86_64.exe'
$exe = Join-Path $release $exeName
# Real programs, because the installer runs what it downloads once.
function New-FakeBlazer {
    param([string]$Path, [int]$ExitCode, [string]$Class)
    Add-Type -OutputAssembly $Path -OutputType ConsoleApplication -TypeDefinition (
        "public static class $Class { public static int Main() { System.Console.WriteLine(""blazer 0.9.9""); return $ExitCode; } }")
}
New-FakeBlazer -Path $exe -ExitCode 0 -Class 'GoodBlazer'

function Write-Checksums {
    param([string]$Root, [string]$Name)
    $hash = (Get-FileHash -LiteralPath (Join-Path $Root $Name) -Algorithm SHA256).Hash.ToLower()
    [IO.File]::WriteAllText(
        (Join-Path $Root 'SHA256SUMS'),
        "$hash  $Name`n",
        (New-Object Text.UTF8Encoding($false))
    )
}
Write-Checksums -Root $release -Name $exeName

# ---- the fake server -------------------------------------------------------

$serve = {
    param($listener, $root, $tag, $token)
    while ($true) {
        try { $context = $listener.GetContext() } catch { break }
        $request = $context.Request
        $response = $context.Response
        $path = $request.Url.AbsolutePath
        try {
            # A private repository: GitHub answers 404 to anything without the
            # token, and so does this.
            if ($token -and $request.Headers['Authorization'] -ne "Bearer $token") {
                $response.StatusCode = 404
                continue
            }

            $metadata = $false
            $isList = $path -like '*/releases'
            if ($path -like '*/releases/latest') {
                # A tag with a suffix is a beta: GitHub leaves it out of here.
                $metadata = -not $tag.Contains('-')
            } elseif ($isList) {
                $metadata = $true
            } elseif ($path -match '/releases/tags/(.+)$') {
                $metadata = ($Matches[1] -eq $tag)
            }

            if ($metadata) {
                $baseUrl = 'http://localhost:' + $listener.Prefixes[0].Split(':')[2].TrimEnd('/')
                $assets = @()
                foreach ($file in (Get-ChildItem -LiteralPath $root -File)) {
                    $assets += @{
                        name                 = $file.Name
                        size                 = $file.Length
                        browser_download_url = "$baseUrl/download/$tag/$($file.Name)"
                    }
                }
                $json = @{
                    tag_name = $tag
                    name     = "Blazer $tag"
                    html_url = "$baseUrl/releases/$tag"
                    assets   = $assets
                } | ConvertTo-Json -Depth 5 -Compress
                if ($isList) { $json = "[$json]" }
                $data = [Text.Encoding]::UTF8.GetBytes($json)
                $response.ContentType = 'application/json'
                $response.ContentLength64 = $data.Length
                $response.OutputStream.Write($data, 0, $data.Length)
            } elseif ($path -like '/download/*') {
                $name = $path.Split('/')[-1]
                $file = Join-Path $root $name
                if (Test-Path -LiteralPath $file) {
                    $data = [IO.File]::ReadAllBytes($file)
                    $response.ContentType = 'application/octet-stream'
                    # What raw.githubusercontent.com answers for a script.
                    if ($name -like '*.ps1') { $response.ContentType = 'text/plain; charset=utf-8' }
                    $response.ContentLength64 = $data.Length
                    $response.OutputStream.Write($data, 0, $data.Length)
                } else {
                    $response.StatusCode = 404
                }
            } else {
                $response.StatusCode = 404
            }
        } finally {
            $response.Close()
        }
    }
}

function Get-FreePort {
    $probe = New-Object -TypeName Net.Sockets.TcpListener -ArgumentList @([Net.IPAddress]::Loopback, 0)
    $probe.Start()
    $port = $probe.LocalEndpoint.Port
    $probe.Stop()
    return $port
}

$script:listener = $null
$script:runspace = $null
$script:port = 0

function Start-FakeServer {
    param([string]$Root, [string]$Token = '', [string]$Tag = 'v0.9.9')
    $port = Get-FreePort
    $listener = New-Object Net.HttpListener
    $listener.Prefixes.Add("http://localhost:$port/")
    $listener.Start()
    $runspace = [PowerShell]::Create()
    $runspace.AddScript($serve).AddArgument($listener).AddArgument($Root).AddArgument($Tag).AddArgument($Token) | Out-Null
    $runspace.BeginInvoke() | Out-Null
    $script:listener = $listener
    $script:runspace = $runspace
    $script:port = $port
}

function Stop-FakeServer {
    if ($script:listener) {
        try { $script:listener.Stop() } catch { }
        $script:listener = $null
    }
    if ($script:runspace) {
        try { $script:runspace.Dispose() } catch { }
        $script:runspace = $null
    }
}

# ---- running the installer ------------------------------------------------

function Invoke-Installer {
    param(
        [string]$ReleaseBase,
        [string]$InstallDir,
        [string]$Version = '',
        [string]$Token = ''
    )
    $env:BLAZER_API_BASE = "http://localhost:$script:port"
    $env:BLAZER_RELEASE_BASE = $ReleaseBase
    $env:BLAZER_INSTALL_DIR = $InstallDir
    $env:BLAZER_VERSION = $Version
    $env:BLAZER_GITHUB_TOKEN = $Token
    $env:BLAZER_NO_MODIFY_PATH = '1'
    # A refused install writes on stderr, and with `Stop` PowerShell 5.1 turns
    # the first line of it into an exception that ends this test. Here stderr is
    # only text to read, one plain string per line.
    $ErrorActionPreference = 'Continue'
    $output = & powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $installer 2>&1 |
        ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $env:BLAZER_API_BASE = ''
    $env:BLAZER_RELEASE_BASE = ''
    $env:BLAZER_INSTALL_DIR = ''
    $env:BLAZER_VERSION = ''
    $env:BLAZER_GITHUB_TOKEN = ''
    $env:BLAZER_NO_MODIFY_PATH = ''
    return @{ Code = $code; Output = (($output | Out-String)) }
}

# The one-line install, in a session of its own. `$After` runs in that same
# session once the installer is done: if the installer closed it, nothing of
# `$After` is ever printed.
function Invoke-OneLiner {
    param([string]$InstallDir, [string]$After, [switch]$Catch)
    $env:BLAZER_API_BASE = "http://localhost:$script:port"
    $env:BLAZER_RELEASE_BASE = "http://localhost:$script:port/download"
    $env:BLAZER_INSTALL_DIR = $InstallDir
    $line = "irm http://localhost:$script:port/download/main/install.ps1 | iex"
    if ($Catch) { $line = "try { $line } catch { Write-Output `$_.Exception.Message }" }
    $ErrorActionPreference = 'Continue'
    $output = & powershell -NoProfile -NonInteractive -Command "$line; $After" 2>&1 |
        ForEach-Object { "$_" }
    $code = $LASTEXITCODE
    $env:BLAZER_API_BASE = ''
    $env:BLAZER_RELEASE_BASE = ''
    $env:BLAZER_INSTALL_DIR = ''
    return @{ Code = $code; Output = (($output | Out-String)) }
}

function Get-RawUserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try {
        if ($key.GetValueNames() -notcontains 'Path') { return $null }
        return @{
            Value = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            Kind  = $key.GetValueKind('Path')
        }
    } finally { $key.Close() }
}

function Set-RawUserPath {
    param($Saved)
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        if ($null -eq $Saved) { $key.DeleteValue('Path', $false) }
        else { $key.SetValue('Path', $Saved.Value, $Saved.Kind) }
    } finally { $key.Close() }
}

try {
    Write-Host 'install.ps1 against a fake release server'

    Start-FakeServer -Root $release
    $downloadBase = "http://localhost:$script:port/download"
    $bin = Join-Path $work 'bin'

    # ---- the happy path ---------------------------------------------------

    $result = Invoke-Installer -ReleaseBase $downloadBase -InstallDir $bin
    if ($result.Code -eq 0) { Ok 'instala y sale con 0' } else { NotOk "instala (salió $($result.Code)): $($result.Output)" }

    $target = Join-Path $bin 'blazer.exe'
    if (Test-Path -LiteralPath $target) { Ok 'deja el binario' } else { NotOk 'deja el binario' }
    if ((Test-Path -LiteralPath $target) -and ((Get-FileHash -LiteralPath $target).Hash -eq (Get-FileHash -LiteralPath $exe).Hash)) {
        Ok 'lo instalado son los bytes de la release'
    } else {
        NotOk 'lo instalado son los bytes de la release'
    }
    if ($result.Output -match 'Installed:') { Ok 'dice dónde lo dejó' } else { NotOk 'dice dónde lo dejó' }
    # Without the spaces: a warning is cut at the width of the console, and with
    # a long folder the cut falls inside the sentence.
    if (($result.Output -replace '\s', '') -match 'notinyourPATH') { Ok 'avisa de que la carpeta no está en PATH' } else { NotOk 'avisa de que la carpeta no está en PATH' }

    # ---- running it again, over the binary that is already there ---------

    # The replace is a rename of a staged copy, not a copy over the target, and
    # a rename has to win over a `blazer.exe` that already exists. A second run
    # is the cheapest way to say so, and no staged file may survive it.
    $result = Invoke-Installer -ReleaseBase $downloadBase -InstallDir $bin
    if ($result.Code -eq 0) { Ok 'una segunda pasada sustituye el binario que ya estaba' } else { NotOk "una segunda pasada (salió $($result.Code)): $($result.Output)" }
    if ((Get-FileHash -LiteralPath $target).Hash -eq (Get-FileHash -LiteralPath $exe).Hash) {
        Ok 'y lo que queda son los bytes de la release'
    } else {
        NotOk 'y lo que queda son los bytes de la release'
    }
    $staged = @(Get-ChildItem -LiteralPath $bin -Filter '.blazer.new.*' -Force)
    if ($staged.Count -eq 0) {
        Ok 'no deja copias preparadas en la carpeta'
    } else {
        NotOk "no deja copias preparadas en la carpeta: $($staged.Name -join ', ')"
    }

    Stop-FakeServer

    # ---- a hash that does not match --------------------------------------

    $wrong = Join-Path $work 'wrong'
    New-Item -ItemType Directory -Force -Path $wrong | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $wrong $exeName)
    [IO.File]::WriteAllText(
        (Join-Path $wrong 'SHA256SUMS'),
        ('0' * 64) + "  $exeName`n",
        (New-Object Text.UTF8Encoding($false))
    )

    Start-FakeServer -Root $wrong
    $bad = Join-Path $work 'bad-bin'
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir $bad
    if ($result.Code -ne 0) { Ok 'un sha256 que no coincide no instala' } else { NotOk 'un sha256 que no coincide no instala' }
    if (-not (Test-Path -LiteralPath (Join-Path $bad 'blazer.exe'))) {
        Ok 'no deja nada en disco cuando el sha256 falla'
    } else {
        NotOk 'no deja nada en disco cuando el sha256 falla'
    }
    if ($result.Output -match 'sha256 mismatch') { Ok 'dice que el sha256 no coincide' } else { NotOk "dice que el sha256 no coincide: $($result.Output)" }
    Stop-FakeServer

    # ---- a release with no manifest --------------------------------------

    $noManifest = Join-Path $work 'no-manifest'
    New-Item -ItemType Directory -Force -Path $noManifest | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $noManifest $exeName)

    Start-FakeServer -Root $noManifest
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir (Join-Path $work 'nomanifest-bin')
    if ($result.Code -ne 0) { Ok 'no instala sin SHA256SUMS' } else { NotOk 'no instala sin SHA256SUMS' }
    if ($result.Output -match 'SHA256SUMS') { Ok 'explica que falta SHA256SUMS' } else { NotOk "explica que falta SHA256SUMS: $($result.Output)" }
    Stop-FakeServer

    # ---- a release with no binary for this machine -----------------------

    $noBinary = Join-Path $work 'no-binary'
    New-Item -ItemType Directory -Force -Path $noBinary | Out-Null
    [IO.File]::WriteAllText((Join-Path $noBinary 'SHA256SUMS'), "nada`n", (New-Object Text.UTF8Encoding($false)))

    Start-FakeServer -Root $noBinary
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir (Join-Path $work 'nobinary-bin')
    if ($result.Code -ne 0) { Ok 'falla claro cuando la release no trae binario para esta máquina' } else { NotOk 'falla claro cuando la release no trae binario para esta máquina' }
    if ($result.Output -match 'has no blazer-windows') { Ok 'dice qué binario faltaba' } else { NotOk "dice qué binario faltaba: $($result.Output)" }

    # ---- a version the release server does not have ----------------------

    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir (Join-Path $work 'version-bin') -Version 'v9.9.9'
    if ($result.Code -ne 0) { Ok 'una versión que no existe no instala nada' } else { NotOk 'una versión que no existe no instala nada' }
    if ($result.Output -match 'could not read the releases') {
        Ok 'BLAZER_VERSION lee la release de ese tag y no de la última'
    } else {
        NotOk "BLAZER_VERSION lee la release de ese tag: $($result.Output)"
    }
    Stop-FakeServer

    # ---- a private repository --------------------------------------------

    Stop-FakeServer
    Start-FakeServer -Root $release -Token 'test-token'
    $privateBase = "http://localhost:$script:port/download"

    $result = Invoke-Installer -ReleaseBase $privateBase -InstallDir (Join-Path $work 'private-bin')
    if ($result.Code -ne 0) {
        Ok 'sin token no ve la release de un repositorio privado'
    } else {
        NotOk 'sin token no ve la release de un repositorio privado'
    }

    $result = Invoke-Installer -ReleaseBase $privateBase -InstallDir (Join-Path $work 'private-bin') -Token 'test-token'
    if ($result.Code -eq 0) {
        Ok 'con BLAZER_GITHUB_TOKEN instala desde un repositorio privado'
    } else {
        NotOk "con BLAZER_GITHUB_TOKEN instala: $($result.Output)"
    }
    Stop-FakeServer

    # ---- only a beta published -------------------------------------------

    Start-FakeServer -Root $release -Tag 'v0.9.9-beta.2'
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir (Join-Path $work 'beta-bin')
    if ($result.Code -eq 0 -and $result.Output -match 'v0\.9\.9-beta\.2') {
        Ok 'sin versión terminada instala la beta más nueva'
    } else {
        NotOk "sin versión terminada instala la beta: $($result.Output)"
    }
    Stop-FakeServer

    # ---- a binary that does not start here -------------------------------

    $broken = Join-Path $work 'broken'
    New-Item -ItemType Directory -Force -Path $broken | Out-Null
    New-FakeBlazer -Path (Join-Path $broken $exeName) -ExitCode 53 -Class 'BrokenBlazer'
    Write-Checksums -Root $broken -Name $exeName
    Start-FakeServer -Root $broken
    $before = (Get-FileHash -LiteralPath $target).Hash
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir $bin
    if ($result.Code -ne 0 -and ($result.Output -replace '\s', '') -match 'doesnotstart.*0x00000035') {
        Ok 'un programa que no arranca no se instala, y dice el motivo'
    } else {
        NotOk "un programa que no arranca no se instala: $($result.Code) $($result.Output)"
    }
    if ((Get-FileHash -LiteralPath $target).Hash -eq $before -and @(Get-ChildItem -LiteralPath $bin -Force).Count -eq 1) {
        Ok 'y se queda el que había'
    } else {
        NotOk 'y se queda el que había'
    }
    Stop-FakeServer

    # ---- in Spanish -------------------------------------------------------

    Start-FakeServer -Root $release
    $env:BLAZER_LANG = 'es'
    $result = Invoke-Installer -ReleaseBase "http://localhost:$script:port/download" -InstallDir (Join-Path $work 'es-bin')
    $env:BLAZER_LANG = 'en'
    if ($result.Code -eq 0 -and $result.Output -match 'Instalado:' -and $result.Output -notmatch 'Installed|\\u00') {
        Ok 'habla español'
    } else {
        NotOk "habla español: $($result.Output)"
    }
    Stop-FakeServer

    # ---- irm ... | iex ----------------------------------------------------

    Copy-Item -LiteralPath $installer -Destination (Join-Path $release 'install.ps1')
    Copy-Item -LiteralPath $installer -Destination (Join-Path $wrong 'install.ps1')
    $oneLine = Join-Path $work 'one line'
    $savedPath = Get-RawUserPath
    try {
        # An entry with a variable in it: it has to survive as a variable.
        Set-RawUserPath @{ Value = '%USERPROFILE%\blazer-test-bin;'; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }

        Start-FakeServer -Root $release
        $after = "Write-Output ('FOUND=' + (Get-Command blazer).Source); Write-Output ('PREF=' + `$ErrorActionPreference)"
        $result = Invoke-OneLiner -InstallDir $oneLine -After $after
        if ($result.Code -eq 0) { Ok 'irm | iex instala y sale con 0' } else { NotOk "irm | iex (salió $($result.Code)): $($result.Output)" }
        if ($result.Output -match 'FOUND=.*one line\\blazer\.exe') {
            Ok 'la ventana sigue abierta y ya encuentra blazer'
        } else {
            NotOk "la ventana sigue abierta y ya encuentra blazer: $($result.Output)"
        }
        if ($result.Output -match 'PREF=Continue') { Ok 'no deja sus preferencias en la sesión' } else { NotOk "no deja sus preferencias en la sesión: $($result.Output)" }

        $path = Get-RawUserPath
        if ($path.Value -eq "$oneLine;%USERPROFILE%\blazer-test-bin;" -and $path.Kind -eq 'ExpandString') {
            Ok 'añade la carpeta al PATH sin tocar lo que ya había'
        } else {
            NotOk "añade la carpeta al PATH sin tocar lo que ya había: $($path.Kind) $($path.Value)"
        }

        $result = Invoke-OneLiner -InstallDir $oneLine -After "Write-Output 'ALIVE'"
        if ($result.Output -match 'ALIVE' -and (Get-RawUserPath).Value -eq $path.Value) {
            Ok 'repetirla no duplica la carpeta en el PATH'
        } else {
            NotOk "repetirla no duplica la carpeta en el PATH: $($result.Output) $((Get-RawUserPath).Value)"
        }

        # A Blazer from before, built with cargo: behind the new one it does not
        # matter; in front it answers in its place, and the script has to say so.
        $older = Join-Path $work 'older'
        New-Item -ItemType Directory -Force -Path $older | Out-Null
        Copy-Item -LiteralPath $exe -Destination (Join-Path $older 'blazer.exe')
        Set-RawUserPath @{ Value = $older; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $sessionPath = $env:Path
        $env:Path = "$older;$env:Path"
        $result = Invoke-OneLiner -InstallDir $oneLine -After "Write-Output ('FOUND=' + (Get-Command blazer).Source)"
        if ($result.Output -match 'FOUND=.*one line\\blazer\.exe' -and $result.Output -match 'Ready' -and $result.Output -notmatch 'another Blazer') {
            Ok 'se pone delante de un Blazer anterior'
        } else {
            NotOk "se pone delante de un Blazer anterior: $($result.Output)"
        }
        Set-RawUserPath @{ Value = "$older;$oneLine"; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $result = Invoke-OneLiner -InstallDir $oneLine -After "Write-Output 'ALIVE'"
        $env:Path = $sessionPath
        $flat = $result.Output -replace '\s', ''
        if ($flat -match 'anotherBlazer.*older\\blazer\.exe' -and $flat -notmatch 'Ready' -and (Test-Path -LiteralPath (Join-Path $older 'blazer.exe'))) {
            Ok 'avisa si otro Blazer lo tapa, y no lo borra'
        } else {
            NotOk "avisa si otro Blazer lo tapa, y no lo borra: $($result.Output)"
        }
        Set-RawUserPath $path
        Stop-FakeServer

        Start-FakeServer -Root $wrong
        $badLine = Join-Path $work 'bad-line'
        $result = Invoke-OneLiner -InstallDir $badLine -After "Write-Output 'ALIVE'" -Catch
        if ($result.Output -match 'sha256 mismatch' -and $result.Output -match 'ALIVE') {
            Ok 'si falla, lo dice y no cierra la ventana'
        } else {
            NotOk "si falla, lo dice y no cierra la ventana: $($result.Output)"
        }
        $result = Invoke-OneLiner -InstallDir $badLine -After "Write-Output 'NEXT'"
        if ($result.Code -ne 0) { Ok 'y en un guion acaba con error' } else { NotOk 'y en un guion acaba con error' }
        if (-not (Test-Path -LiteralPath $badLine) -and (Get-RawUserPath).Value -eq $path.Value) {
            Ok 'una instalación fallida no toca ni el disco ni el PATH'
        } else {
            NotOk 'una instalación fallida no toca ni el disco ni el PATH'
        }
        Stop-FakeServer
    } finally {
        Set-RawUserPath $savedPath
    }
} finally {
    Stop-FakeServer
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host ''
if ($failed -ne 0) {
    Write-Host 'install.ps1: hay casos en rojo'
    exit 1
}
Write-Host 'install.ps1: todo en verde'
exit 0
