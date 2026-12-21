[CmdletBinding()]
param(
    [string]$OutputDirectory,
    [string]$ListenIP = '127.0.0.1',
    [string[]]$MainPC,
    [string]$FFmpegPath,
    [string]$MediaMTXPath,
    [switch]$ReplaceSettings,
    [switch]$Zip
)
$ErrorActionPreference = 'Stop'
if (!$OutputDirectory) { $OutputDirectory = Join-Path $PSScriptRoot 'dist' }

function Resolve-PortableTool([string]$Path, [string]$Name, [string]$Fallback) {
    if (!$Path -and $Fallback -and (Test-Path -LiteralPath $Fallback -PathType Leaf)) { $Path = $Fallback }
    if (!$Path) { $Path = (Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source }
    if (!$Path -or !(Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Cannot find $Name. Install it on PATH or pass the executable path to Build-Portable.ps1."
    }
    (Get-Item -LiteralPath $Path).FullName
}

function Copy-PortableLicense([string]$Exe, [string]$Dest, [string]$Name) {
    $dir = Split-Path -Parent $Exe
    $candidates = @((Join-Path $dir "$Name-LICENSE.txt"), (Join-Path $dir 'LICENSE'), (Join-Path $dir 'LICENSE.txt'))
    if ((Split-Path -Leaf $dir) -eq 'bin') {
        $candidates += Join-Path (Split-Path -Parent $dir) 'LICENSE'
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            Copy-Item -LiteralPath $candidate -Destination (Join-Path $Dest "$Name-LICENSE.txt")
            return
        }
    }
    Write-Warning "No license file found beside $Name. Check the supplied distribution."
}

function Write-PortableSettings([string]$Path, [string[]]$Lines) {
    if ((Test-Path -LiteralPath $Path) -and !$ReplaceSettings) {
        Write-Host "Keeping existing $Path (use -ReplaceSettings to regenerate)"
        return
    }
    [IO.File]::WriteAllLines($Path, $Lines, [Text.UTF8Encoding]::new($false))
}

$ip = [Net.IPAddress]::Parse($ListenIP)
if ($ip.AddressFamily -ne 'InterNetwork' -or $ip.ToString() -ne $ListenIP) { throw 'ListenIP must be an IPv4 address.' }
if (!$MainPC) { $MainPC = @(if ($ListenIP -eq '0.0.0.0') { '127.0.0.1' } else { $ListenIP }) }
foreach ($name in $MainPC) {
    if ([Uri]::CheckHostName($name) -eq 'Unknown' -or $name -eq '0.0.0.0') { throw "Invalid MainPC address: $name" }
}
$ffmpeg = Resolve-PortableTool $FFmpegPath 'ffmpeg.exe'
$media = Resolve-PortableTool $MediaMTXPath 'mediamtx.exe' (Join-Path $PSScriptRoot 'target\mediamtx\mediamtx.exe')
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (!(Test-Path -LiteralPath $csc -PathType Leaf)) { throw 'The 64-bit .NET Framework C# compiler is required.' }
$root = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$viewer = Join-Path $root 'viewer'
$client = Join-Path $root 'client'
$build = Join-Path $PSScriptRoot 'target\portable'
Push-Location -LiteralPath $PSScriptRoot
try {
    cargo build --locked --release --bin viewer --bin tr_agent --target-dir $build
    if ($LASTEXITCODE) { throw 'Rust viewer build failed' }
    & $csc /nologo /codepage:65001 /warnaserror+ /optimize+ /target:winexe "/out:$build\TinyRemoteClient.exe" /reference:System.Windows.Forms.dll /reference:System.Drawing.dll NetworkClient.cs Transfer.cs SignedTransfer.cs TransferWindow.cs
    if ($LASTEXITCODE) { throw 'C# client build failed' }

    & $csc /nologo /codepage:65001 /warnaserror+ /optimize+ /define:TRANSFER_HOST /target:winexe "/out:$build\tr_transfer.exe" /reference:System.Windows.Forms.dll /reference:System.Drawing.dll Transfer.cs SignedTransfer.cs TransferWindow.cs
    if ($LASTEXITCODE) { throw 'Transfer helper build failed' }

    foreach ($folder in @($viewer, $client)) {
        [void][IO.Directory]::CreateDirectory($folder)
        Copy-Item -LiteralPath $ffmpeg -Destination (Join-Path $folder 'ffmpeg.exe')
        Copy-PortableLicense $ffmpeg $folder 'FFmpeg'
        Copy-Item -LiteralPath 'NETWORK.md' -Destination $folder
        Copy-Item -LiteralPath 'Pair-Transfer.ps1' -Destination $folder
    }
    Copy-Item -LiteralPath "$build\release\viewer.exe" -Destination (Join-Path $viewer 'tr_viewer.exe')
    Copy-Item -LiteralPath "$build\tr_transfer.exe" -Destination $viewer
    Copy-Item -LiteralPath "$build\release\tr_agent.exe" -Destination $viewer
    Copy-Item -LiteralPath $media -Destination (Join-Path $viewer 'mediamtx.exe')
    Copy-PortableLicense $media $viewer 'MediaMTX'
    Copy-Item -LiteralPath 'New-ViewerShortcuts.ps1','New-QuickClient.ps1' -Destination $viewer
    Copy-Item -LiteralPath "$build\TinyRemoteClient.exe" -Destination $client
    Write-PortableSettings (Join-Path $viewer 'mediamtx.yml') (Get-Content -LiteralPath 'mediamtx.yml' -Encoding UTF8)
    Write-PortableSettings (Join-Path $viewer 'listen-ip.txt') @($ListenIP)
    Write-PortableSettings (Join-Path $client 'main-pc.txt') $MainPC
    if ($Zip) {
        $common = @('ffmpeg.exe','NETWORK.md','FFmpeg-LICENSE.txt','Pair-Transfer.ps1')
        $files = @{
            viewer = $common + @('tr_viewer.exe','tr_transfer.exe','tr_agent.exe','mediamtx.exe','MediaMTX-LICENSE.txt','New-ViewerShortcuts.ps1','New-QuickClient.ps1','mediamtx.yml','listen-ip.txt')
            client = $common + @('TinyRemoteClient.exe','main-pc.txt')
        }
        foreach ($part in @('viewer','client')) {
            $paths = @($files[$part] | ForEach-Object { Join-Path (Join-Path $root $part) $_ } |
                Where-Object { Test-Path -LiteralPath $_ -PathType Leaf })
            Compress-Archive -LiteralPath $paths -DestinationPath (Join-Path $root "TinyRemote-$part.zip") -Force
        }
    }
    Write-Host "Portable build ready in $root"
} finally {
    Pop-Location
}
