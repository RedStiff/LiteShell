Set-Location 'D:\Projects\LiteShell'
$p = Get-Content -Raw 'D:\Projects\LiteShell\.tmp_claude_host_replace_spike_prompt.txt'
& 'C:\Users\RedStiff\.local\bin\claude.exe' --desktop $p
