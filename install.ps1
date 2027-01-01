#Requires -Version 5.1
<#
.SYNOPSIS
    Installs the Blazer terminal UI on Windows.

.DESCRIPTION
    Downloads the newest published release, checks it against the SHA256SUMS
    that the release ships, checks that it starts on this machine, puts
    blazer.exe in %LOCALAPPDATA%\Programs\Blazer and adds that folder to the
    user's PATH. No administrator rights, no package
    manager, no other file outside that folder and a temporary directory.

    It runs in two ways, and both have to work: piped into `iex`, inside the
    person's own session, and as a file. That is why nothing here calls `exit`
    unless it is running as a file: inside `iex`, `exit` closes the window.

    The asset names used here are the same ones `blazer update` asks for
    (crates/blazer-client/src/update.rs) and the same ones the release workflow
    uploads; a test in that file keeps the three lists equal.

    Environment variables, all optional: BLAZER_REPO (owner/name), BLAZER_VERSION
    (tag, e.g. v0.1.0), BLAZER_INSTALL_DIR, BLAZER_NO_MODIFY_PATH (any value:
    leave PATH alone), BLAZER_LANG (es or en, the language of the messages; the
    system's by default), BLAZER_API_BASE and BLAZER_RELEASE_BASE (the last two for
    mirrors and the test suite), and BLAZER_GITHUB_TOKEN, only for a private
    repository: GitHub answers 404 to everything else, which looks like "no
    release yet". BLAZER_REPO is the name `blazer update` reads too;
    BLAZER_UPDATE_REPO is the name it used to read on its own and is still
    honoured.

.EXAMPLE
    irm https://raw.githubusercontent.com/FenixMotionSystems/blazer/main/install.ps1 | iex

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1
#>
[CmdletBinding()]
param(
    [string]$Version = $env:BLAZER_VERSION,
    [string]$Repo = $env:BLAZER_REPO,
    [string]$InstallDir = $env:BLAZER_INSTALL_DIR,
    [string]$ApiBase = $env:BLAZER_API_BASE,
    [string]$ReleaseBase = $env:BLAZER_RELEASE_BASE
)

