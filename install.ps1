$ErrorActionPreference = "Stop"

$Repo = "xiaopaLLL/git-cage"
$Target = "x86_64-pc-windows-msvc"
$Archive = "cage-$Target.zip"
$Checksum = "$Archive.sha256"

if ($env:CAGE_INSTALL_DIR) {
    $InstallDir = $env:CAGE_INSTALL_DIR
} else {
    $InstallDir = Join-Path $env:LOCALAPPDATA "git-cage\bin"
}

if ($env:CAGE_VERSION) {
    $Version = $env:CAGE_VERSION.TrimStart("v")
    $BaseUrl = "https://github.com/$Repo/releases/download/v$Version"
} else {
    $BaseUrl = "https://github.com/$Repo/releases/latest/download"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("git-cage-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $ChecksumPath = Join-Path $TmpDir $Checksum
    $ExtractDir = Join-Path $TmpDir "extract"

    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Checksum" -OutFile $ChecksumPath

    $ExpectedHash = ((Get-Content -Path $ChecksumPath -Raw).Trim() -split "\s+")[0].ToLowerInvariant()
    if (-not $ExpectedHash -or $ExpectedHash.Length -ne 64) {
        throw "Invalid SHA-256 checksum file: $ChecksumPath"
    }

    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 checksum mismatch for ${Archive}: expected $ExpectedHash, got $ActualHash"
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
    $ExtractedExe = Join-Path $ExtractDir "cage.exe"
    if (-not (Test-Path -Path $ExtractedExe -PathType Leaf)) {
        throw "Archive did not contain cage.exe"
    }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item -Path $ExtractedExe -Destination (Join-Path $InstallDir "cage.exe") -Force
    Write-Host "Installed cage.exe to $InstallDir\cage.exe"

    $NormalizedInstall = $InstallDir.TrimEnd("\")
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $UserEntries = @()
    if ($UserPath) {
        $UserEntries = @($UserPath -split ";" | Where-Object { $_ -and $_.Trim() })
    }
    if (-not ($UserEntries | Where-Object { $_.Trim().TrimEnd("\") -ieq $NormalizedInstall })) {
        $NewUserPath = ($UserEntries + $InstallDir) -join ";"
        [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
        Write-Host "Added $InstallDir to your User PATH."
    }

    $SessionEntries = @()
    if ($env:Path) {
        $SessionEntries = @($env:Path -split ";" | Where-Object { $_ -and $_.Trim() })
    }
    if (-not ($SessionEntries | Where-Object { $_.Trim().TrimEnd("\") -ieq $NormalizedInstall })) {
        $env:Path = ($SessionEntries + $InstallDir) -join ";"
    }

    Write-Host ""
    Write-Host "Next step: run 'cage doctor' to check installed tools and sandbox support."
    Write-Host "Note: on Windows (Process Tree Only tier), non-interactive agent adapters require"
    Write-Host "sandbox.allow_unsafe_auto_approve = true in .cage.toml or --unsafe-auto-approve."
}
finally {
    if (Test-Path -Path $TmpDir) {
        Remove-Item -Path $TmpDir -Recurse -Force
    }
}
