# Bridge CLI/VS Code Claude Code transcripts into Claude Desktop sidebar metadata.
# Native auto-sync does not exist; this writes local_<uuid>.json next to Desktop's catalog.
#
#   .\scripts\sync-claude-desktop-sessions.ps1
#   .\scripts\sync-claude-desktop-sessions.ps1 -ResumeDesktop
#   .\scripts\sync-claude-desktop-sessions.ps1 -RegisterWatcher
#   .\scripts\sync-claude-desktop-sessions.ps1 -UnregisterWatcher

param(
    [string]$ProjectDir = "",
    [switch]$ResumeDesktop,
    [switch]$RegisterWatcher,
    [switch]$UnregisterWatcher,
    [switch]$WatchOnce
)

$ErrorActionPreference = "Stop"
$TaskName = "LiteShell-ClaudeDesktopSessionSync"

function Get-ProjectSlug([string]$cwd) {
    # Claude slug: drive letter + path with -- (matches ~/.claude/projects).
    $full = (Resolve-Path $cwd).Path
    $slug = ($full -replace '[:\\\/]+', '-').Trim('-')
    # Prefer exact folder match under ~/.claude/projects
    $root = Join-Path $env:USERPROFILE ".claude\projects"
    $exact = Get-ChildItem $root -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq $slug -or $_.Name -eq $slug.ToLowerInvariant() } |
        Select-Object -First 1
    if ($exact) { return $exact.Name }
    $hit = Get-ChildItem $root -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match 'LiteShell' } |
        Select-Object -First 1
    if ($hit) { return $hit.Name }
    return $slug
}

function Get-DesktopSessionsDir {
    $pkgs = Get-ChildItem "$env:LOCALAPPDATA\Packages" -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like 'Claude_*' }
    foreach ($pkg in $pkgs) {
        $base = Join-Path $pkg.FullName "LocalCache\Roaming\Claude\claude-code-sessions"
        if (-not (Test-Path $base)) { continue }
        $leaf = Get-ChildItem $base -Recurse -Filter "local_*.json" -ErrorAction SilentlyContinue |
            Select-Object -First 1
        if ($leaf) { return $leaf.Directory.FullName }
        $deep = Get-ChildItem $base -Directory -Recurse -ErrorAction SilentlyContinue |
            Where-Object {
                (Get-ChildItem $_.FullName -Filter "local_*.json" -EA SilentlyContinue) -or
                (Test-Path (Join-Path $_.FullName "scheduled-tasks.json"))
            } | Select-Object -First 1
        if ($deep) { return $deep.FullName }
    }
    throw "Claude Desktop claude-code-sessions folder not found (is Claude MSIX installed?)"
}

function Get-TitleFromJsonl([string]$jsonlPath) {
    $nameMap = @{
        'boot' = 'LiteShell boot quiet'
        'accent' = 'LiteShell accent desktop'
        'paint' = 'LiteShell paint dismiss'
        'recycle' = 'LiteShell recycle flash'
        'polish' = 'LiteShell polish leftovers'
    }
    $leaf = [IO.Path]::GetFileNameWithoutExtension($jsonlPath)
    $repo = if ($ProjectDir) { $ProjectDir } else { Split-Path $PSScriptRoot -Parent }
    foreach ($sf in Get-ChildItem (Join-Path $repo ".tmp_claude_*_session.txt") -EA SilentlyContinue) {
        $id = (Get-Content $sf.FullName -Raw).Trim()
        if ($id -eq $leaf) {
            $tag = ($sf.BaseName -replace '^\.tmp_claude_', '' -replace '_session$', '')
            if ($nameMap.ContainsKey($tag)) { return $nameMap[$tag] }
            return "LiteShell $tag"
        }
    }
    try {
        $line = Get-Content $jsonlPath -TotalCount 5 | Where-Object { $_ -match '"type"\s*:\s*"user"' } | Select-Object -First 1
        if ($line -match '"text"\s*:\s*"(LiteShell[^"\\]{0,60})"') { return $Matches[1] }
    } catch {}
    return "LiteShell $leaf"
}