# Everything happens inside this block, so that through `iex` the preferences
# and the functions below do not stay behind in the person's session.
$installBlazer = {
    param([bool]$AsFile)

    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $language = if ($env:BLAZER_LANG) { $env:BLAZER_LANG } else { (Get-UICulture).Name }
    $useSpanish = $language -like 'es*'

    # Every message is written twice, in English and in Spanish, side by side.
    # The accents go as \uXXXX because this file has to stay plain ASCII:
    # Windows PowerShell reads a file without a byte order mark in the system's
    # old code page, and with one the script no longer runs through `iex`.
    function Get-Text {
        param([string]$English, [string]$Spanish, [object[]]$Values)
        $text = if ($useSpanish) { [Regex]::Unescape($Spanish) } else { $English }
        if ($Values) { return ($text -f $Values) }
        return $text
    }
    function Write-Say { param([string]$English, [string]$Spanish, [object[]]$Values) Write-Host (Get-Text $English $Spanish $Values) }
    function Write-Caution { param([string]$English, [string]$Spanish, [object[]]$Values) Write-Warning (Get-Text $English $Spanish $Values) }
    function Fail { param([string]$English, [string]$Spanish, [object[]]$Values) throw (Get-Text $English $Spanish $Values) }

    if (-not $Repo) { $Repo = $env:BLAZER_UPDATE_REPO }
    if (-not $Repo) { $Repo = 'FenixMotionSystems/blazer' }
    if (-not $ApiBase) { $ApiBase = 'https://api.github.com' }
    if (-not $ReleaseBase) { $ReleaseBase = "https://github.com/$Repo/releases/download" }
    if (-not $InstallDir) {
        if (-not $env:LOCALAPPDATA) {
            Fail 'LOCALAPPDATA is not set, so I do not know where to install.' `
                'LOCALAPPDATA no est\u00e1 definida y no se sabe d\u00f3nde instalar.'
        }
        $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Blazer'
    }

    # Windows PowerShell 5.1 negotiates TLS 1.0 by default and GitHub answers
    # with nothing useful; .NET Core (PowerShell 6+) already does the right thing.
    try {
        $security = [Net.ServicePointManager]::SecurityProtocol
        [Net.ServicePointManager]::SecurityProtocol = $security -bor [Net.SecurityProtocolType]::Tls12
    } catch { }

    # `-UseBasicParsing` is required by 5.1 when the IE engine was never started
    # and is accepted, as a no-op, by 6 and later.
    $web = @{}
    if ($PSVersionTable.PSVersion.Major -lt 6) { $web['UseBasicParsing'] = $true }

    # Empty for the public channel; a private repository needs the token.
    $headers = @{}
    if ($env:BLAZER_GITHUB_TOKEN) {
        $headers['Authorization'] = "Bearer $($env:BLAZER_GITHUB_TOKEN.Trim())"
    }

    function Get-RemoteFile {
        param([string]$Url, [string]$Destination)
        try {
            Invoke-WebRequest -Uri $Url -OutFile $Destination -Headers $headers @web -ErrorAction Stop | Out-Null
        } catch {
            throw "$Url ($($_.Exception.Message))"
        }
    }

    function Test-PathList {
        param([string]$List, [string]$Folder)
        $wanted = $Folder.TrimEnd('\')
        foreach ($entry in ($List -split ';')) {
            if ($entry -and ($entry.Trim().TrimEnd('\') -ieq $wanted)) { return $true }
        }
        return $false
    }

    # The registry and not [Environment]::SetEnvironmentVariable: that one reads
    # `%USERPROFILE%\bin` already expanded and writes it back as fixed text, and
    # the person's other entries have to come out of here as they went in. In
    # front, so that a Blazer from before (one built with cargo, say) does not
    # answer in its place; the folder holds nothing else that could hide.
    function Add-ToUserPath {
        param([string]$Folder)
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $raw = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
            $new = if ($raw.Trim(';')) { $Folder + ';' + $raw.TrimStart(';') } else { $Folder }
            $key.SetValue('Path', $new, $kind)
        } finally {
            $key.Close()
        }
        # Writing the registry tells nobody. Clearing a variable that does not
        # exist makes .NET announce the change, so new terminals see it.
        [Environment]::SetEnvironmentVariable('BLAZER_PATH_CHANGED', $null, 'User')
    }

    # What `blazer --version` answers: its exit code, and why it failed.
    function Test-Start {
        param([string]$File)
        # Anything it says on stderr is text to read, not an error of this script.
        $ErrorActionPreference = 'Continue'
        try {
            $said = (& $File --version 2>&1 | ForEach-Object { "$_" }) -join ' '
            $code = $LASTEXITCODE
        } catch {
            return @{ Code = -1; Why = $_.Exception.Message }
        }
        # In hexadecimal, which is how Windows names these failures (0xC0000135
        # is a missing DLL) and how people look them up.
        return @{ Code = $code; Why = ("0x{0:X8} {1}" -f $code, $said).Trim() }
    }

    # The `blazer` that a PATH opens, if it is not the one just installed.
    function Find-OtherBlazer {
        param([string]$List, [string]$Target)
        foreach ($entry in ($List -split ';')) {
            $folder = [Environment]::ExpandEnvironmentVariables($entry.Trim().Trim('"'))
            if (-not $folder) { continue }
            foreach ($extension in @('.com', '.exe', '.bat', '.cmd')) {
                $file = $folder.TrimEnd('\') + '\blazer' + $extension
                if (-not [IO.File]::Exists($file)) { continue }
                if ($file -ieq $Target) { return $null }
                return $file
            }
        }
        return $null
    }

    # ---- which binary is this machine -------------------------------------

    # The value is wrong when the process is a 32-bit one on a 64-bit system, so
    # the real machine wins when Windows says what it is.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { $asset = 'blazer-windows-x86_64.exe' }
        'ARM64' { $asset = 'blazer-windows-aarch64.exe' }
        default { Fail 'there is no Blazer binary for Windows {0} yet.' `
            'todav\u00eda no hay programa de Blazer para Windows {0}.' $arch }
    }

    # ---- find the release --------------------------------------------------

    $api = if ($Version) {
        "$ApiBase/repos/$Repo/releases/tags/$Version"
    } else {
        "$ApiBase/repos/$Repo/releases/latest"
    }

    try {
        $release = Invoke-RestMethod -Uri $api -Headers $headers -ErrorAction Stop
    } catch {
        # GitHub leaves betas out of `latest`. While there is no finished
        # version, the newest beta is what there is, and it is in the plain list.
        $release = $null
        if (-not $Version) {
            try {
                $list = Invoke-RestMethod -Uri "$ApiBase/repos/$Repo/releases?per_page=1" -Headers $headers -ErrorAction Stop
                $release = $list | Where-Object { $_.tag_name } | Select-Object -First 1
            } catch { }
        }
        if (-not $release) {
            Fail 'could not read the releases of {0} at {1}. Either there is no published release yet, or there is no network.' `
                'no se pueden leer las versiones de {0} en {1}. O todav\u00eda no hay ninguna publicada, o no hay red.' $Repo, $api
        }
        Write-Say 'There is no finished version yet: installing the newest beta.' `
            'Todav\u00eda no hay versi\u00f3n terminada: se instala la beta m\u00e1s nueva.'
    }

    $tag = if ($Version) { $Version } else { $release.tag_name }
    if (-not $tag) { Fail 'the release metadata has no tag_name.' `
        'los datos de la versi\u00f3n no traen tag_name.' }

    $checksumAsset = 'SHA256SUMS'
    $binaryUrl = "$ReleaseBase/$tag/$asset"
    $checksumsUrl = "$ReleaseBase/$tag/$checksumAsset"

    # ---- download and verify -----------------------------------------------

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('blazer.install.' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null

    try {
        $downloaded = Join-Path $tmp $asset
        $manifest = Join-Path $tmp $checksumAsset

        Write-Say 'Downloading Blazer {0}...' `
            'Descargando Blazer {0}...' $tag
        try {
            Get-RemoteFile -Url $binaryUrl -Destination $downloaded
        } catch {
            Fail 'the release {0} has no {1}. {2}' `
                'la versi\u00f3n {0} no trae {1}. {2}' $tag, $asset, ($_.Exception.Message)
        }

        try {
            Get-RemoteFile -Url $checksumsUrl -Destination $manifest
        } catch {
            Fail 'the release {0} has no {1}, so I cannot check the binary and I will not install it.' `
                'la versi\u00f3n {0} no trae {1}: no se puede comprobar el programa y no se instala.' $tag, $checksumAsset
        }

        $expected = $null
        foreach ($line in Get-Content -LiteralPath $manifest) {
            $parts = $line.Trim() -split '\s+', 2
            if ($parts.Count -lt 2) { continue }
            $hash = $parts[0]
            $name = $parts[1].TrimStart('*')
            if ($name -eq $asset -and $hash.Length -eq 64 -and $hash -match '^[0-9a-fA-F]+$') {
                $expected = $hash.ToLower()
                break
            }
        }
        if (-not $expected) {
            Fail '{0} is not listed in {1}; the release does not vouch for it.' `
                '{0} no aparece en {1}: la versi\u00f3n no responde por \u00e9l.' $asset, $checksumAsset
        }

        $actual = (Get-FileHash -LiteralPath $downloaded -Algorithm SHA256).Hash.ToLower()
        if ($actual -ne $expected) {
            Fail 'sha256 mismatch for {0}: expected {1}, got {2}. Nothing was installed.' `
                'el sha256 de {0} no coincide: se esperaba {1} y ha salido {2}. No se ha instalado nada.' $asset, $expected, $actual
        }

        $size = (Get-Item -LiteralPath $downloaded).Length
        Write-Host "Blazer $tag ($size bytes, sha256 $($expected.Substring(0, 12))...)"

        # ---- install -------------------------------------------------------

        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        $target = Join-Path $InstallDir 'blazer.exe'

        # Staged inside the install folder and renamed over the target, the same
        # way install.sh does it. Beside it, not in the temporary folder, so the
        # last step is a rename inside one volume; and never over `blazer.exe`
        # directly, so a run that dies halfway (a full disk, a killed window)
        # leaves the binary that worked instead of half a program.
        $staged = Join-Path $InstallDir ('.blazer.new.' + [Guid]::NewGuid().ToString('N') + '.exe')
        try {
            Copy-Item -LiteralPath $downloaded -Destination $staged -Force -ErrorAction Stop
        } catch {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail 'I cannot write in {0}. ({1})' `
                'no se puede escribir en {0}. ({1})' $InstallDir, ($_.Exception.Message)
        }

        # What is about to become `blazer.exe` is checked again: the copy that
        # reaches the install folder is the one that has to match the release.
        $stagedHash = (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash.ToLower()
        if ($stagedHash -ne $expected) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail 'the copy in {0} is not the file I downloaded: expected {1}, got {2}. Nothing was installed.' `
                'la copia en {0} no es el fichero descargado: se esperaba {1} y ha salido {2}. No se ha instalado nada.' $InstallDir, $expected, $stagedHash
        }

        # Run once before it takes the place of the old one: a program that
        # cannot start here must not replace one that did.
        $start = Test-Start -File $staged
        if ($start.Code -ne 0) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail 'the download is right, but Blazer does not start on this machine ({0}). Nothing was installed.' `
                'la descarga es correcta, pero Blazer no arranca en este equipo ({0}). No se ha instalado nada.' ($start.Why)
        }

        # Windows refuses to replace a program that is running, and Blazer may be
        # open in another window: the rename is refused, the old binary stays
        # whole, and the person is told what to do.
        try {
            Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop
        } catch {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail 'I cannot write {0}. Close Blazer and run this again. ({1})' `
                'no se puede escribir {0}. Cierra Blazer y repite la instalaci\u00f3n. ({1})' $target, ($_.Exception.Message)
        }

        Write-Say 'Installed: {0}' `
            'Instalado: {0}' $target
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    # ---- PATH --------------------------------------------------------------

    # Two different questions: whether new terminals will find it, which is the
    # registry, and whether this one does, which is this process.
    function Get-SavedPath {
        # Machine first and user after: that is how Windows joins them.
        [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
            [Environment]::GetEnvironmentVariable('Path', 'User')
    }
    $saved = Get-SavedPath
    $inSaved = Test-PathList -List $saved -Folder $InstallDir
    $inSession = Test-PathList -List $env:Path -Folder $InstallDir

    if ($env:BLAZER_NO_MODIFY_PATH) {
        if (-not ($inSaved -or $inSession)) {
            Write-Caution '{0} is not in your PATH, so typing "blazer" will not find it yet.' `
                '{0} no est\u00e1 en el PATH, as\u00ed que todav\u00eda no basta con escribir "blazer".' $InstallDir
        }
    } else {
        if (-not $inSaved) {
            try {
                Add-ToUserPath -Folder $InstallDir
                $inSaved = $true
                Write-Say 'Added to your PATH: {0}' `
                    'A\u00f1adido al PATH: {0}' $InstallDir
            } catch {
                Write-Caution 'I could not add {0} to your PATH: add it by hand. ({1})' `
                    'no se ha podido a\u00f1adir {0} al PATH: hay que a\u00f1adirlo a mano. ({1})' $InstallDir, ($_.Exception.Message)
            }
        }
        if (-not $inSession) { $env:Path = $InstallDir + ';' + $env:Path.TrimStart(';') }
    }

    # "Type blazer" is only true if that opens this one. Somebody else's file is
    # not deleted: it is named, and the person decides.
    $other = Find-OtherBlazer -List (Get-SavedPath) -Target $target
    if (-not $other -and -not $AsFile) { $other = Find-OtherBlazer -List $env:Path -Target $target }
    if ($other) {
        Write-Caution 'there is another Blazer before this one in your PATH, and typing "blazer" opens that one: {0}' `
            'hay otro Blazer antes que este en el PATH, y al escribir "blazer" se abre ese: {0}' $other
        Write-Say 'If you do not need it, delete that file. Meanwhile, this one opens with: & "{0}"' `
            'Si no hace falta, borra ese fichero. Mientras tanto, este se abre con: & "{0}"' $target
    } elseif (-not $env:BLAZER_NO_MODIFY_PATH) {
        # As a file this is a process of its own, and the terminal that launched
        # it keeps the PATH it already had.
        if ($AsFile -and -not $inSession) {
            if ($inSaved) { Write-Say 'Open a new terminal and type: blazer' `
                'Abre otra terminal y escribe: blazer' }
        } else {
            Write-Say 'Ready. Type: blazer' 'Listo. Escribe: blazer'
        }
    }

    Write-Say 'Update later with: blazer update' `
        'Para actualizarlo m\u00e1s adelante: blazer update'
}

# Through `iex` there is no file, or it is the one of somebody else's script.
$runsAsFile = $false
if ($MyInvocation.MyCommand.Path) {
    $runsAsFile = (Split-Path -Leaf $MyInvocation.MyCommand.Path) -eq 'install.ps1'
}

if ($runsAsFile) {
    try {
        & $installBlazer $true
    } catch {
        [Console]::Error.WriteLine("install.ps1: $($_.Exception.Message)")
        exit 1
    }
} else {
    # Thrown, not `exit`: the window stays open with the message in it, and
    # `powershell -Command "irm ... | iex"` still ends with an error code.
    try {
        & $installBlazer $false
    } catch {
        throw "install.ps1: $($_.Exception.Message)"
    }
}
