# Launch a named Claude Code session that appears in Claude Desktop history.
# Do NOT redirect stdout/stderr of `claude --desktop` — that breaks Desktop attach.
# Usage:
#   .\scripts\claude-desktop-run.ps1 -Name "LiteShell H1" -PromptFile .\.tmp_claude_h1_prompt.txt
#   .\scripts\claude-desktop-run.ps1 -ResumeOnly -SessionId <guid>

param(
    [string]$Name = "LiteShell",
    [string]$PromptFile = "",
    [string]$SessionId = "",
    [string]$SessionFile = "",
    [switch]$ResumeOnly,
    [switch]$NoDesktop
)

$ErrorActionPreference = "Stop"
$env:Path = "$env:USERPROFILE\.local\bin;" + $env:Path
if (-not (Get-Command claude -ErrorAction SilentlyContinue)) {
    throw "claude CLI not on PATH (expected %USERPROFILE%\.local\bin\claude.exe)"
}

if (-not $SessionId) {
    $SessionId = [guid]::NewGuid().ToString()
}
if ($SessionFile) {
    Set-Content -Path $SessionFile -Value $SessionId -NoNewline
}

if ($ResumeOnly) {
    Write-Host "CLAUDE_SESSION=$SessionId (desktop resume)"
    Start-Process -FilePath "claude" -ArgumentList @("--desktop", "--resume", $SessionId) -WorkingDirectory (Get-Location).Path
    return
}

if (-not $PromptFile -or -not (Test-Path $PromptFile)) {
    throw "PromptFile required (path to prompt text)"
}
$prompt = Get-Content -Raw -Path $PromptFile

# Print session id for the parent agent, then run interactively-enough for Desktop:
# 1) headless -p work (captured)
# 2) immediately attach Desktop to the same session id (no redirect)
Write-Host "CLAUDE_SESSION=$SessionId"
Write-Host "CLAUDE_NAME=$Name"

$pArgs = @(
    "-p", $prompt,
    "--session-id", $SessionId,
    "-n", $Name,
    "--dangerously-skip-permissions",
    "--output-format", "text"
)

# Start Desktop attach first so the session is owned by Desktop history while -p runs.
if (-not $NoDesktop) {
    Start-Process -FilePath "claude" -ArgumentList @("--desktop", "--resume", $SessionId) -WorkingDirectory (Get-Location).Path
    Start-Sleep -Milliseconds 1200
}

& claude @pArgs
$code = $LASTEXITCODE
Write-Host "CLAUDE_EXIT=$code"
# Ensure Desktop sidebar metadata exists for this session (VS Code/CLI → Desktop bridge).
$sync = Join-Path $PSScriptRoot "sync-claude-desktop-sessions.ps1"
if (Test-Path $sync) {
    try {
        & powershell -NoProfile -ExecutionPolicy Bypass -File $sync -ProjectDir (Get-Location).Path | Out-Host
    } catch {
        Write-Host "CLAUDE_DESKTOP_SYNC_WARN=$_"
    }
}
exit $code
