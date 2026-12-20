# Offline integrity and smoke verification for a Moonwater air-gapped bundle.
# Zero network dependencies. Exits 0 on full pass, non-zero immediately on failure.

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$BundleDir = Split-Path -Parent $MyInvocation.MyCommand.Path
Push-Location $BundleDir
$TempDir = $null

try {
    $SumsPath = Join-Path $BundleDir "SHA256SUMS.txt"
    if (-not (Test-Path -LiteralPath $SumsPath -PathType Leaf)) {
        throw "FAIL: SHA256SUMS.txt not found in $BundleDir"
    }

    # 1. Verify SHA-256 checksums via Get-FileHash.
    $ChecksumCount = 0
    $LineNo = 0
    $RootResolved = (Resolve-Path -LiteralPath $BundleDir).Path.TrimEnd([System.IO.Path]::DirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
    foreach ($RawLine in [System.IO.File]::ReadAllLines($SumsPath, [System.Text.UTF8Encoding]::new($false))) {
        $LineNo += 1
        $Line = $RawLine.Trim()
        if ($Line -eq "" -or $Line.StartsWith("#")) {
            continue
        }
        if ($Line -notmatch "^([0-9a-fA-F]{64})\s+\*?(.+)$") {
            throw "FAIL: SHA256SUMS.txt line $LineNo is malformed: $RawLine"
        }
        $ExpectedHash = $Matches[1].ToLowerInvariant()
        $RelPath = $Matches[2].Trim()
        if ($RelPath.StartsWith("./")) {
            $RelPath = $RelPath.Substring(2)
        }
        if ([System.IO.Path]::IsPathRooted($RelPath) -or ($RelPath -split '[\\/]' -contains "..")) {
            throw "FAIL: SHA256SUMS.txt line $LineNo contains unsafe path: $RelPath"
        }
        $NativeRel = $RelPath -replace '/', [System.IO.Path]::DirectorySeparatorChar
        $TargetPath = Join-Path $BundleDir $NativeRel
        if (-not (Test-Path -LiteralPath $TargetPath -PathType Leaf)) {
            throw "FAIL: checksummed file missing: $RelPath"
        }
        $ResolvedTarget = (Resolve-Path -LiteralPath $TargetPath).Path
        if (-not $ResolvedTarget.StartsWith($RootResolved, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "FAIL: checksummed path escapes bundle root: $RelPath"
        }
        $ActualHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $ResolvedTarget).Hash.ToLowerInvariant()
        if ($ActualHash -ne $ExpectedHash) {
            throw "FAIL: SHA-256 mismatch for $RelPath (expected $ExpectedHash, got $ActualHash)"
        }
        $ChecksumCount += 1
    }
    if ($ChecksumCount -eq 0) {
        throw "FAIL: SHA256SUMS.txt contained no checksum entries"
    }

    # 2. Verify bundled CLI binary and provenance receipt round-trip.
    $BinPath = Join-Path $BundleDir (Join-Path "bin" "moonwater.exe")
    if (-not (Test-Path -LiteralPath $BinPath -PathType Leaf)) {
        throw "FAIL: bin\moonwater.exe is missing"
    }

    $ListJson = (& $BinPath list --json | Out-String)
    if ($LASTEXITCODE -ne 0) {
        throw "FAIL: moonwater.exe list --json exited with code $LASTEXITCODE"
    }
    if ($ListJson -notmatch "moonwater\.seq-stats") {
        throw "FAIL: moonwater.exe list --json did not include moonwater.seq-stats"
    }

    $TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("moonwater-verify-" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $TempDir | Out-Null

    $Utf8NoBom = [System.Text.UTF8Encoding]::new($false)
    $SampleFa = Join-Path $TempDir "sample.fa"
    $ConfigJson = Join-Path $TempDir "config.json"
    $StatsOut = Join-Path $TempDir "stats.json"
    $ReceiptJson = Join-Path $TempDir "stats.receipt.json"

    [System.IO.File]::WriteAllText($SampleFa, ">s1`nACGTACGT`n", $Utf8NoBom)
    [System.IO.File]::WriteAllText($ConfigJson, '{"format":"fasta"}', $Utf8NoBom)

    & $BinPath run moonwater.seq-stats --config-file $ConfigJson --input $SampleFa --output $StatsOut --receipt $ReceiptJson | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "FAIL: moonwater.exe run moonwater.seq-stats exited with code $LASTEXITCODE"
    }

    $StatsText = [System.IO.File]::ReadAllText($StatsOut, $Utf8NoBom)
    if ($StatsText -notmatch '"recordCount":1' -or $StatsText -notmatch '"totalBases":8') {
        throw "FAIL: unexpected seq-stats output: $StatsText"
    }

    $VerifyJson = (& $BinPath verify-receipt $ReceiptJson --input $SampleFa --output $StatsOut --json | Out-String)
    if ($LASTEXITCODE -ne 0) {
        throw "FAIL: moonwater.exe verify-receipt exited with code $LASTEXITCODE"
    }
    if ($VerifyJson -notmatch '"verified":true') {
        throw "FAIL: verify-receipt did not report verified=true: $VerifyJson"
    }

    # 3. Verify bundled offline catalog snapshot exists and parses cleanly.
    $SnapshotPath = Join-Path $BundleDir (Join-Path "web" (Join-Path "catalog" "snapshot.json"))
    if (-not (Test-Path -LiteralPath $SnapshotPath -PathType Leaf)) {
        throw "FAIL: web\catalog\snapshot.json not found"
    }

    $Snapshot = [System.IO.File]::ReadAllText($SnapshotPath, $Utf8NoBom) | ConvertFrom-Json
    if (-not ($Snapshot.tools -is [System.Array]) -or $Snapshot.tools.Count -eq 0) {
        throw "FAIL: catalog snapshot.json has no tools list"
    }
    $ToolCount = $Snapshot.tools.Count

    Write-Output "PASS: Moonwater offline bundle verified successfully."
    Write-Output "  - SHA-256 checksums verified: $ChecksumCount files"
    Write-Output "  - CLI smoke test: list --json, seq-stats, verify-receipt round-trip OK"
    Write-Output "  - Offline catalog snapshot: $ToolCount tools parsed cleanly"
}
finally {
    if ($null -ne $TempDir -and (Test-Path -LiteralPath $TempDir)) {
        Remove-Item -LiteralPath $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
