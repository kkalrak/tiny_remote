param([int]$Port = 8554)
$ErrorActionPreference = 'Stop'
& ffplay -hide_banner -window_title 'Tiny Remote - RTSP' -rtsp_transport tcp -analyzeduration 100000 -probesize 32768 -flags low_delay -framedrop -an -x 900 "rtsp://127.0.0.1:$Port/screen"
exit $LASTEXITCODE
