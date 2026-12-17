# Block outbound Internet for gallery.exe via Windows Firewall.
# Run elevated (Administrator). Connectors remain networked.
#
#   .\scripts\isolate-gallery-windows.ps1 -GalleryExe "C:\Tools\GalleryLite\gallery.exe"
#   .\scripts\isolate-gallery-windows.ps1 -GalleryExe "…\gallery.exe" -Remove

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $GalleryExe,

    [switch] $Remove
)

$ErrorActionPreference = "Stop"
$ruleName = "Gallery Lite — block gallery.exe outbound"

if (-not (Test-Path -LiteralPath $GalleryExe)) {
    throw "gallery.exe not found: $GalleryExe"
}

$full = (Resolve-Path -LiteralPath $GalleryExe).Path

$existing = Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue
if ($Remove) {
    if ($existing) {
        Remove-NetFirewallRule -DisplayName $ruleName
        Write-Host "Removed firewall rule: $ruleName"
    } else {
        Write-Host "No rule named '$ruleName' to remove."
    }
    return
}

if ($existing) {
    Remove-NetFirewallRule -DisplayName $ruleName
}

New-NetFirewallRule `
    -DisplayName $ruleName `
    -Direction Outbound `
    -Action Block `
    -Program $full `
    -Enabled True `
    -Profile Any `
    | Out-Null

Write-Host "Created outbound block for: $full"
Write-Host "Allow gallery-connector.exe separately (no block rule)."
Write-Host "See packaging/network-isolation.md"
