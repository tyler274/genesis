[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [switch]$SkipBuild,
    [switch]$SkipMsi,
    [switch]$SkipNsis
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Resolve-Path (Join-Path $ScriptDir "..\..")
$OutDir = Join-Path $RepoRoot "target\packages"
$WebDir = Join-Path $RepoRoot "crates\genesis-web\dist"
$BinDir = Join-Path $RepoRoot "target\$Target\release"

$CargoToml = Get-Content -Raw (Join-Path $RepoRoot "Cargo.toml")
if ($CargoToml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Failed to parse workspace version from Cargo.toml"
}

if (-not $SkipBuild) {
    Write-Host "==> Building Windows release binaries ($Target)"
    Push-Location $RepoRoot
    try {
        cargo build --release --locked --target $Target `
            -p genesis-cli `
            -p genesis-server `
            -p genesis-devices
    } finally {
        Pop-Location
    }
}

$ExpectedBins = @(
    "genesis-db.exe",
    "genesis-convert.exe",
    "genesis-audiobook.exe",
    "genesis-server.exe",
    "genesis-migrate.exe"
)
foreach ($bin in $ExpectedBins) {
    $binPath = Join-Path $BinDir $bin
    if (-not (Test-Path $binPath)) {
        throw "Missing expected Windows binary: $binPath"
    }
}

if (-not (Test-Path (Join-Path $WebDir "index.html"))) {
    throw "Missing genesis-web dist at $WebDir"
}

$Forbidden = Get-ChildItem -Path $WebDir -Recurse -File -Include *.epub,*.mobi,*.azw,*.azw3,*.pdf,*.m4b
if ($Forbidden) {
    throw "Forbidden book/audiobook files found in web dist: $($Forbidden.FullName -join ', ')"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

if (-not $SkipMsi) {
    if (Get-Command wix -ErrorAction SilentlyContinue) {
        $MsiOut = Join-Path $OutDir "genesis-$Version-x64.msi"
        Write-Host "==> Building MSI installer: $MsiOut"
        wix build (Join-Path $ScriptDir "genesis.wxs") `
            -arch x64 `
            -bindpath "bin=$BinDir" `
            -bindpath "web=$WebDir" `
            -o $MsiOut
        (Get-FileHash -Algorithm SHA256 $MsiOut).Hash.ToLower() + "  " + (Split-Path -Leaf $MsiOut) |
            Set-Content -Encoding ASCII "$MsiOut.sha256"
    } else {
        Write-Warning "WiX v4 CLI ('wix') not found on PATH; skipping MSI build."
    }
}

if (-not $SkipNsis) {
    if (Get-Command makensis -ErrorAction SilentlyContinue) {
        $ExeOut = Join-Path $OutDir "genesis-$Version-x64-setup.exe"
        Write-Host "==> Building NSIS installer: $ExeOut"
        makensis "/DVERSION=$Version" "/DBIN_DIR=$BinDir" "/DWEB_DIR=$WebDir" "/DOUT_FILE=$ExeOut" `
            (Join-Path $ScriptDir "genesis.nsi")
        (Get-FileHash -Algorithm SHA256 $ExeOut).Hash.ToLower() + "  " + (Split-Path -Leaf $ExeOut) |
            Set-Content -Encoding ASCII "$ExeOut.sha256"
    } else {
        Write-Warning "NSIS ('makensis') not found on PATH; skipping EXE installer build."
    }
}

Write-Host "==> Windows packaging complete in $OutDir"
