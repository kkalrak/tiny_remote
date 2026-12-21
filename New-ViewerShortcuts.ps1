param(
    [Parameter(Mandatory=$true)][string]$CsvPath,
    [string]$OutputDirectory,
    [ValidateRange(320,8192)][int]$MaxWidth
)
$ErrorActionPreference = 'Stop'
if (!$OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot 'shortcuts' }
$viewer = Join-Path $PSScriptRoot 'tr_viewer.exe'
if (!(Test-Path -LiteralPath $viewer -PathType Leaf)) { throw 'Place this script beside tr_viewer.exe.' }
$rows = @(Import-Csv -LiteralPath $CsvPath -Encoding UTF8)
if (!$rows.Count) { throw 'Expected a CSV with Name,IP columns and at least one client.' }
$names = @{}
foreach ($row in $rows) {
    $name = [string]$row.Name
    $ip = [Net.IPAddress]::Parse($row.IP)
    if ($ip.AddressFamily -ne 'InterNetwork' -or $ip.ToString() -ne $row.IP) { throw "Invalid IPv4: $($row.IP)" }
    if (!$name.Trim() -or $name -match '^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(\.|$)' -or $name.IndexOfAny([IO.Path]::GetInvalidFileNameChars()) -ge 0 -or $names.ContainsKey($name)) { throw "Invalid or duplicate shortcut name: $name" }
    $names[$name] = $true
}
$folder = [IO.Directory]::CreateDirectory($OutputDirectory)
$shell = New-Object -ComObject WScript.Shell
foreach ($row in $rows) {
    $shortcut = $shell.CreateShortcut((Join-Path $folder.FullName ($row.Name + '.lnk')))
    $shortcut.TargetPath = $viewer
    $shortcut.Arguments = '--client-ip ' + $row.IP
    if ($MaxWidth) { $shortcut.Arguments += ' --max-width ' + $MaxWidth }
    $shortcut.WorkingDirectory = $PSScriptRoot
    $shortcut.Save()
}
