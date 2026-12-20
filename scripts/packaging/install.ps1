# Zero-telemetry, fail-closed SHA-256-verifying installer for the Moonwater CLI (Windows x86_64).
#
# Usage:
#   .\install.ps1 [-Version <vX.Y.Z|X.Y.Z|latest>] [-InstallDir <DIR>]
#                 [-Repo <OWNER/REPO>] [-BaseUrl <URL_OR_FILE_URI>] [-SkipSmoke]
#
# Example:
#   irm https://github.com/gmAnthony/Moonwater/releases/latest/download/install.ps1 | iex
#
# Zero external dependencies (built-in PowerShell commands only).

[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = $(if ($env:MOONWATER_INSTALL_DIR) { $env:MOONWATER_INSTALL_DIR } else { Join-Path $HOME ".moonwater\bin" }),
    [string]$Repo = "gmAnthony/Moonwater",
    [string]$BaseUrl = "",
    [switch]$SkipSmoke
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # Ignore on runtimes where TLS 1.2+ is managed automatically.
}

function Fetch-Asset {
    param(
        [Parameter(Mandatory = $true)][string]$SourceBase,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$Destination
    )
    $TrimmedBase = $SourceBase.TrimEnd("/")
    if ($TrimmedBase -like "file://*") {
        $Uri = [System.Uri]::new("$TrimmedBase/$Name")
        $LocalPath = $Uri.LocalPath
        if (-not (Test-Path -LiteralPath $LocalPath -PathType Leaf)) {
            throw "error: local release asset not found: $LocalPath"
        }
        Copy-Item -LiteralPath $LocalPath -Destination $Destination -Force
        return
    }
    $Url = "$TrimmedBase/$Name"
    $InvokeParams = @{
        Uri     = $Url
        OutFile = $Destination
    }
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        $InvokeParams["UseBasicParsing"] = $true
    }
    Invoke-WebRequest @InvokeParams
}

if ($Repo -notmatch "^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$") {
    throw "error: invalid -Repo '$Repo': expected owner/name"
}
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    throw "error: -InstallDir cannot be empty"
}

$Target = "x86_64-pc-windows-msvc"
$ResolvedVersion = ""
$DownloadBase = ""

if (-not [string]::IsNullOrWhiteSpace($BaseUrl)) {
    if ($Version -eq "latest") {
        throw "error: -Version latest cannot be used with -BaseUrl; pass an explicit -Version (e.g. -Version 1.4.0)"
    }
    $ResolvedVersion = $Version -replace '^v', ''
    $DownloadBase = $BaseUrl.TrimEnd("/")
} elseif ($Version -eq "latest") {
    $DownloadBase = "https://github.com/$Repo/releases/latest/download"
} else {
    $ResolvedVersion = $Version -replace '^v', ''
    $DownloadBase = "https://github.com/$Repo/releases/download/v$ResolvedVersion"
}

