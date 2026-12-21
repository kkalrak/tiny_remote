[CmdletBinding()]
param([string]$FFmpegPath, [string]$MediaMTXPath)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'target\smoke'
& "$root\Build-Portable.ps1" -OutputDirectory $out -ReplaceSettings -FFmpegPath $FFmpegPath -MediaMTXPath $MediaMTXPath
$dir = Join-Path $out 'viewer'
$csv = Join-Path $out 'clients.csv'
@('Name,IP','Test A,127.0.0.1','Test B,127.0.0.2') | Set-Content -LiteralPath $csv -Encoding UTF8
& "$dir\New-ViewerShortcuts.ps1" -CsvPath $csv -OutputDirectory $out -MaxWidth 640
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut("$out\Test B.lnk")
if ($shortcut.TargetPath -ne "$dir\tr_viewer.exe" -or $shortcut.Arguments -ne '--client-ip 127.0.0.2 --max-width 640') {
    throw 'Shortcut mismatch'
}
Write-Host 'PASS CSV shortcut target and arguments'
$tests = Join-Path $out 'PortableTests.exe'
& "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /codepage:65001 /warnaserror+ /target:exe /main:PortableTests "/out:$tests" /reference:System.Windows.Forms.dll /reference:System.Drawing.dll "$root\NetworkClient.cs" "$root\Transfer.cs" "$root\SignedTransfer.cs" "$root\TransferWindow.cs" "$PSScriptRoot\PortableTests.cs"
if ($LASTEXITCODE) { throw 'Portable test build failed' }
& $tests
if ($LASTEXITCODE) { throw 'Portable tests failed' }
