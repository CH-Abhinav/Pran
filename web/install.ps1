$ErrorActionPreference = "Stop"

$Repo = if ($env:PRAN_REPO) { $env:PRAN_REPO } else { "CH-Abhinav/Pran" }
$PranHome = if ($env:PRAN_HOME) { $env:PRAN_HOME } else { Join-Path $env:LOCALAPPDATA "Pran" }
$BinDir = Join-Path $PranHome "bin"
$TmpDir = Join-Path $env:TEMP ("pran_install_" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    if ($env:PRAN_VERSION) {
        $Tag = $env:PRAN_VERSION
    } else {
        $Latest = Invoke-RestMethod -UseBasicParsing -Uri "https://api.github.com/repos/$Repo/releases/latest"
        $Tag = $Latest.tag_name
    }
    if (-not $Tag) {
        throw "Could not resolve latest Pran release tag from GitHub."
    }

    $Archive = "pran-$Tag-x86_64-windows.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Installing Pran $Tag (x86_64-windows) into $PranHome..."
    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    Write-Host "Verifying SHA-256 checksum..."
    $ExpectedLine = (Get-Content $SumsPath | Where-Object { $_ -match "\s+$([regex]::Escape($Archive))$" } | Select-Object -First 1)
    if (-not $ExpectedLine) {
        throw "Checksum entry for $Archive not found in SHA256SUMS.txt"
    }
    $ExpectedHash = ($ExpectedLine -split "\s+")[0].ToLower()
    $ActualHash = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLower()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 mismatch: expected $ExpectedHash, got $ActualHash"
    }

    New-Item -ItemType Directory -Force -Path $PranHome | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $PranHome -Force

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $PathEntries = if ($UserPath) { $UserPath -split ";" | Where-Object { $_ -ne "" } } else { @() }
    if ($PathEntries -notcontains $BinDir) {
        $NewPath = if ($PathEntries.Count -gt 0) { ($PathEntries + $BinDir) -join ";" } else { $BinDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $BinDir to your User PATH (restart your terminal to pick it up)."
    }

    Write-Host ""
    Write-Host "SUCCESS: Pran $Tag installed to $PranHome"
    Write-Host "  Binaries: $BinDir\pran.exe, $BinDir\pranc.exe"
    Write-Host "  Runtime:  $PranHome\lib\pran_rt_*.dll / .lib"
    Write-Host "Verify with: pran --version"
} finally {
    Remove-Item -Recurse -Force -Path $TmpDir -ErrorAction SilentlyContinue
}
