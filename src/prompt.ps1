Import-Module PSReadLine -ErrorAction Stop
$global:trLines = @(
    'codex --no-alt-screen -c $env:TR_CODEX --dangerously-bypass-approvals-and-sandbox'
    'claude --mcp-config $env:TR_CLAUDE --dangerously-skip-permissions'
    'opencode --auto'
    'pi -a --extension $env:TR_PI'
)
function global:prompt {
    if ($PWD.Provider.Name -eq 'FileSystem' -and $global:trLastPath -ne $PWD.ProviderPath) {
        try {
            [IO.File]::WriteAllText($env:TR_LOCATION, $PWD.ProviderPath)
            $global:trLastPath = $PWD.ProviderPath
        } catch {}
    }
    $global:trPromptNumber++
    [Console]::Title = 'TinyRemote-Ready-' + $global:trPromptNumber
    'PS ' + $PWD.Path + '> '
}
foreach ($n in 9..12) {
    Set-PSReadLineKeyHandler -Chord ("F" + $n) -ScriptBlock {
        param($key, $arg)
        $line = $null
        $cursor = 0
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$cursor)
        if ($line.Length -eq 0) {
            $index = [int]$key.Key - [int][ConsoleKey]::F9
            [Microsoft.PowerShell.PSConsoleReadLine]::Insert($global:trLines[$index])
        }
    }
}
