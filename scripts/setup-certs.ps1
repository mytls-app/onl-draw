$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectRoot = Split-Path -Parent $ScriptDir
$CertsDir = Join-Path $ProjectRoot "certs"

if (-not (Get-Command mkcert -ErrorAction SilentlyContinue)) {
    Write-Error "mkcert not found in PATH. Install it via: winget install FiloSottile.mkcert  (or choco install mkcert)"
    exit 1
}

New-Item -ItemType Directory -Force -Path $CertsDir | Out-Null

# Collect non-loopback active IPv4 addresses for SAN entries
$LanIps = Get-NetIPAddress -AddressFamily IPv4 |
    Where-Object {
        $_.IPAddress -notlike "127.*" -and
        $_.IPAddress -notlike "169.254.*" -and
        $_.PrefixOrigin -ne "WellKnown"
    } |
    Select-Object -ExpandProperty IPAddress -Unique

$HostList = @("localhost", "127.0.0.1", "::1")
if ($LanIps) {
    $HostList += $LanIps
}

Write-Host "Installing local mkcert root CA on this PC..." -ForegroundColor Cyan
mkcert -install

$CertFile = Join-Path $CertsDir "cert.pem"
$KeyFile  = Join-Path $CertsDir "key.pem"

Write-Host "Generating TLS certificate for: $($HostList -join ', ')" -ForegroundColor Cyan
& mkcert -cert-file $CertFile -key-file $KeyFile @HostList

$CaRoot = (mkcert -CAROOT).Trim()
$RootCaPem = Join-Path $CaRoot "rootCA.pem"

Write-Host ""
Write-Host "Done! Certificates saved to:" -ForegroundColor Green
Write-Host "  Cert: $CertFile"
Write-Host "  Key : $KeyFile"
Write-Host ""
Write-Host "Copy this root CA certificate to your Android tablet and install it as a CA certificate:" -ForegroundColor Yellow
Write-Host "  $RootCaPem"
Write-Host "  (Tip: rename a copy to rootCA.crt if Android's installer prefers .crt)"
