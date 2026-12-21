param([string]$MainAddress = '10.0.2.2', [int]$Port = 7001)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing,System.Windows.Forms
Write-Host "Sharing primary screen with ${MainAddress}:$Port. Press Ctrl+C to stop."
$client = [Net.Sockets.TcpClient]::new()
try {
    $client.Connect($MainAddress,$Port)
    $client.NoDelay = $true
    $stream = $client.GetStream()
    while ($stream.ReadByte() -eq 1) {
        $bounds = [Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = [Drawing.Bitmap]::new($bounds.Width,$bounds.Height)
        $ms = [IO.MemoryStream]::new()
        try {
            $graphics = [Drawing.Graphics]::FromImage($bmp)
            try { $graphics.CopyFromScreen($bounds.Location,[Drawing.Point]::Empty,$bounds.Size) }
            finally { $graphics.Dispose() }
            $bmp.Save($ms,[Drawing.Imaging.ImageFormat]::Jpeg)
            $header = [BitConverter]::GetBytes([int]$ms.Length)
            $stream.Write($header,0,4)
            $stream.Write($ms.GetBuffer(),0,[int]$ms.Length)
        } finally { $bmp.Dispose(); $ms.Dispose() }
    }
} finally { $client.Close() }
