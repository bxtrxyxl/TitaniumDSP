# One-time elevated setup so FL Studio can see CLAP plugins and bundle-sync can update them without admin.
# FL Studio scans only the system-wide CLAP folder: C:\Program Files\Common Files\CLAP
# Run once in an elevated PowerShell (Run as Administrator):
#   pwsh -File scripts/setup-clap-dir.ps1
param(
    [string]$User = "$env:USERDOMAIN\$env:USERNAME",
    [string]$ClapDir = (Join-Path $env:CommonProgramFiles 'CLAP')
)

$ErrorActionPreference = 'Stop'
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "This script must be run as Administrator (one time only)."
}

New-Item -ItemType Directory -Force -Path $ClapDir | Out-Null
# Grant the current user Modify on the folder so future atomic updates need no elevation.
icacls $ClapDir /grant "${User}:(OI)(CI)M" /T /C | Out-Null
Write-Host "CLAP folder ready: $ClapDir"
Write-Host "User $User can now run: bundle-sync  (no admin required)."
