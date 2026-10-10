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

| Edge | Бар | Start / Settings / CPL | Wi-Fi / Vol / BT / overflow |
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

Не клонувати діалоги. Категорії → `control.exe /name <canonical>`. Власні сторінки лише Taskbar/мережа/звук LiteShell.

| Canonical | Категорія | Статус |
|---|---|---|
| Microsoft.PowerOptions | Hardware | launch |
| Microsoft.DevicesAndPrinters | Hardware | launch |
| Microsoft.DeviceManager | Hardware | launch |
| Microsoft.Sound | Hardware | launch (звук ще popout) |
| Microsoft.Keyboard | Hardware | launch |
| Microsoft.Mouse | Hardware | launch |
| Microsoft.Display | Appearance | launch |
| Microsoft.Personalization | Appearance | launch |
| Microsoft.Fonts | Appearance | launch |
| Microsoft.Taskbar | Appearance | native settings HWND |
| Microsoft.NetworkAndSharingCenter | Network | launch |
| Microsoft.InternetOptions | Network | launch |
| Microsoft.WindowsFirewall | Network | launch |
| Microsoft.DateAndTime | Clock | launch |
| Microsoft.RegionAndLanguage | Clock | launch |
| Microsoft.UserAccounts | Accounts | launch |
| Microsoft.CredentialManager | Accounts | launch |
| Microsoft.ProgramsAndFeatures | Programs | launch |
| Microsoft.DefaultPrograms | Programs | launch |
| Microsoft.AutoPlay | Programs | launch |
| Microsoft.BitLockerDriveEncryption | System | launch |
| Microsoft.System | System | launch |
| Microsoft.AdministrativeTools | System | launch |
| Microsoft.BackupAndRestore | System | launch |
| Microsoft.Recovery | System | launch |
| Microsoft.Troubleshooting | System | launch |
| Microsoft.EaseOfAccessCenter | Ease | launch |
| Microsoft.SpeechRecognition | Ease | launch |
| Microsoft.WindowsUpdate | Update | launch |
| Microsoft.WindowsDefender | Security | launch |
| Microsoft.ActionCenter | Security | launch |
| Microsoft.StorageSpaces | System | launch |
| Microsoft.SyncCenter | Network | launch |
| Microsoft.ColorManagement | Appearance | launch |
| Microsoft.FolderOptions | Programs | launch |
| Microsoft.IndexingOptions | Programs | launch |
| Microsoft.NotificationAreaIcons | Appearance | launch |
| Microsoft.Taskbar | Appearance | launch (+ native LiteShell Settings) |
| Microsoft.WorkFolders | Network | launch |

Запуск: `control.exe /name Microsoft.PowerOptions` (див. Learn). Не `SC_TASKLIST`.

## Поза скоупом (шар A)

Повний XAML-tray, WPA UI, per-app volume, Search/Task View як повноцінні панелі.

**Shell:** фази **B0–B5** у коді закриті; sole-shell backlog (panic verify, desktop polish, live thumbs) — черга **C** у [liteshell-plan.md](./liteshell-plan.md).
