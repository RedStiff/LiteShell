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

Only one instance runs (named mutex). UI look: Chrome OS Flex shelf (Mac Studio theme removed). After the control-panel layer: replace Explorer as the user shell (`HKCU\...\Winlogon` `Shell`) and quiet Win11 shell hosts via HKCU policies + soft-hide (no service disables, no SystemApps kills) — see [docs/liteshell-plan.md](docs/liteshell-plan.md).

Agent notes (Ukrainian RAG): start at [docs/rag-index.md](docs/rag-index.md).

## License

Source-available, **non-commercial use only**; use on organization-owned computers requires the author's written consent. Provided AS IS. See [LICENSE](LICENSE) (English + Ukrainian).

## Release package

`powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1` builds:

- `dist\LiteShell-<version>-<date>.zip` (unpack + `Install.cmd`)
- `dist\LiteShell-<version>-<date>-Setup.exe` (Inno Setup, per-user, no admin; shows `LICENSE` during install)

Requires [Inno Setup 6](https://jrsoftware.org/isinfo.php) on the build machine (`winget install JRSoftware.InnoSetup`) for the `.exe`; without it only the zip is produced.
