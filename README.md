# LiteShell

Lightweight Windows 11 Start menu MVP: one Rust process, no WebView. Catalogs `.lnk` shortcuts from the user and common Start Menu folders, filters in memory, and launches with `ShellExecute`.

## Requirements

- Rust stable (edition 2024, `rustc` 1.85+)
- Windows 10/11 x64
- MSVC build tools (`x86_64-pc-windows-msvc`)

## Run

```powershell
cd d:\Projects\LiteShell
cargo run --release
```

The binary is a Windows GUI app (`windows_subsystem = "windows"`), so it does not open a console. Logs: `%LOCALAPPDATA%\LiteShell\liteshell.log`.

Left **Win** toggles the menu. Explorer’s Start may still open; that is expected for this MVP.

Only one instance runs (named mutex). Next phase (not in this crate’s UI): taskbar, then `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon` `Shell`.

Agent notes (Ukrainian RAG): start at [docs/rag-index.md](docs/rag-index.md).
