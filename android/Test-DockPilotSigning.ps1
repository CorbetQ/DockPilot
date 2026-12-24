# Offline test on Windows PowerShell. No network, clipboard, user files or GitHub credentials.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$oldPath = $env:PATH
$oldLocal = $env:LOCALAPPDATA
$env:LOCALAPPDATA = $root
$env:PATH = $root
[void][IO.Directory]::CreateDirectory($root)
$fixture = @{}
$fixture.pass = [Guid]::NewGuid().ToString() + [Guid]::NewGuid().ToString()
$fixture.copied = $null
function Read-Host([string]$Prompt, [switch]$AsSecureString) {
    if ($AsSecureString) { return ConvertTo-SecureString $fixture.pass -AsPlainText -Force }
    if ($Prompt -like '*COPIER*') { return 'COPIER' }
    return ''
}
function Set-Clipboard([string]$Value) {
    $fixture.copied = $Value
    if ($Value) {
        $raw = [Convert]::FromBase64String($Value)
        $probe = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
            $raw, [string]::Empty, [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::EphemeralKeySet)
        try {
            if (-not $probe.HasPrivateKey) { throw 'Private key missing' }
            $hash = [Security.Cryptography.SHA256]::Create()
            $fixture.seen = [BitConverter]::ToString($hash.ComputeHash($probe.RawData)).Replace('-', '').ToLowerInvariant()
            $hash.Dispose()
        } finally {
            $probe.Dispose()
            [Array]::Clear($raw, 0, $raw.Length)
        }
    }
}
function Get-Clipboard([switch]$Raw) { return $fixture.copied }
try {
    $backup = Join-Path $root 'DockPilot-Signing/DockPilot-Android.p12'
    foreach ($attempt in 1..2) {
        $fixture.seen = $null
        & (Join-Path $PSScriptRoot 'Install-DockPilotSigning.ps1') *> $null
        if ($fixture.copied -or -not $fixture.seen) { throw 'Invalid transfer' }
        if ($attempt -eq 1) {
            $fingerprint = $fixture.seen
            $digest = (Get-FileHash $backup).Hash
        } elseif ($fixture.seen -ne $fingerprint -or (Get-FileHash $backup).Hash -ne $digest) {
            throw 'The second run changed the signing key'
        }
    }
    Write-Host 'Signing backup and restore verified.'
} finally {
    $env:PATH = $oldPath
    $env:LOCALAPPDATA = $oldLocal
    [IO.Directory]::Delete($root, $true)
}
