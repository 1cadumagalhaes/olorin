# Install olorin (olor) on Windows from GitHub releases.
#
#   irm https://cadumagalhaes.dev/olorin/install.ps1 | iex
#   .\install.ps1 -Version v0.2.0 -InstallDir C:\tools\bin
#
# Windows PowerShell 5.1 and PowerShell 7. Downloads
# olor-<tag>-x86_64-pc-windows-msvc.zip plus SHA256SUMS.txt, refuses to install
# unless the digest matches, then runs "olor migrate" (idempotent; a no-op
# without a state file) unless -NoMigrate / OLOR_NO_MIGRATE=1 is set.
#
# Every setting can come from a parameter or from the matching environment
# variable, so the irm | iex form works without arguments.

param(
    [string]$Version = $(if ($env:OLOR_VERSION) { $env:OLOR_VERSION.Trim() } else { 'latest' }),
    [string]$InstallDir = $(if ($env:OLOR_INSTALL_DIR) { $env:OLOR_INSTALL_DIR } else { '' }),
    [switch]$NoMigrate,
    [string]$Repo = $(if ($env:OLOR_REPO) { $env:OLOR_REPO.Trim() } else { '1cadumagalhaes/olorin' }),
    [string]$GitHubUrl = $(if ($env:OLOR_GITHUB_URL) { $env:OLOR_GITHUB_URL.Trim() } else { 'https://github.com' })
)

$ErrorActionPreference = 'Stop'

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # PowerShell 7 and .NET Core negotiate TLS themselves.
}

function Get-OlorArch {
    if ($env:PROCESSOR_ARCHITEW6432) { return $env:PROCESSOR_ARCHITEW6432 }
    if ($env:PROCESSOR_ARCHITECTURE) { return $env:PROCESSOR_ARCHITECTURE }
    try {
        return [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    } catch {
        return 'unknown'
    }
}

function Get-OlorRedirectLocation([string]$Url) {
    $request = [System.Net.HttpWebRequest]::Create($Url)
    $request.Method = 'HEAD'
    $request.AllowAutoRedirect = $false
    $request.UserAgent = 'olor-install'
    $request.Timeout = 30000
    $response = $null
    try {
        $response = $request.GetResponse()
    } catch [System.Net.WebException] {
        if (-not $_.Exception.Response) { throw }
        $response = $_.Exception.Response
    }
    try {
        return $response.Headers['Location']
    } finally {
        if ($response) { $response.Close() }
    }
}

$arch = Get-OlorArch
if ($arch -notin @('AMD64', 'x64', 'X64')) {
    throw "olor ships Windows x86_64 binaries only; this machine reports $arch"
}

$Repo = $Repo.Trim()
if ($Repo -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$') {
    throw "invalid Repo '$Repo' (expected owner/name)"
}

$GitHubUrl = $GitHubUrl.TrimEnd('/')
if (-not $GitHubUrl) { throw 'invalid GitHubUrl: empty' }

$Version = $Version.Trim()
if (-not $Version) { throw 'invalid version: empty' }

if (-not $InstallDir) {
    if ($env:LOCALAPPDATA) {
        $InstallDir = Join-Path $env:LOCALAPPDATA 'olorin\bin'
    } else {
        $InstallDir = Join-Path $HOME '.local\bin'
    }
}

$target = 'x86_64-pc-windows-msvc'

if ($Version -eq 'latest') {
    $latestUrl = "$GitHubUrl/$Repo/releases/latest"
    $location = Get-OlorRedirectLocation $latestUrl
    $tag = $null
    if ($location -and ($location -match '/releases/tag/([^/?#]+)')) {
        $tag = $Matches[1]
    }
    if (-not $tag) {
        throw "no published release found for $Repo ($latestUrl did not redirect to a release tag).`nInstall from source instead:`n  cargo install --git $GitHubUrl/$Repo.git --locked"
    }
    $Version = $tag
}

if (-not $Version.StartsWith('v')) { $Version = 'v' + $Version }
if ($Version.Contains('..') -or ($Version -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$')) {
    throw "invalid version: $Version (expected vX.Y.Z)"
}

$archive = "olor-$Version-$target.zip"
$releaseUrl = "$GitHubUrl/$Repo/releases/download/$Version"
$dest = Join-Path $InstallDir 'olor.exe'
$stage = Join-Path $InstallDir ('.olor.tmp.' + $PID + '.exe')
$backup = Join-Path $InstallDir ('.olor.bak.' + $PID + '.exe')
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('olor-install-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp -Force | Out-Null

try {
    $zip = Join-Path $tmp $archive
    $sums = Join-Path $tmp 'SHA256SUMS.txt'
    Invoke-WebRequest -Uri "$releaseUrl/$archive" -OutFile $zip -UseBasicParsing
    Invoke-WebRequest -Uri "$releaseUrl/SHA256SUMS.txt" -OutFile $sums -UseBasicParsing

    $expected = $null
    foreach ($line in [System.IO.File]::ReadAllLines($sums)) {
        if ($line -match '^([0-9a-fA-F]{64})[ \t]+\*?(.+?)\s*$') {
            if ($Matches[2] -eq $archive) {
                $expected = $Matches[1].ToLowerInvariant()
            }
        }
    }
    if (-not $expected) {
        throw "SHA256SUMS.txt has no entry for $archive; refusing to install"
    }

    $actual = (Get-FileHash -Algorithm SHA256 -Path $zip).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch for ${archive}: expected $expected, got $actual. Nothing was installed."
    }

    $extract = Join-Path $tmp 'extract'
    Expand-Archive -Path $zip -DestinationPath $extract -Force
    $exe = Join-Path (Join-Path $extract "olor-$Version-$target") 'olor.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "$archive does not contain olor-$Version-$target\olor.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -LiteralPath $exe -Destination $stage -Force
    # Replace on the same volume: File.Replace keeps the old binary until the
    # new one is in place, so an interrupted install never leaves a half-written
    # olor.exe behind.
    if (Test-Path -LiteralPath $dest -PathType Leaf) {
        [System.IO.File]::Replace($stage, $dest, $backup, $true)
        Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
    } else {
        Move-Item -LiteralPath $stage -Destination $dest -Force
    }

    $skipMigrate = $NoMigrate.IsPresent -or ($env:OLOR_NO_MIGRATE -eq '1')
    if (-not $skipMigrate) {
        & $dest migrate
        if ($LASTEXITCODE -ne 0) {
            throw "installed olor at $dest but 'olor migrate' failed (exit $LASTEXITCODE)"
        }
    }

    Write-Host "Installed olor to $dest"
    & $dest --version
    if ($LASTEXITCODE -ne 0) {
        throw "installed olor at $dest but 'olor --version' failed (exit $LASTEXITCODE)"
    }

    $pathEntries = @()
    if ($env:PATH) {
        $pathEntries = $env:PATH.Split(';') | ForEach-Object { $_.TrimEnd('\') }
    }
    if ($pathEntries -notcontains $InstallDir.TrimEnd('\')) {
        # Read and write only the User Path: copying $env:PATH into it would
        # duplicate Machine entries in the user hive.
        $quotedDir = $InstallDir.Replace("'", "''")
        Write-Host "Add $InstallDir to your PATH to run olor from any directory, for example:"
        Write-Host "  `$u = [Environment]::GetEnvironmentVariable('Path','User'); [Environment]::SetEnvironmentVariable('Path', (@(`$u -split ';' | Where-Object { `$_ }) + '$quotedDir' | Select-Object -Unique) -join ';', 'User')"
    }
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }
}
