# Build and install pac on Windows.
$ErrorActionPreference = 'Stop'
cargo build --release

$dest = Join-Path $env:LOCALAPPDATA 'pac\bin'
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item (Join-Path 'target' 'release' 'pac.exe') (Join-Path $dest 'pac.exe') -Force

Write-Host "Installed $dest\pac.exe"
Write-Host "Add $dest to your PATH, then run 'pac setup'."
