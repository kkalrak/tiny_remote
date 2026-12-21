[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Viewer','Client')][string]$Role,
    [Parameter(Mandatory)][ValidateSet('Export','Register','Remove','List')][string]$Action,
    [ipaddress]$Peer,
    [string]$Certificate
)
$ErrorActionPreference = 'Stop'
$key = "HKCU:\Software\TinyRemote\Pairing\$Role"
if ($Action -eq 'List') {
    if (Test-Path $key) { (Get-Item $key).GetValueNames() | Where-Object { $_ -ne 'Identity' } }
    return
}
if ($Action -ne 'Export') {
    if (!$Peer -or $Peer.AddressFamily -ne 'InterNetwork') { throw 'Specify -Peer with the other PC IPv4 address.' }
    $address = $Peer.ToString()
}
if ($Action -eq 'Remove') {
    if ((Test-Path $key) -and ((Get-Item $key).GetValueNames() -contains $address)) {
        Remove-ItemProperty -LiteralPath $key -Name $address
    }
    Write-Output "Removed $address for future transfers. Cancel any active transfer separately."
    return
}
if (!(Test-Path $key)) { New-Item -Path $key -Force | Out-Null }
$id = (Get-Item $key).GetValue('Identity')
if (!$id) {
    $local = New-SelfSignedCertificate -Subject "CN=TinyRemote-$Role-$([guid]::NewGuid())" -Type Custom -KeyAlgorithm RSA -KeyLength 3072 -KeyExportPolicy NonExportable -KeyUsage DigitalSignature,KeyEncipherment -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.1,1.3.6.1.5.5.7.3.2' -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(3)
    $id = $local.Thumbprint
    New-ItemProperty -Path $key -Name Identity -Value $id -PropertyType String | Out-Null
}
$local = Get-Item -LiteralPath "Cert:\CurrentUser\My\$id"
if (!$local.HasPrivateKey -or $local.NotAfter -le (Get-Date)) { throw 'Local identity is missing or expired.' }
if ($Action -eq 'Export') {
    if (!$Certificate) { $Certificate = Join-Path $PSScriptRoot "$Role.cer" }
    Export-Certificate -Cert $local -FilePath $Certificate -Type CERT | Out-Null
    Get-FileHash -LiteralPath $Certificate | Format-List Path,Hash
    return
}
if (!$Certificate) { throw 'Specify the public .cer file from the other PC.' }
$raw = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Certificate).Path)
if ([Security.Cryptography.X509Certificates.X509Certificate2]::GetCertContentType($raw) -ne 'Cert') { throw 'Expected a public certificate.' }
$remote = [Security.Cryptography.X509Certificates.X509Certificate2]::new($raw)
$other = if ($Role -eq 'Viewer') { 'Client' } else { 'Viewer' }
if ($remote.Subject -notlike "CN=TinyRemote-$other-*" -or $remote.NotAfter -le (Get-Date) -or $remote.NotBefore -gt (Get-Date)) { throw 'Wrong role or expired certificate.' }
Write-Host "Trust $address to send and receive clipboard data and files, including agent requests."
Write-Host "Verify this SHA256 on the other PC: $((Get-FileHash -LiteralPath $Certificate).Hash)"
if ((Read-Host 'Type PAIR to register') -cne 'PAIR') { throw 'Registration cancelled.' }
New-ItemProperty -Path $key -Name $address -Value $remote.RawData -PropertyType Binary -Force | Out-Null
Write-Output "Registered $address for $Role"
