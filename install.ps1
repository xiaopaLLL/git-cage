& {
    $ErrorActionPreference = "Stop"
    $Repo = "xiaopaLLL/git-cage"
    $Archive = "cage-x86_64-pc-windows-msvc.zip"
    $Channel = if ($env:CAGE_CHANNEL) { $env:CAGE_CHANNEL } else { "release" }
    $InstallDir = if ($env:CAGE_INSTALL_DIR) {
        $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($env:CAGE_INSTALL_DIR)
    } else {
        Join-Path $env:LOCALAPPDATA "git-cage\bin"
    }
    $Destination = Join-Path $InstallDir "cage.exe"

    function Get-CageVersion([string]$File) {
        $Line = & $File --version
        if ($LASTEXITCODE -ne 0 -or "$Line" -cnotmatch '^cage ([0-9]+\.[0-9]+\.[0-9]+)$') {
            throw "Cannot determine cage version at $File"
        }
        return [version]$Matches[1]
    }

    function Test-CageDowngrade([string]$File, [version]$Incoming) {
        if (-not (Test-Path -LiteralPath $File -PathType Leaf)) { return }
        try {
            $Previous = Get-CageVersion $File
        } catch {
            Write-Warning "Cannot identify the version at $File"
            return
        }
        if ($Previous -gt $Incoming) {
            Write-Warning "Downgrade from $Previous ($File) to $Incoming"
            if ($env:CAGE_ALLOW_DOWNGRADE -ne "1") {
                throw "Use CAGE_CHANNEL=main or set CAGE_ALLOW_DOWNGRADE=1 to allow this downgrade"
            }
        }
    }

    function Add-CagePath([string]$Scope) {
        $CurrentPath = [Environment]::GetEnvironmentVariable("Path", $Scope)
        $Entries = @($CurrentPath -split ";" | Where-Object { $_ -and $_.Trim() })
        if (-not ($Entries | Where-Object { $_.Trim().TrimEnd("\") -ieq $InstallDir.TrimEnd("\") })) {
            [Environment]::SetEnvironmentVariable("Path", (($Entries + $InstallDir) -join ";"), $Scope)
            Write-Host "Added $InstallDir to $Scope PATH."
        }
    }

    $TmpDir = Join-Path ([IO.Path]::GetTempPath()) ("git-cage-install-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $TmpDir | Out-Null
    $Staged = $null
    try {
        if ($Channel -eq "main") {
            if ($env:CAGE_VERSION) { throw "CAGE_VERSION cannot be combined with CAGE_CHANNEL=main" }
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
                throw "CAGE_CHANNEL=main requires Cargo and Rust 1.89+"
            }
            Write-Host "Building git-cage from main with Cargo..."
            & cargo install --git "https://github.com/$Repo" --branch main --locked --root $TmpDir --bin cage git-cage
            if ($LASTEXITCODE -ne 0) { throw "Cargo installation failed" }
            $Candidate = Join-Path $TmpDir "bin\cage.exe"
        } elseif ($Channel -eq "release") {
            $BaseUrl = "https://github.com/$Repo/releases/latest/download"
            if ($env:CAGE_VERSION) {
                if ($env:CAGE_VERSION -cnotmatch '^v?([0-9]+\.[0-9]+\.[0-9]+)$') {
                    throw "Expected CAGE_VERSION=vX.Y.Z or X.Y.Z"
                }
                $Requested = $Matches[1]
                $BaseUrl = "https://github.com/$Repo/releases/download/v$Requested"
            }
            $ArchivePath = Join-Path $TmpDir $Archive
            $ChecksumPath = "$ArchivePath.sha256"
            $ExtractDir = Join-Path $TmpDir "extract"
            Write-Host "Downloading $Archive from $BaseUrl"
            Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
            Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive.sha256" -OutFile $ChecksumPath
            $Expected = ((Get-Content -LiteralPath $ChecksumPath -Raw).Trim() -split "\s+")[0]
            if ($Expected -notmatch '^[a-f0-9]{64}$' -or
                (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash -ne $Expected) {
                throw "SHA-256 checksum mismatch for $Archive"
            }
            Expand-Archive -LiteralPath $ArchivePath -DestinationPath $ExtractDir
            $Candidate = Join-Path $ExtractDir "cage.exe"
        } else {
            throw "CAGE_CHANNEL must be release or main"
        }

        $Incoming = Get-CageVersion $Candidate
        if ($env:CAGE_VERSION -and $Incoming.ToString() -ne $Requested) {
            throw "Expected $Requested, got $Incoming"
        }
        Test-CageDowngrade $Destination $Incoming
        $Active = Get-Command cage -ErrorAction SilentlyContinue
        if ($Active -and $Active.CommandType -eq 'Application' -and $Active.Path -ne $Destination) {
            Test-CageDowngrade $Active.Path $Incoming
        }
        [IO.Directory]::CreateDirectory($InstallDir) | Out-Null
        $Staged = Join-Path $InstallDir ([IO.Path]::GetRandomFileName())
        [IO.File]::Copy($Candidate, $Staged)
        if ([IO.File]::Exists($Destination)) {
            [IO.File]::Replace($Staged, $Destination, [System.Management.Automation.Language.NullString]::Value)
        } else {
            [IO.File]::Move($Staged, $Destination)
        }
        Write-Host "Installed cage $Incoming at $Destination"
        if ($env:CAGE_NO_MODIFY_PATH -ne "1") {
            Add-CagePath "User"
            Add-CagePath "Process"
        }
        $Active = Get-Command cage -ErrorAction SilentlyContinue
        if (-not $Active) {
            Write-Warning "$InstallDir is not on PATH."
        } elseif ($Active.CommandType -ne 'Application') {
            Write-Warning "A PowerShell $($Active.CommandType) shadows cage.exe."
        } else {
            Write-Host "Active cage $(Get-CageVersion $Active.Path) at $($Active.Path)"
            if ($Active.Path -ne $Destination) {
                Write-Warning "Another cage has higher PATH priority. Put $InstallDir first or choose CAGE_INSTALL_DIR."
            }
        }
        Write-Host "Next step: run 'cage doctor' to check installed tools and sandbox support."
        Write-Host "Windows provides process-tree isolation only. Agents require --unsafe-auto-approve or explicit opt-in in .cage.toml."
    } finally {
        if ($Staged -and [IO.File]::Exists($Staged)) { [IO.File]::Delete($Staged) }
        Remove-Item -LiteralPath $TmpDir -Recurse -Force
    }
}
