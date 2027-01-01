$ErrorActionPreference = "Stop"

$Repo = if ($env:PRAN_REPO) { $env:PRAN_REPO } else { "CH-Abhinav/Pran" }
$InstallDir = if ($env:PRAN_INSTALL_DIR) { $env:PRAN_INSTALL_DIR } else { Join-Path $env:USERPROFILE ".pran\bin" }
$TmpDir = Join-Path $env:TEMP ("pran_install_" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $Archive = "pran-windows-x86_64.zip"
    $BaseUrl = "https://github.com/$Repo/releases/latest/download"
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Archive from $BaseUrl..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    Write-Host "Verifying SHA-256 checksum..."
    $ExpectedLine = (Get-Content $SumsPath | Where-Object { $_ -match "\s+$Archive$" } | Select-Object -First 1)
    if (-not $ExpectedLine) {
        throw "Checksum entry for $Archive not found in SHA256SUMS.txt"
    }
    $ExpectedHash = ($ExpectedLine -split "\s+")[0].ToLower()
    $ActualHash = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLower()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 mismatch: expected $ExpectedHash, got $ActualHash"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force
    Write-Host "Installed pran.exe and pranc.exe to $InstallDir"

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $UserPath -or ($UserPath -notlike "*$InstallDir*")) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
        Write-Host "Added $InstallDir to User PATH (restart your terminal to pick it up)."
    }
} finally {
    Remove-Item -Recurse -Force -Path $TmpDir -ErrorAction SilentlyContinue
}
