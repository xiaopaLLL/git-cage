param([string]$Installer)
$ErrorActionPreference = 'Stop'
$env:PSModulePath = Join-Path $PSHOME 'Modules'
$env:CAGE_INSTALL_DIR = Join-Path $PWD 'with spaces'
$Tools = Join-Path $PWD 'tools'
$env:Path = "$Tools;$env:CAGE_INSTALL_DIR;$env:SystemRoot\System32;$env:SystemRoot"
$Destination = Join-Path $env:CAGE_INSTALL_DIR 'cage.exe'
$Other = Join-Path $Tools 'cage.exe'
$FixtureZip = Join-Path $PWD 'release.zip'
$Checksum = "$FixtureZip.sha256"
New-Item -ItemType Directory -Path package | Out-Null
Copy-Item -LiteralPath 'tools\cargo.exe' -Destination 'package\cage.exe'
Compress-Archive -LiteralPath 'package\cage.exe' -DestinationPath $FixtureZip
(Get-FileHash -LiteralPath $FixtureZip).Hash | Set-Content -LiteralPath $Checksum -Encoding ascii

function Invoke-WebRequest([switch]$UseBasicParsing, [string]$Uri, [string]$OutFile) {
    Add-Content -LiteralPath 'urls' -Value $Uri
    if ($Uri.EndsWith('.sha256')) {
        Copy-Item -LiteralPath $Checksum -Destination $OutFile
    } elseif ($Uri.EndsWith('.zip')) {
        Copy-Item -LiteralPath $FixtureZip -Destination $OutFile
    } else {
        throw "Unexpected URL $Uri"
    }
}

function Assert-RejectedInstall([string]$Expected) {
    try {
        & $Installer
    } catch {
        if ($_.Exception.Message -notmatch $Expected) { throw }
        return
    }
    throw "Expected rejection matching $Expected"
}

& $Installer
if (-not (Select-String -LiteralPath urls -Pattern '/releases/latest/download/')) { throw 'Wrong default URL' }
if ((& $Destination --version) -ne 'cage 0.2.0') { throw 'Wrong release' }
$env:CAGE_VERSION = 'v0.2.0'
& $Installer
if (-not (Select-String -LiteralPath urls -Pattern '/releases/download/v0.2.0/')) { throw 'Wrong pinned URL' }
$env:CAGE_VERSION = 'v0.3.1'
Assert-RejectedInstall 'Expected'
$env:CAGE_CHANNEL = 'main'
Assert-RejectedInstall 'cannot be combined'
$env:CAGE_VERSION = $null
& $Installer
if ((& $Destination --version) -ne $env:TEST_VERSION) { throw 'Main install failed' }
$env:CAGE_CHANNEL = $null
Assert-RejectedInstall 'CAGE_ALLOW_DOWNGRADE'
if ((& $Destination --version) -ne $env:TEST_VERSION) { throw 'Downgrade replaced executable' }
Copy-Item -LiteralPath $Destination -Destination $Other
$env:CAGE_ALLOW_DOWNGRADE = '1'
$Warnings = & $Installer 3>&1
if ("$Warnings" -notmatch 'higher PATH priority') { throw "Missing PATH warning $Warnings" }
$env:CAGE_ALLOW_DOWNGRADE = $null
Assert-RejectedInstall 'CAGE_ALLOW_DOWNGRADE'
if ((& $Destination --version) -ne 'cage 0.2.0') { throw 'Explicit downgrade failed' }
if ((& $Other --version) -ne $env:TEST_VERSION) { throw 'Changed another installation' }
'invalid' | Set-Content -LiteralPath $Checksum
Assert-RejectedInstall 'checksum mismatch'
if ((& $Destination --version) -ne 'cage 0.2.0') { throw 'Checksum failure changed binary' }
