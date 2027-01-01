# blip Windows installer
# Usage:
#   irm https://github.com/picogeeks/blip/releases/latest/download/install.ps1 | iex
#
# Environment overrides:
#   $env:BLIP_VERSION         latest (default) or a release tag such as v0.10.0
#   $env:BLIP_INSTALL_DIR     install directory (default: $env:LOCALAPPDATA\Programs\blip)
#   $env:BLIP_NO_MODIFY_PATH  set to 1/true/yes/on to skip modifying User PATH

$ErrorActionPreference = 'Stop'

# Ensure TLS 1.2+ is enabled on Windows PowerShell 5.1.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Repo = 'picogeeks/blip'
$Asset = 'blip-windows-x86_64.exe'
$Version = if ($env:BLIP_VERSION) { $env:BLIP_VERSION.Trim() } else { 'latest' }
$LocalAppData = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $HOME 'AppData\Local' }
$InstallDir = if ($env:BLIP_INSTALL_DIR) {
    $env:BLIP_INSTALL_DIR.Trim()
} else {
    Join-Path $LocalAppData 'Programs\blip'
}
$NoModifyPath = ([string]$env:BLIP_NO_MODIFY_PATH).Trim() -match '^(1|true|yes|on)$'

if ([string]::IsNullOrWhiteSpace($InstallDir) -or $InstallDir -match '[\x00-\x1F\x7F;]') {
    throw "BLIP_INSTALL_DIR must be a valid path without control characters or ';'."
}
if ($Version -ne 'latest' -and $Version -notmatch '^v[0-9][0-9A-Za-z._+-]*$') {
    throw "BLIP_VERSION must be 'latest' or a valid release tag such as v0.10.0 (got '$Version')."
}

$BaseUrl = if ($Version -eq 'latest') {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$AssetUrl = "$BaseUrl/$Asset"
$SumsUrl = "$BaseUrl/SHA256SUMS"

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("blip-install-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $TmpDir | Out-Null

try {
    $TmpBin = Join-Path $TmpDir $Asset
    $TmpSums = Join-Path $TmpDir 'SHA256SUMS'

    Write-Host "Downloading $Asset ($Version)..."
    Invoke-WebRequest -Uri $AssetUrl -OutFile $TmpBin -UseBasicParsing
    Invoke-WebRequest -Uri $SumsUrl -OutFile $TmpSums -UseBasicParsing

    $Expected = $null
    foreach ($Line in Get-Content -LiteralPath $TmpSums) {
        $Parts = $Line.Trim() -split '\s+'
        if ($Parts.Length -ge 2 -and $Parts[1].TrimStart('*') -eq $Asset) {
            $Expected = $Parts[0].ToLowerInvariant()
            break
        }
    }
    if (-not $Expected) {
        throw "Could not find checksum for $Asset in SHA256SUMS."
    }
    if ($Expected -notmatch '^[0-9a-f]{64}$') {
        throw "Malformed SHA256 checksum in SHA256SUMS for $Asset."
    }

    $Actual = (Get-FileHash -LiteralPath $TmpBin -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA256 checksum mismatch for $Asset (expected $Expected, got $Actual)."
    }

    $PrevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $VerOut = & $TmpBin --version 2>&1
    $VerExit = $LASTEXITCODE
    $ErrorActionPreference = $PrevEap
    if ($VerExit -ne 0) {
        throw "Downloaded $Asset failed verification: $VerOut"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $Dest = Join-Path $InstallDir 'blip.exe'
    $OldDest = Join-Path $InstallDir 'blip.exe.old'

    if (Test-Path -LiteralPath $OldDest) {
        Remove-Item -LiteralPath $OldDest -Force -ErrorAction SilentlyContinue
    }

    try {
        Move-Item -LiteralPath $TmpBin -Destination $Dest -Force
    }
    catch {
        # If blip.exe is currently running, Windows allows renaming it before placing the new binary.
        if (Test-Path -LiteralPath $Dest) {
            Move-Item -LiteralPath $Dest -Destination $OldDest -Force
            Move-Item -LiteralPath $TmpBin -Destination $Dest -Force
        }
        else {
            throw
        }
    }

    if (-not $NoModifyPath) {
        $InstallDirNorm = $InstallDir.TrimEnd('\', '/')
        $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $PathEntries = @(if ($UserPath) { $UserPath -split ';' | Where-Object { $_ } })
        $AlreadyOnPath = $PathEntries | Where-Object { $_.TrimEnd('\', '/') -ieq $InstallDirNorm }
        if (-not $AlreadyOnPath) {
            $NewPath = (@($PathEntries) + $InstallDirNorm) -join ';'
            [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
            Write-Host "Added $InstallDirNorm to your User PATH (open a new terminal to use blip everywhere)."
        }
        $SessionEntries = @(if ($env:Path) { $env:Path -split ';' | Where-Object { $_ } })
        $AlreadyInSession = $SessionEntries | Where-Object { $_.TrimEnd('\', '/') -ieq $InstallDirNorm }
        if (-not $AlreadyInSession) {
            $env:Path = (@($SessionEntries) + $InstallDirNorm) -join ';'
        }
    }

    Write-Host "Installed $VerOut to $Dest"
    Write-Host "Tip: enable tab completion in your PowerShell profile (`$PROFILE):"
    Write-Host "  blip --completions powershell | Out-String | Invoke-Expression"
}
finally {
    if (Test-Path -LiteralPath $TmpDir) {
        Remove-Item -LiteralPath $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
