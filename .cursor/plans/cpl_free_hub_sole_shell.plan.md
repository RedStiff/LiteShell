---
name: CPL Free hub sole-shell
overview: Перетворити хаб Control Panel на Free-вікно як Personalize, з локалізацією, маршрутизацією без Explorer і прибраними дублікатами; класичні .cpl/.msc замість control.exe; LiteShell-діалоги замість MessageBox.
todos:
  - id: cpl-actions-loc
    content: CplAction + prune дублікатів + loc titles/categories + unit tests
    status: pending
  - id: cpl-free-window
    content: Control Panel Free HWND (як Personalize) + floating_header + open_control_panel
    status: pending
  - id: cpl-classic-launch
    content: Запуск .cpl/.msc/exe; MessageBox→chrome info; без control.exe для Settings-редиректів
    status: pending
  - id: color-picker-chrome
    content: In-app color picker замість ChooseColorW у Personalize
    status: pending
  - id: cpl-docs-activate
    content: Оновити control-surface/rag-index; activate per dev-shell-activate.md
    status: pending
isProject: false
---

# Plan: Control Panel → Free hub (sole-shell)

## Проблема

Хаб у [src/cpl.rs](src/cpl.rs) / `paint_cpl_panel` у [src/ui.rs](src/ui.rs) — popout `PopoutAnchor::StatusRight`, лише `control.exe /name Microsoft.*`. У sole-shell багато канонічних імен редіректять у UWP Settings → помилка Explorer / тиша ([docs/desktop-shell-verbs.md](docs/desktop-shell-verbs.md)). Тексти англійською без `loc::t`. Appearance-пункти дублюють уже готові Free-вікна Personalize / Display / вкладку «Панель».

## Цільова модель

```mermaid
flowchart TB
  Tools[BarToolsRmb] --> OpenCpl[OpenControlPanel]
  OpenCpl --> FreeWin[FreeHwndControlPanel]
  FreeWin --> Route{cpl_resolve}
  Route -->|LiteShell| Pers[PersonalizeDisplayTaskbar]
  Route -->|Classic| CplMsc[ClassicCplMscExe]
  Route -->|Gone| Drop[RemovedFromList]
  Route -->|Unavailable| Info[ChromeInfoDialog]
```

## 1. Free-вікно замість popout

Файли: [src/ui.rs](src/ui.rs).

- Створювати Control Panel через `make_resizable_popout` за зразком Personalize: `floating_header` + ✕, розмір у `popouts.json` (`cpl_size`), межі ~480×560…1200×900.
- `BarCmd::OpenControlPanel` → `open_control_panel` (як `open_personalize`): показати/підняти Free, не toggle StatusRight.
- Не ховати разом із Wi‑Fi/Start у `hide_other_popouts` (як Files/Personalize); лишити поза `DISMISSIBLE_POPOUTS`.
- Оновити [docs/control-surface.md](docs/control-surface.md): CPL = Free, не колонка над баром.

## 2. Локалізація

- У `CplItem`: двомовні title/category через `loc`.
- `paint_cpl_panel`: усі рядки через `loc::t` / `item.title()`.
- Заголовок вікна: «Панель керування» / «Control Panel».

## 3. Прибрати дублікати (вже є в LiteShell)

Зі списку хабу прибрати окремі пункти `control.exe`:

- Personalization → Free Personalize
- Display → Free Display
- Taskbar and Navigation → Personalize, вкладка «Панель»
- Notification Area Icons → трей / Overflow на барі

У хабі — короткі посилання «Персоналізація…» / «Дисплей…» / «Панель…», що відкривають власні вікна LiteShell.

## 4. Маршрутизація запусків (без Explorer-помилок)

Розширити [src/cpl.rs](src/cpl.rs): кожен пункт = `CplAction`, не голий `launch(canonical)`.

Пріоритет: класичний Win32 (`.cpl` / `.msc` / відомий exe) → LiteShell Free → chrome info «недоступно в sole-shell». Не викликати `control.exe /name` для сторінок, що лише відкривають Settings.

Карта залишку хабу:

- Sound → `mmsys.cpl`
- Power Options → `powercfg.cpl`
- Network → `ncpa.cpl` (заголовок «Мережеві підключення»)
- Internet Options → `inetcpl.cpl`
- Firewall → `firewall.cpl` (fallback `wf.msc`)
- Date and Time → `timedate.cpl`
- Region → `intl.cpl`
- Keyboard / Mouse → `control keyboard` / `main.cpl`
- Device Manager → `devmgmt.msc`
- Devices and Printers → `shell:PrintersFolder` (thin explorer + `after_thin_explorer_launch`; fail → info)
- Programs and Features → `appwiz.cpl`
- Default Programs → `computerdefaults.exe`
- Fonts → `shell:Fonts` (thin explorer)
- Color Management → `colorcpl.exe`
- User Accounts → `netplwiz.exe`
- Credential Manager → keymgr / класика; fail → info
- System → `msinfo32.exe` (не sysdm/Settings)
- Administrative Tools → `shell:Administrative Tools` (thin explorer)

Прибрати з хабу: Folder Options, Indexing Options, Sync Center, Work Folders; AutoPlay — Unavailable info, якщо sole-shell ламає.

Не показувати або сірий Unavailable з chrome info (без MessageBox Explorer): BitLocker, Backup, Recovery, Troubleshooting, Storage Spaces, Ease of Access, Speech, Windows Update, Windows Security, Action Center.

Усі fail MessageBox у [src/shell_ops.rs](src/shell_ops.rs) замінити на LiteShell `info_owned` / `confirm_owned`.

## 5. Власні аналоги — лише необхідне в цій ітерації

Нових сторінок пачкою не робити. У цьому PR:

1. Роутинг на готові Personalize / Display / Taskbar.
2. Класичні `.cpl`/`.msc` для решти робочих аплетів.
3. Backlog після smoke, якщо класика впаде: компактні «Дата й час» / «Миша» (SPI) — окремим завданням.

## 6. Вигляд Win32 → стиль LiteShell

Чужі HWND від `mmsys.cpl` / `devmgmt.msc` не темити. Обсяг:

- Діалоги LiteShell: confirm/info/prompt — єдиний chrome; fail Settings теж.
- Color picker Personalize: замінити `ChooseColorW` на in-panel picker (сітка + RGB/hex).
- У docs: системні `.cpl` лишаються OS chrome.

## 7. Docs + activate

- Оновити control-surface (шар C) і rag-index.
- Після коду — [docs/dev-shell-activate.md](docs/dev-shell-activate.md).

## Порядок

1. `CplAction` + prune + loc + тести маршрутів.
2. Free window + header + `open_control_panel`.
3. Classic launch helper; MessageBox → chrome info.
4. In-app color picker.
5. Docs + smoke / activate.

## Smoke

1. ПКР бару → Панель керування — Free-вікно з ✕, українські категорії.
2. Персоналізація / Дисплей / Панель з хабу → LiteShell вікна, не control.exe.
3. Звук / Живлення / Мережа / Програми → mmsys / powercfg / ncpa / appwiz без діалогу Explorer.
4. Update / Захисник — відсутні або chrome «недоступно».
5. Fail Settings і колір у Personalize — без системного MessageBox / ChooseColorW.