if ($Version -ne "latest") {
    if ($ResolvedVersion -notmatch "^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$") {
        throw "error: invalid -Version '$Version': expected semver (e.g. 1.4.0 or v1.4.0) or 'latest'"
    }
}

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("moonwater-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

try {
    $SumsPath = Join-Path $TempDir "SHA256SUMS.txt"
    Fetch-Asset -SourceBase $DownloadBase -Name "SHA256SUMS.txt" -Destination $SumsPath

    $Archive = ""
    $ExpectedSha = ""
    $LatestPattern = "^moonwater-([0-9]+\.[0-9]+\.[0-9]+(?:[.-][0-9A-Za-z.-]+)?)-$Target\.zip$"

    foreach ($RawLine in [System.IO.File]::ReadAllLines($SumsPath, [System.Text.UTF8Encoding]::new($false))) {
        $Line = $RawLine.Trim()
        if ($Line -eq "" -or $Line.StartsWith("#")) {
            continue
        }
        if ($Line -notmatch "^([0-9a-fA-F]+)\s+\*?(.+)$") {
            continue
        }
        $Digest = $Matches[1].ToLowerInvariant()
        $Name = $Matches[2].Trim()
        if ($Name.StartsWith("./")) {
            $Name = $Name.Substring(2)
        }
        if ($Version -eq "latest") {
            if ($Name -match $LatestPattern) {
                if ($Digest -notmatch "^[0-9a-f]{64}$") {
                    throw "error: invalid SHA-256 digest for $Name"
                }
                if ($Archive -ne "" -and ($Archive -ne $Name -or $ExpectedSha -ne $Digest)) {
                    throw "error: multiple matching archives for $Target in SHA256SUMS.txt"
                }
                $ResolvedVersion = $Matches[1]
                $Archive = $Name
                $ExpectedSha = $Digest
            }
        } else {
            $Want = "moonwater-$ResolvedVersion-$Target.zip"
            if ($Name -eq $Want) {
                if ($Digest -notmatch "^[0-9a-f]{64}$") {
                    throw "error: invalid SHA-256 digest for $Want"
                }
                if ($ExpectedSha -ne "" -and $ExpectedSha -ne $Digest) {
                    throw "error: conflicting SHA-256 digests for $Want in SHA256SUMS.txt"
                }
                $Archive = $Want
                $ExpectedSha = $Digest
            }
        }
    }

    if ($Archive -eq "" -or $ExpectedSha -eq "") {
        throw "error: could not find a valid 64-hex SHA-256 entry for $Target in SHA256SUMS.txt"
    }

    $ArchivePath = Join-Path $TempDir $Archive
    Fetch-Asset -SourceBase $DownloadBase -Name $Archive -Destination $ArchivePath

    $ActualSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $ArchivePath).Hash.ToLowerInvariant()
    if ($ActualSha -ne $ExpectedSha) {
        throw "error: SHA-256 checksum mismatch for $Archive (expected $ExpectedSha, got $ActualSha). Refusing to extract."
    }

    $ExtractDir = Join-Path $TempDir "extract"
    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $ExtractDir -Force

    $ExtractedBin = Join-Path $ExtractDir (Join-Path "moonwater-$ResolvedVersion-$Target" "moonwater.exe")
    if (-not (Test-Path -LiteralPath $ExtractedBin -PathType Leaf)) {
        $FlatBin = Join-Path $ExtractDir "moonwater.exe"
        if (Test-Path -LiteralPath $FlatBin -PathType Leaf) {
            $ExtractedBin = $FlatBin
        } else {
            throw "error: extracted archive $Archive did not contain moonwater.exe"
        }
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $DestBin = Join-Path $InstallDir "moonwater.exe"
    $StageBin = Join-Path $InstallDir (".moonwater-" + [System.Guid]::NewGuid().ToString("N") + ".tmp")
    Copy-Item -LiteralPath $ExtractedBin -Destination $StageBin -Force
    Move-Item -LiteralPath $StageBin -Destination $DestBin -Force

    if (-not $SkipSmoke) {
        & $DestBin list | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "error: post-install smoke check failed: $DestBin list exited with code $LASTEXITCODE"
        }
    }

    Write-Output "Installed moonwater v$ResolvedVersion ($Target) to $DestBin"
    Write-Output "Verified SHA-256: $ActualSha"
    $PathEntries = ($env:PATH -split ';') | ForEach-Object { $_.TrimEnd('\') }
    $NormalizedInstall = $InstallDir.TrimEnd('\')
    if ($PathEntries -notcontains $NormalizedInstall) {
        Write-Output "Add $InstallDir to your PATH to run 'moonwater' directly:"
        Write-Output "  `$env:PATH = `"$InstallDir;`$env:PATH`""
    }
}
finally {
    if (Test-Path -LiteralPath $TempDir) {
        Remove-Item -LiteralPath $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
