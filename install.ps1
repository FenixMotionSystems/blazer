#Requires -Version 5.1
<#
.SYNOPSIS
    Installs the Blazer terminal UI on Windows.

.DESCRIPTION
    Downloads the newest published release, checks it against the SHA256SUMS
    that the release ships, puts blazer.exe in %LOCALAPPDATA%\Programs\Blazer
    and adds that folder to the user's PATH. No administrator rights, no package
    manager, no other file outside that folder and a temporary directory.

    It runs in two ways, and both have to work: piped into `iex`, inside the
    person's own session, and as a file. That is why nothing here calls `exit`
    unless it is running as a file: inside `iex`, `exit` closes the window.

    The asset names used here are the same ones `blazer update` asks for
    (crates/blazer-client/src/update.rs) and the same ones the release workflow
    uploads; a test in that file keeps the three lists equal.

    Environment variables, all optional: BLAZER_REPO (owner/name), BLAZER_VERSION
    (tag, e.g. v0.1.0), BLAZER_INSTALL_DIR, BLAZER_NO_MODIFY_PATH (any value:
    leave PATH alone), BLAZER_API_BASE and BLAZER_RELEASE_BASE (the last two for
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

    function Write-Say { param([string]$Message) Write-Host $Message }
    function Fail { param([string]$Message) throw $Message }

    if (-not $Repo) { $Repo = $env:BLAZER_UPDATE_REPO }
    if (-not $Repo) { $Repo = 'FenixMotionSystems/blazer' }
    if (-not $ApiBase) { $ApiBase = 'https://api.github.com' }
    if (-not $ReleaseBase) { $ReleaseBase = "https://github.com/$Repo/releases/download" }
    if (-not $InstallDir) {
        if (-not $env:LOCALAPPDATA) {
            Fail 'LOCALAPPDATA is not set, so I do not know where to install.'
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
            throw "I could not download $Url ($($_.Exception.Message))"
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
    # the person's other entries have to come out of here as they went in.
    function Add-ToUserPath {
        param([string]$Folder)
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $raw = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
            $new = if ($raw.Trim(';')) { $raw.TrimEnd(';') + ';' + $Folder } else { $Folder }
            $key.SetValue('Path', $new, $kind)
        } finally {
            $key.Close()
        }
        # Writing the registry tells nobody. Clearing a variable that does not
        # exist makes .NET announce the change, so new terminals see it.
        [Environment]::SetEnvironmentVariable('BLAZER_PATH_CHANGED', $null, 'User')
    }

    # ---- which binary is this machine -------------------------------------

    # The value is wrong when the process is a 32-bit one on a 64-bit system, so
    # the real machine wins when Windows says what it is.
    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { $asset = 'blazer-windows-x86_64.exe' }
        'ARM64' { $asset = 'blazer-windows-aarch64.exe' }
        default { Fail "there is no Blazer binary for Windows $arch yet." }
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
            Fail @"
I could not read the releases of $Repo at $api.
  Either there is no published release yet, or there is no network.
"@
        }
        Write-Say 'There is no finished version yet: installing the newest beta.'
    }

    $tag = if ($Version) { $Version } else { $release.tag_name }
    if (-not $tag) { Fail 'the release metadata has no tag_name.' }

    $checksumAsset = 'SHA256SUMS'
    $binaryUrl = "$ReleaseBase/$tag/$asset"
    $checksumsUrl = "$ReleaseBase/$tag/$checksumAsset"

    # ---- download and verify -----------------------------------------------

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('blazer.install.' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null

    try {
        $downloaded = Join-Path $tmp $asset
        $manifest = Join-Path $tmp $checksumAsset

        Write-Say "Downloading Blazer $tag..."
        try {
            Get-RemoteFile -Url $binaryUrl -Destination $downloaded
        } catch {
            Fail "the release $tag has no $asset ($($_.Exception.Message))"
        }

        try {
            Get-RemoteFile -Url $checksumsUrl -Destination $manifest
        } catch {
            Fail "the release $tag has no $checksumAsset, so I cannot check the binary and I will not install it."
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
            Fail "$asset is not listed in $checksumAsset; the release does not vouch for it."
        }

        $actual = (Get-FileHash -LiteralPath $downloaded -Algorithm SHA256).Hash.ToLower()
        if ($actual -ne $expected) {
            Fail "sha256 mismatch for $asset`: expected $expected, got $actual. Nothing was installed."
        }

        $size = (Get-Item -LiteralPath $downloaded).Length
        Write-Say "Blazer $tag ($size bytes, sha256 $($expected.Substring(0, 12))...)"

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
            Fail "I cannot write in $InstallDir. ($($_.Exception.Message))"
        }

        # What is about to become `blazer.exe` is checked again: the copy that
        # reaches the install folder is the one that has to match the release.
        $stagedHash = (Get-FileHash -LiteralPath $staged -Algorithm SHA256).Hash.ToLower()
        if ($stagedHash -ne $expected) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail "the copy in $InstallDir is not the file I downloaded: expected $expected, got $stagedHash. Nothing was installed."
        }

        # Windows refuses to replace a program that is running, and Blazer may be
        # open in another window: the rename is refused, the old binary stays
        # whole, and the person is told what to do.
        try {
            Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop
        } catch {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
            Fail "I cannot write $target. Close Blazer and run this again. ($($_.Exception.Message))"
        }

        Write-Say "Installed: $target"
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    # ---- PATH --------------------------------------------------------------

    # Two different questions: whether new terminals will find it, which is the
    # registry, and whether this one does, which is this process.
    $saved = [Environment]::GetEnvironmentVariable('Path', 'User') + ';' +
        [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $inSaved = Test-PathList -List $saved -Folder $InstallDir
    $inSession = Test-PathList -List $env:Path -Folder $InstallDir

    if ($env:BLAZER_NO_MODIFY_PATH) {
        if (-not ($inSaved -or $inSession)) {
            Write-Warning "$InstallDir is not in your PATH, so typing 'blazer' will not find it yet."
        }
    } else {
        if (-not $inSaved) {
            try {
                Add-ToUserPath -Folder $InstallDir
                $inSaved = $true
                Write-Say "Added to your PATH: $InstallDir"
            } catch {
                Write-Warning "I could not add $InstallDir to your PATH: add it by hand. ($($_.Exception.Message))"
            }
        }
        if (-not $inSession) { $env:Path = $env:Path.TrimEnd(';') + ';' + $InstallDir }

        # As a file this is a process of its own, and the terminal that launched
        # it keeps the PATH it already had.
        if ($AsFile -and -not $inSession) {
            if ($inSaved) { Write-Say 'Open a new terminal and type: blazer' }
        } else {
            Write-Say 'Ready. Type: blazer'
        }
    }

    Write-Say 'Update later with: blazer update'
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
