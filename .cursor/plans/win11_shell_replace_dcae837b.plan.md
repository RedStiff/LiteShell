---
name: Win11 shell replace
overview: Власна оболонка частинами. MVP — меню Пуск на Rust (windows-rs + легкий UI без WebView). Acer Predator Tool підтверджено як net10.0-windows + WinForms; якщо Rust не зайде, відкат на той самий стек, не на .NET 8/WPF.
todos:
  - id: cursor-project
    content: Створити d:\Projects\LiteShell (git) і перемкнути workspace Cursor на цей корінь
    status: completed
  - id: rust-host
    content: "Crate LiteShell (Rust edition 2024): один процес, mutex, лог, без WebView"
    status: completed
  - id: start-catalog
    content: Каталог .lnk (user + common Start Menu) через windows-rs / IShellLink, кеш іконок
    status: completed
  - id: start-ui
    content: "Вікно меню (egui або Win32): пошук in-process, DPI, клавіатура"
    status: completed
  - id: winkey
    content: Win-клавіша відкриває наше меню; Explorer Start лишається до повного Shell
    status: completed
  - id: ram-check
    content: Замір RSS LiteShell vs StartMenuExperienceHost + SearchHost + WebView2
    status: completed
  - id: later-taskbar
    content: "Після меню: таскбар, потім HKCU Shell; відкат на net10 WinForms лише якщо Rust блокує Win32/COM"
    status: completed
isProject: false
---

# Власна оболонка: Rust MVP, .NET 10 як запасний стек

## Acer Predator Tool (перевірено)

Шлях: [d:\Projects\Acer_Predator_Tool-PHN18-71](d:\Projects\Acer_Predator_Tool-PHN18-71).

У [AcerPredatorTool.csproj](d:\Projects\Acer_Predator_Tool-PHN18-71\Acer Predator Tool\AcerPredatorTool.csproj):

- `TargetFramework`: `**net10.0-windows**` (так, не 8)
- UI: `**UseWindowsForms**`, `OutputType=WinExe` — не WPF і не MAUI
- Легкість з тієї ж формули: тонкий WinExe, без WebView у інтерфейсі

Якщо пізніше повернемось на керований код — копіювати **цей** профіль (`net10.0-windows` + WinForms), а не .NET 8/WPF з попередньої версії плану.

## Стек MVP: Rust

Ви пробуєте мову вперше — агент пише більшість коду, ви збираєте `cargo run` і кажете, що змінити в поведінці. Коментарі в коді лише там, де неочевидний Win32.

Чому Rust тут доречний (на відміну від «замінити мову заради 6 ГБ»):

- Цільовий RSS меню — **нижче типового WinForms/WPF host** (часто <20–30 МБ vs десятки+ МБ CLR).
- Гігабайти як у Cairo все одно з **вимкнення важких хостів Win11**, не з мови.
- `windows` crate (windows-rs) закриває `IShellLink`, `SHGetFileInfo`, `RegisterHotKey`, `CreateProcess`/`ShellExecute`.

UI (без Edge):

- **egui + winit** — швидке меню, пошук, список; не тягне WebView.
- Сирий Win32 — ще легше, довше верстати вигляд.

Не використовувати `wry` / Tauri / CEF.

## Проєкт у Cursor — так, окремий

Поточний workspace `c:\Users\RedStiff\source` змішаний (MauiApp1). Для Rust потрібен **свій корінь**: rust-analyzer, `cargo`, git і чат не плутатимуться з іншими рішеннями.

Рекомендація:

1. Папка **`d:\Projects\LiteShell`** поряд з Acer-утилітою.
2. `create_project` (директорія + git) і `move_agent_to_root` на цей шлях — агент далі працює вже там.
3. Відкрити цю папку як єдиний workspace (не multi-root з `source`).
4. Cursor-hosted remote (`origin repo create`) — **не обов’язково** на старті; спочатку локальний git. Hosted-копія — коли захочете бекап.

Не класти LiteShell у `source\repos` під поточний «все в одному» корінь, якщо можна уникнути.

```mermaid
flowchart TB
  subgraph mvp [MVP Rust]
    Host[liteshell.exe]
    Catalog[lnk_catalog]
    Ui[start_menu_ui]
    Hotkey[win_hotkey]
    Host --> Catalog
    Host --> Ui
    Host --> Hotkey
  end
  subgraph later [Пізніше]
    Taskbar
    Desktop
    Winlogon[HKCU Shell]
  end
  mvp --> later
```



## Що входить у перше меню

1. Один процес, named mutex, лог у `%LOCALAPPDATA%\LiteShell`.
2. Ярлики: `%AppData%\Microsoft\Windows\Start Menu\Programs` + `%ProgramData%\Microsoft\Windows\Start Menu\Programs`.
3. Фільтр у пам’яті, Enter = `ShellExecute`.
4. Іконки через `SHGetFileInfo` + файловий кеш.
5. Win відкриває наше вікно; системний Пуск може ще спрацьовувати — ок для MVP.
6. **Не в MVP:** Winlogon Shell, таскбар, стіл, трей, `shell:AppsFolder` / Store (друга ітерація).

## Запасний шлях

Якщо COM `.lnk`, хук Win або DPI виявляються болючими в Rust — перенести той самий дизайн на **net10.0-windows + WinForms**, як Predator Tool. Не змішувати CLR і Rust в одному процесі на MVP.

## Ризики Rust для Shell

- Час компіляції `windows` / egui.
- UWP ярлики і AppX — окремий шар.
- Low-level keyboard hook потребує акуратного потоку (не блокувати UI).
- Ви не читаєте Rust щодня: структура crate має бути пласкою (`main`, `catalog`, `ui`, `hotkey`), щоб правки були локальні.

