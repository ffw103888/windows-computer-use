<#
.SYNOPSIS
Installs the HKCU Chrome & Edge Native Messaging host manifest for win-cu-nm-shim.exe (zero admin required).
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$ShimExePath,
    [string[]]$AllowedOrigins = @(
        "chrome-extension://wincu-chrome-extension-id-placeholder/",
        "chrome-extension://wincu-edge-extension-id-placeholder/"
    )
)

$ErrorActionPreference = "Stop"
$hostName = "com.wincu.rs.bridge"
$manifestDir = Join-Path $env:LOCALAPPDATA "win-cu-rs\native-messaging"
New-Item -ItemType Directory -Force -Path $manifestDir | Out-Null
$manifestPath = Join-Path $manifestDir "$hostName.json"

$manifest = [ordered]@{
    name            = $hostName
    description     = "win-cu-rs stateless Native Messaging shim (isolated from win-cu-mcp.exe Job Object)"
    path            = (Resolve-Path $ShimExePath).Path
    type            = "stdio"
    allowed_origins = $AllowedOrigins
}
$manifest | ConvertTo-Json -Depth 4 | Set-Content -Path $manifestPath -Encoding UTF8

# Register under HKCU for BOTH Google Chrome and Microsoft Edge (no Administrator required).
$regPaths = @(
    "HKCU:\Software\Google\Chrome\NativeMessagingHosts\$hostName",
    "HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\$hostName"
)
foreach ($rp in $regPaths) {
    New-Item -Path $rp -Force | Out-Null
    Set-ItemProperty -Path $rp -Name "(Default)" -Value $manifestPath
}

Write-Host "[win-cu-rs] Installed Native Messaging manifest at $manifestPath for Chrome & Edge (HKCU)."
