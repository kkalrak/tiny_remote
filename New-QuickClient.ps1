[CmdletBinding()]
param(
    [Parameter(Mandatory)][ipaddress]$ViewerIP,
    [Parameter(Mandatory)][ipaddress]$ClientIP,
    [string]$ClientDirectory,
    [switch]$ResetApproval
)
$ErrorActionPreference = 'Stop'
if ($ClientIP.AddressFamily -ne 'InterNetwork' -or $ViewerIP.AddressFamily -ne 'InterNetwork') {
    throw 'Use IPv4 addresses.'
}
$reg = "HKCU:\Software\TinyRemote\SignedTransfers\Viewer\$ClientIP"
if ($ResetApproval) {
    if (Test-Path $reg) { Remove-ItemProperty -LiteralPath $reg -Name ClientKey -ErrorAction SilentlyContinue }
    return
}
if (!$ClientDirectory) { $ClientDirectory = Join-Path $PSScriptRoot 'dist\client' }
$root = Split-Path -Parent (Resolve-Path -LiteralPath $ClientDirectory).Path
$stage = Join-Path $root "client-$ClientIP"
[void][IO.Directory]::CreateDirectory($stage)
$files = @('TinyRemoteClient.exe','ffmpeg.exe','FFmpeg-LICENSE.txt','NETWORK.md')
foreach ($item in $files) {
    Copy-Item -LiteralPath (Join-Path $ClientDirectory $item) -Destination $stage
}
Set-Content -LiteralPath "$stage\main-pc.txt" -Encoding Ascii -Value $ViewerIP.ToString()
$name = 'TinyRemote-Transfers-v1-Viewer'
$key = if ([Security.Cryptography.CngKey]::Exists($name)) {
    [Security.Cryptography.CngKey]::Open($name)
} else {
    [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256,$name)
}
try {
    [IO.File]::WriteAllBytes("$stage\viewer-$ViewerIP.pub",$key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
} finally { $key.Dispose() }
$files += 'main-pc.txt',"viewer-$ViewerIP.pub"
$zip = Join-Path $root "TinyRemote-client-$ClientIP.zip"
Compress-Archive -LiteralPath ($files | ForEach-Object { Join-Path $stage $_ }) -DestinationPath $zip -CompressionLevel Fastest -Force
if (!(Test-Path $reg)) { New-Item -Path $reg -Force | Out-Null }
Write-Output $zip
