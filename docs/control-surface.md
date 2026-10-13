# Панель керування LiteShell (вимоги)

Джерело правди для шару «бар + Quick Settings + хаб Control Panel». Код: `src/settings.rs`, `src/work_area.rs`, `src/cpl.rs`, `src/chrome.rs`, `src/ui.rs`, `src/status.rs`.

Паритет **панелі завдань** — [Microsoft Learn: Taskbar](https://learn.microsoft.com/en-us/windows/configuration/taskbar/). Аплети — [canonical names](https://learn.microsoft.com/en-us/windows/win32/shell/controlpanel-canonical-names), запуск — `control.exe /name Microsoft.*` ([Executing Control Panel items](https://learn.microsoft.com/en-us/windows/win32/shell/executing-control-panel-items)).

## Шар A — бар

| Зона (Win11) | LiteShell | Статус |
|---|---|---|
| Start | Flyout Win, окремий HWND | native |
| Search / Task View | кнопки + `Win+S` / `Win+Tab` | native |
| Pinned + running | іконки, sticky HWND, toggle minimize, drop з desktop, combine by exe | native |
| Jump lists | ПКМ: дії + вікна + недавні (read); write ICDL out of scope | partial |
| Tray overflow | LiteShell сітка NotifyIcon (+ fallback); без native XAML island | native-ish |
| Quick Settings | окремі HWND Wi-Fi / Vol / BT | native |
| Calendar / notifications | годинник/календар + Win+N / Focus assist | native-ish |
| Widgets / Copilot | не робимо | — |

Детальна матриця: [native-taskbar-parity.md](./native-taskbar-parity.md).

Контекст **порожнього бару** (ПКМ): положення, Налаштування оболонки, Control Panel hub.

### Вигляд

Єдиний канон — **Chrome OS Flex** shelf ([shell-chrome.md](./shell-chrome.md), [ui-appearance.md](./ui-appearance.md)). Поле `theme` у `settings.json` ігнорується (legacy).

### Положення (`edge`) + якір popout

| Edge | Бар | Start / Settings | Wi-Fi / Vol / BT / overflow |
|---|---|---|---|
| `bottom` | низ, 48 DIP висота | над баром, ліво | над баром, право |
| `top` | верх, 48 DIP | під баром, ліво | під баром, право |
| `left` | ліва смуга, 48 DIP ширина | праворуч, верх | праворуч, низ |
| `right` | права смуга | ліворуч, верх | ліворуч, низ |

Після зміни edge: `SystemParametersInfoW(SPI_SETWORKAREA)` під бар; на виході — restore. Монітор: курсор (`bar_on_cursor_monitor: true`) або primary.

### Wi-Fi

Окремий HWND. При відкритті: `WlanScan` + `WlanGetAvailableNetworkList`. Таймер ~3 с поки відкрито + Refresh. Radio on/off. Connected SSID виділений. Без профілю → `ms-settings:network-wifi`. Немає WPA UI.

### Bluetooth

Окремий HWND. Radio on/off. Списки **paired** (`fReturnAuthenticated` / remembered) і **available** (inquiry / unknown). Connect у Win32 обмежений — рядок + `ms-settings:bluetooth`. Auto-refresh при відкритті.

Гучність: `IAudioEndpointVolume`, не ms-settings як primary.

## Шар B — Налаштування оболонки

Окремий HWND. Положення, чіпи, **приховати панель Explorer (Cairo)**, CPL, папка LiteShell. Shell B0/B1 experimental — [deploy-modes.md](./deploy-modes.md).

## Шар C — хаб Control Panel

Не клонувати діалоги. Модель — `cpl::CplAction`: рядок хабу або сторінка LiteShell, або класичний Win32-аплет (`*.cpl`, `*.msc`, shell-папка). `control.exe /name Microsoft.*` не використовується: у sole-shell більшість таких імен лише редіректять у `ms-settings:` і нічого не відкривають.

**Вікно** — Free (як Files / Персоналізація), не flyout бару: `LiteShellControlPanel`, `make_resizable_popout`, центрується при показі, тягнеться за заголовок, ✕ або Esc закриває; розмір — `cpl_size` у `popouts.json` (межі 360×320 … 1200×1600 DIP, типово 480×640). Не входить у `DISMISSIBLE_POPOUTS` і `hide_other_popouts` — клік повз або інший flyout його не ховає. `BarCmd::OpenControlPanel` → `open_control_panel` (показати або підняти, без toggle); меню «Налаштування оболонки» при цьому закривається.

`paint_cpl_panel`: `floating_header` + категорії / рядки з `cpl::categories()` / `cpl::items()` (локалізовані `title()` / `category()`); клік → `BarCmd::LaunchCplAction(item.action())` → `run_cpl_action`: Персоналізація → `open_personalize(Look)`, Дисплей → `open_display`, Панель завдань → `open_personalize(Taskbar)`, `ShowUnavailable` → `shell_ops::info_owned` (власник — вікно хабу).

`cpl::dispatch(action)`: Classic запускає сам через `shell_ops::open_classic` (кожен `*.cpl` — лише як `%SystemRoot%\System32\rundll32.exe shell32.dll,Control_RunDLL <applet>[,<params>]`, бо голий ShellExecute `.cpl` на Win11 редіректить у Settings; виняток — аплети-сторінки `powercfg` / `ncpa` / `appwiz` / `firewall`: `Control_RunDLL` у sole-shell для них нічого не відкриває, тож вони йдуть у тонкий Explorer на `shell:::{CLSID}` сторінки (`cpl_folder_page`); запуск логується; для тонкого Explorer — `desktop::after_thin_explorer_launch`); сторінки LiteShell повертає як `NeedsUi(CplUiRequest::…)` — `cpl` не викликає `ui`. Якщо класичний запуск не вдався — `NeedsUi(ShowUnavailable { title, body })`. Вікно хабу статичне: тік годинника й repaint інших поверхонь його не перемальовують (`request_live_popouts`).

**Шапки класичних діалогів** (`classic_frame_chrome`, default on): `DWMWA_CAPTION_COLOR` / `TEXT_COLOR` для вікон classic-хостів (`rundll32` / `mmc` / …) у колір панелі теми (`src/classic_chrome.rs`). Клієнт діалогу лишається системним.

| Рядок (UA / EN) | Категорія | Дія |
|---|---|---|
| Звук / Sound | Обладнання / Hardware | `mmsys.cpl` |
| Електроживлення / Power Options | Обладнання | `powercfg.cpl` |
| Клавіатура / Keyboard | Обладнання | `main.cpl,@1` |
| Миша / Mouse | Обладнання | `main.cpl` |
| Диспетчер пристроїв / Device Manager | Обладнання | `devmgmt.msc` |
| Пристрої та принтери / Devices and Printers | Обладнання | `shell:PrintersFolder` (тонкий Explorer) |
| Персоналізація / Personalization | Оформлення / Appearance | LiteShell: `OpenPersonalize` |
| Дисплей / Display | Оформлення | LiteShell: `OpenDisplay` |
| Панель завдань / Taskbar | Оформлення | LiteShell: `OpenTaskbarSettings` (Персоналізація → вкладка «Панель завдань») |
| Шрифти / Fonts | Оформлення | `shell:Fonts` (тонкий Explorer) |
| Керування кольором / Color Management | Оформлення | `colorcpl.exe` |
| Мережеві підключення / Network Connections | Мережа / Network | `ncpa.cpl` |
| Властивості браузера / Internet Options | Мережа | `inetcpl.cpl` |
| Брандмауер Windows / Windows Firewall | Мережа | `firewall.cpl`, запасний `wf.msc` |
| Дата й час / Date and Time | Годинник і регіон / Clock and Region | `timedate.cpl` |
| Регіон / Region | Годинник і регіон | `intl.cpl` |
| Облікові записи користувачів / User Accounts | Облікові записи / Accounts | `netplwiz.exe` |
| Диспетчер облікових даних / Credential Manager | Облікові записи | `rundll32.exe keymgr.dll,KRShowKeyMgr` |
| Програми та компоненти / Programs and Features | Програми / Programs | `appwiz.cpl` |
| Програми за замовчуванням / Default Programs | Програми | `appwiz.cpl,,3`, запасний `computerdefaults.exe` |
| Система / System | Система / System | `msinfo32.exe` |
| Перегляд подій / Event Viewer | Система | `eventvwr.msc` |
| Служби / Services | Система | `services.msc` |
| Керування комп'ютером / Computer Management | Система | `compmgmt.msc` |

Прибрано зі списку (лише редірект у Settings): Folder Options, Indexing Options, Sync Center, Work Folders, BitLocker, Backup and Restore, Recovery, Troubleshooting, Storage Spaces, Ease of Access, Speech Recognition, Windows Update, Windows Security, Security and Maintenance, Notification Area Icons, AutoPlay. «Адміністрування» (`shell:Administrative Tools` відкривав Explorer) замінено окремими консолями.

## Поза скоупом (шар A)

Повний XAML-tray, WPA UI, per-app volume, Search/Task View як повноцінні панелі.

**Shell:** фази **B0–B5** у коді закриті; sole-shell backlog (panic verify, desktop polish, live thumbs) — черга **C** у [liteshell-plan.md](./liteshell-plan.md).
