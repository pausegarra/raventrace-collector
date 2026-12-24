$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
cargo build --locked --release --target-dir target
if ($LASTEXITCODE) { throw 'Windows build failed' }
$binary = 'target\release\raventrace-collector.exe'
$version = (& $binary --version).Split(' ')[1]
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
$compiler = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $compiler)) { $compiler = (Get-Command ISCC.exe).Source }
New-Item -ItemType Directory -Force target\dist | Out-Null
& $compiler "/DCollectorVersion=$version" packaging\windows\collector.iss
if ($LASTEXITCODE) { throw 'Windows installer build failed' }
Copy-Item $binary target\dist\raventrace-collector-windows-x64.exe -Force
