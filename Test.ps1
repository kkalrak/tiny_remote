[CmdletBinding()]
param([switch]$Portable)
$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
$previousLogs = $env:TINY_REMOTE_LOG_DIR
try {
    cargo fmt --all -- --check
    if ($LASTEXITCODE) { throw 'cargo fmt failed' }
    cargo clippy --locked --all-targets -- -D warnings
    if ($LASTEXITCODE) { throw 'Clippy failed' }
    cargo test --locked --all-targets
    if ($LASTEXITCODE) { throw 'Rust tests failed' }

    $testDir = Join-Path $PSScriptRoot 'target\client-tests'
    [void][IO.Directory]::CreateDirectory($testDir)
    $env:TINY_REMOTE_LOG_DIR = Join-Path $testDir 'logs'
    $tests = Join-Path $testDir 'ClientTests.exe'
    & "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /codepage:65001 /warnaserror+ /target:exe /main:ClientTests "/out:$tests" /reference:System.Windows.Forms.dll /reference:System.Drawing.dll NetworkClient.cs Transfer.cs TransferWindow.cs tests\ClientTests.cs
    if ($LASTEXITCODE) { throw 'C# test build failed' }
    & $tests
    if ($LASTEXITCODE) { throw 'C# tests failed' }

    if ($Portable) {
        & "$PSScriptRoot\tests\Test-Portable.ps1"
    }
} finally {
    $env:TINY_REMOTE_LOG_DIR = $previousLogs
    Pop-Location
}
