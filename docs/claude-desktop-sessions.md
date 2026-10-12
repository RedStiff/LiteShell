# Claude Code: Desktop ↔ VS Code / CLI

## Факт (станом на 2026-10)

Немає офіційної автосинхронізації списку сесій між **Claude Desktop (Code tab)** і **VS Code / Cursor extension**. Транскрипти спільні (`%USERPROFILE%\.claude\projects\<slug>\*.jsonl`), але сайдбар Desktop читає лише метадані:

`%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude\claude-code-sessions\<…>\local_<uuid>.json`

Сесії з extension без цього файлу в Desktop не видно ([issue #65674](https://github.com/anthropics/claude-code/issues/65674), [#66229](https://github.com/anthropics/claude-code/issues/66229)).

## Як з’являються в Desktop

1. **Під час запуску** — `scripts\claude-desktop-run.ps1` (спочатку `claude --desktop --resume <id>`, потім `-p`).
2. **Після факту** — `scripts\sync-claude-desktop-sessions.ps1` пише відсутні `local_*.json` з jsonl проєкту (і опційно відкриває `--desktop --resume`).
3. Вручну: `claude --desktop --resume <session-uuid>` з кореня репо.

Після масової синхронізації **перезапусти Claude Desktop**, щоб сайдбар перечитав метадані.

## Автосинхронізація (workaround)

Офіційного тумблера в extension немає. У репо:

```powershell
# Один раз: зареєструвати watcher (логон користувача)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\sync-claude-desktop-sessions.ps1 -RegisterWatcher

# Або разово
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\sync-claude-desktop-sessions.ps1 -ResumeDesktop
```

`-RegisterWatcher` ставить Scheduled Task `LiteShell-ClaudeDesktopSessionSync`, який на logon стартує фоновий FileSystemWatcher на `*.jsonl` у проєкті LiteShell і дописує Desktop metadata.

Зняти: `… -UnregisterWatcher`.

## Агентам Cursor

Нові Claude Code прогони для LiteShell — через `scripts\claude-desktop-run.ps1` (не «голий» `claude -p` без `--desktop`), щоб сесія одразу була в Desktop. Після пачки сесій без Desktop — `sync-claude-desktop-sessions.ps1`.
