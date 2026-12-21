param([string]$MainAddress = '10.0.2.2', [int]$Port = 8554, [ValidateSet("tcp","udp")][string]$Transport = "tcp")
$ErrorActionPreference = 'Stop'
$encoder = Join-Path $PSScriptRoot 'ffmpeg.exe'
if (!(Test-Path $encoder)) { $encoder = (Get-Command ffmpeg.exe).Source }
Write-Host "Sharing the desktop with ${MainAddress}:$Port. Press q to stop."
& $encoder -hide_banner -loglevel warning -f gdigrab -framerate 25 -i desktop -an -vf 'scale=trunc(iw/2)*2:trunc(ih/2)*2' -c:v libx264 -preset ultrafast -tune zerolatency -pix_fmt yuv420p -g 25 -bf 0 -b:v 2M -maxrate 3M -bufsize 512k -f rtsp -rtsp_transport $Transport "rtsp://${MainAddress}:$Port/screen"
exit $LASTEXITCODE