function Sync-Sessions {
    param([string]$Cwd, [switch]$AlsoResume)

    $slug = Get-ProjectSlug $Cwd
    $proj = Join-Path $env:USERPROFILE ".claude\projects\$slug"
    if (-not (Test-Path $proj)) { throw "No Claude project folder: $proj" }
    $metaDir = Get-DesktopSessionsDir
    $templatePath = Get-ChildItem $metaDir -Filter "local_*.json" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $templatePath) { throw "No template local_*.json in $metaDir" }
    $template = Get-Content $templatePath.FullName -Raw | ConvertFrom-Json

    $now = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $created = 0
    $skipped = 0
    $ids = @()

    foreach ($jsonl in Get-ChildItem $proj -Filter "*.jsonl") {
        $id = $jsonl.BaseName
        if ($id -notmatch '^[0-9a-fA-F-]{36}$') { continue }
        $ids += $id
        $out = Join-Path $metaDir "local_$id.json"
        if (Test-Path $out) { $skipped++; continue }

        $title = Get-TitleFromJsonl $jsonl.FullName
        $obj = $template | ConvertTo-Json -Depth 40 | ConvertFrom-Json
        $obj.sessionId = "local_$id"
        $obj.cliSessionId = $id
        $obj.cwd = $Cwd
        $obj.originCwd = $Cwd
        $obj.title = $title
        $obj.createdAt = $now
        $obj.lastActivityAt = $now
        $obj.lastFocusedAt = $now
        $obj.indexedAt = $now
        $obj.isArchived = $false
        if ($obj.PSObject.Properties['transcriptUnavailable']) {
            $obj.transcriptUnavailable = $false
        }
        if ($obj.gitAnchors) {
            $obj.gitAnchors = @(@{
                gitRoot = $Cwd
                commonDir = (Join-Path $Cwd ".git")
                trustedAt = $now
            })
        }
        $json = $obj | ConvertTo-Json -Depth 40 -Compress
        [IO.File]::WriteAllText($out, $json)
        Write-Host "CREATED $out ($title)"
        $created++
    }

    Write-Host "Sync done: created=$created skipped=$skipped metaDir=$metaDir"
    Write-Host "Restart Claude Desktop if the sidebar does not refresh."

    if ($AlsoResume) {
        $env:Path = "$env:USERPROFILE\.local\bin;" + $env:Path
        if (-not (Get-Command claude -EA SilentlyContinue)) {
            Write-Warning "claude CLI not on PATH; metadata written only"
            return
        }
        foreach ($id in $ids) {
            Write-Host "RESUME_DESKTOP $id"
            Start-Process -FilePath "claude" -ArgumentList @("--desktop", "--resume", $id) -WorkingDirectory $Cwd
            Start-Sleep -Milliseconds 400
        }
    }
}

if (-not $ProjectDir) {
    $ProjectDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
}

if ($UnregisterWatcher) {
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false -ErrorAction SilentlyContinue
    Write-Host "Removed scheduled task $TaskName"
    return
}

if ($RegisterWatcher) {
    $script = (Resolve-Path $MyInvocation.MyCommand.Path).Path
    $arg = "-NoProfile -ExecutionPolicy Bypass -File `"$script`" -ProjectDir `"$ProjectDir`" -WatchOnce"
    $action = New-ScheduledTaskAction -Execute "powershell.exe" -Argument $arg
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable
    Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -Force | Out-Null
    Write-Host "Registered $TaskName (at logon). Starting watcher now…"
    Start-Process powershell.exe -ArgumentList $arg -WindowStyle Hidden
    Sync-Sessions -Cwd $ProjectDir
    return
}

if ($WatchOnce) {
    Sync-Sessions -Cwd $ProjectDir
    $slug = Get-ProjectSlug $ProjectDir
    $proj = Join-Path $env:USERPROFILE ".claude\projects\$slug"
    Write-Host "Watching $proj for new *.jsonl (idle). Ctrl+C to stop if interactive."
    $watcher = New-Object IO.FileSystemWatcher $proj, "*.jsonl"
    $watcher.EnableRaisingEvents = $true
    $action = {
        Start-Sleep -Milliseconds 800
        try {
            & $Event.MessageData.Script -ProjectDir $Event.MessageData.ProjectDir
        } catch {
            Write-Host "sync error: $_"
        }
    }
    $msg = [pscustomobject]@{ Script = (Resolve-Path $MyInvocation.MyCommand.Path).Path; ProjectDir = $ProjectDir }
    Register-ObjectEvent $watcher Created -Action $action -MessageData $msg | Out-Null
    Register-ObjectEvent $watcher Renamed -Action $action -MessageData $msg | Out-Null
    while ($true) { Start-Sleep -Seconds 3600 }
}

Sync-Sessions -Cwd $ProjectDir -AlsoResume:$ResumeDesktop
