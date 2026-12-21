param([int]$Port = 7001)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
$form = New-Object Windows.Forms.Form
$form.Text = 'Tiny Remote - waiting for VM'
$form.ClientSize = [Drawing.Size]::new(900,675)
$picture = New-Object Windows.Forms.PictureBox
$picture.Dock = 'Fill'
$picture.SizeMode = 'Zoom'
$picture.BackColor = [Drawing.Color]::Black
$form.Controls.Add($picture)
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 15
$header = New-Object byte[] 4
$script:buffer = $header
$script:offset = 0
$script:frames = 0
$requestClock = [Diagnostics.Stopwatch]::new()
$timer.add_Tick({
    try {
        if (!$script:peer) {
            if (!$listener.Pending()) { return }
            $script:peer = $listener.AcceptTcpClient()
            $script:peer.NoDelay = $true
            $script:stream = $script:peer.GetStream()
            $requestClock.Restart()
            $script:stream.WriteByte(1)
        }
        if (!$script:stream.DataAvailable) {
            if ($script:peer.Client.Poll(0,[Net.Sockets.SelectMode]::SelectRead)) { throw 'Disconnected' }
            return
        }
        while ($script:stream.DataAvailable) {
            $n = $script:stream.Read($script:buffer,$script:offset,$script:buffer.Length-$script:offset)
            if (!$n) { throw 'Disconnected' }
            $script:offset += $n
            if ($script:offset -lt $script:buffer.Length) { return }
            $script:offset = 0
            if ([object]::ReferenceEquals($script:buffer,$header)) {
                $size = [BitConverter]::ToInt32($header,0)
                if ($size -lt 1 -or $size -gt 8388608) { throw 'Invalid frame size' }
                $script:buffer = New-Object byte[] $size
            } else {
                $ms = [IO.MemoryStream]::new($script:buffer)
                try {
                    $frame = [Drawing.Image]::FromStream($ms)
                    try { $bitmap = [Drawing.Bitmap]::new($frame) } finally { $frame.Dispose() }
                } finally { $ms.Dispose() }
                $old = $picture.Image
                $picture.Image = $bitmap
                if ($old) { $old.Dispose() }
                $script:buffer = $header
                $script:frames++
                $picture.Refresh()
                $elapsed = $requestClock.ElapsedMilliseconds
                $form.Text = "Tiny Remote - VM screen - frame $script:frames - $elapsed ms"
                $requestClock.Restart()
                $script:stream.WriteByte(1)
                return
            }
        }
    } catch {
        if ($script:peer) { $script:peer.Close() }
        $script:peer = $null
        $script:buffer = $header
        $script:offset = 0
        $form.Text = 'Tiny Remote - waiting for VM'
    }
})
try {
    $listener.Start()
    $timer.Start()
    [void]$form.ShowDialog()
} finally {
    $timer.Dispose()
    if ($script:peer) { $script:peer.Close() }
    $listener.Stop()
    if ($picture.Image) { $picture.Image.Dispose() }
    $form.Dispose()
}
