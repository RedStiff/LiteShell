# Повноцінна заміна Explorer — що ще бракує (2026-10-20)

Дослідження коду гілки `Injekt_to_win32` (sole-shell). Доповнює [explorer-chromeos-gap.md](./explorer-chromeos-gap.md)
(там — макро-матриця фіч) і [host-service-replace.md](./host-service-replace.md) (хости/служби). Тут — те, що
користувач **щодня** робить у Explorer і чого LiteShell не вміє або робить неправильно.

Позначки: **P0** — ламає звичну роботу, **P1** — роль Explorer відсутня, **P2** — полірування.
«Перевірити вживу» = код не дає відповіді, потрібен прогін у sole-shell.

## 0. Зроблено в цьому кроці

| Баг | Причина | Виправлення (`src/ui.rs`) |
|---|---|---|
| Вікно гучності зрізає ряд кнопок | Ліміт `VOLUME_HEIGHT_DIP = 120`, а вміст (рівень + смуга + ряд 36 DIP) + поля 2×20 ≈ 135; `fit_popout_to_content` упирався в ліміт | ліміт 200 (вікно все одно підганяється під вміст) |
| Шестерня гучності виходить за край на 2 px | ширина повзунка рахувалась як `avail − tile − 8`, а проміжок `item_spacing.x = 10` | `− item_spacing.x`; рейка `slider_width` заповнює слот, а не 100 px по центру |
| Підсвітка рядків CPL зрізана з боків | кліп попапу = `ui.max_rect()` рівно по краю вмісту; рядки на всю ширину малюють hover-expansion + stroke **за** цим краєм | кліп `max_rect().expand(BAR_HOVER_OUTLINE_PAD)` — у полі 20 DIP є місце |
| Повзунок прокрутки перекриває рядки CPL | egui 0.32 за замовчуванням `ScrollStyle::floating` — смуга малюється поверх вмісту | `ScrollStyle::solid()` для **усіх** звичайних попапів (раніше локально лише календар / BT / WU) |
| Лог 137 МБ | `GetCursorPos` → Access denied, поки ввід у secure desktop (lock / UAC); `monitor_geom` писав помилку на кожному виклику (271 тис. рядків у хвості логу) | логування один раз на «смугу» відмов |

Перевірено: `cargo check`, `cargo test --release --bin liteshell` (274 ok). **Візуально вживу не перевірено.**

## 1. P0 — клавіатура й буфер обміну на робочому столі

Зараз `desktop_wndproc` (`src/desktop.rs:2542+`) обробляє лише **F2**, **Del / Shift+Del**, **Ctrl+V**.
Тому «Ctrl+C / Ctrl+V не працюють»: Ctrl+C на столі нічого не кладе в буфер, а Ctrl+V вставляє лише
файли, які поклав **інший** застосунок.

| Клавіша | Explorer | LiteShell | Як зробити |
|---|---|---|---|
| Ctrl+C / Ctrl+X | файли в буфер (`CF_HDROP` + `Preferred DropEffect`) | **немає** | `IShellFolder::GetUIObjectOf(IDataObject)` для PIDL виділених (або `SHCreateDataObject`) + формат `Preferred DropEffect` (COPY / MOVE) → `OleSetClipboard` + `OleFlushClipboard` на виході. Cut — напівпрозора іконка до вставки / зміни `GetClipboardSequenceNumber` |
| Ctrl+V після **Cut** | переміщення | **завжди копіює** — `paste_clipboard_files` → `SHFileOperationW(FO_COPY)` (`desktop.rs:4097`), `Preferred DropEffect` не читається | читати DropEffect; MOVE → `FO_MOVE` і очистити буфер (як Explorer) |
| Ctrl+A | виділити все | немає | `selected = items` |
| Enter / Alt+Enter | відкрити / Властивості | немає | `open_item` / `SHObjectProperties` (вже є `FilesProperties` в UI) |
| Shift+F10, клавіша Menu | контекстне меню | немає | `WM_CONTEXTMENU` з `lParam = -1` → `show_context_menu` біля фокусної іконки |
| Стрілки, Home/End, Shift+стрілки | навігація / діапазон | немає | сусід за сіткою позицій (`positions`) |
| Набір літер | type-ahead | немає | `WM_CHAR` + буфер 1 с |
| F5 | оновити | немає | `refresh_content(true)` |
| Esc | зняти виділення | немає | |
| Ctrl+Shift+N | нова тека | немає | вже є New-меню — викликати той самий шлях |
| Ctrl+Z / Ctrl+Y | undo файлових операцій | немає (`FOF_ALLOWUNDO` лише кошик) | власний стек останніх copy/move/rename/delete; або skip |
| Shift+клік | діапазон | лише Ctrl+клік | |

Також: фокус клавіатури є лише після кліку по столу (`on_lbutton_down` → `SetForegroundWindow`). Після
Win+D / закриття вікна фокус варто повертати на стіл, інакше Ctrl+V «мовчить». Перевірити вживу.

**Еталон у датасеті:** `D:\Local_LLM\finetune\data\repos\DayuanJiang__PecoFence\crates\platform\src\clipboard.rs`
(читання `CF_HDROP` + `Preferred DropEffect`, `OleGetClipboard`), `...\dragdrop.rs`; `ZRainbow1275__bentodesk\...\drag_drop\data_object.rs`.

### Стан (2026-10-20, кроки 1–2 з п.6)

| Клавіша / дія | Стан | Де |
|---|---|---|
| Ctrl+C / Ctrl+X | **зроблено**: `SHCreateDataObject` з абсолютних PIDL (батько — корінь, тож user + Public Desktop разом) + явний `CF_HDROP` + `Preferred DropEffect`; `OleSetClipboard` + одразу `OleFlushClipboard` (буфер переживає LiteShell). Namespace-іконки пропускаються | `src/shell_clipboard.rs`, `copy_selection_to_clipboard` |
| Ghost-іконка Cut | **зроблено**: alpha 128, доки `GetClipboardSequenceNumber` не зміниться (`AddClipboardFormatListener` → `WM_CLIPBOARDUPDATE`) | `paint_items`, `expire_cut_ghosts` |
| Ctrl+V після Cut | **зроблено**: `OleGetClipboard` → `(paths, cut)`; cut → `SHFileOperationW(FO_MOVE)`, без abort — очищення буфера. Елементи, що вже лежать у теці Desktop, не рухаються (no-op, як Explorer). Без OLE-даних — старий шлях (`CF_HDROP` / віртуальні файли, копія) | `paste_clipboard_files`, `move_paths_onto_desktop` |
| Ctrl+A, Esc | **зроблено** (Ctrl+A — усі видимі іконки, включно з namespace) | `select_all`, `clear_selection` |
| Enter / Alt+Enter | **зроблено**: Enter відкриває всі виділені; Alt+Enter (`WM_SYSKEYDOWN`) — Властивості фокусної файлової іконки (namespace — skip) | `open_selection`, `show_selection_properties` |
| Shift+F10 / Menu | **зроблено**: `WM_CONTEXTMENU` з `lParam = -1` → меню фокусної іконки біля неї; без виділення — меню фону в лівому верхньому куті робочої області (`track_shell_menu_at`) | `show_keyboard_context_menu` |
| F5 | **зроблено**: `refresh_content(true)` | |
| Ctrl+Shift+N | **зроблено**: `CMD_NEW_FOLDER` (той самий шлях, що й меню New); автоповтор ігнорується. Режиму перейменування одразу після створення ще немає | |
| Стрілки, type-ahead, Shift-діапазон, Ctrl+Z | не зроблено (крок 4 п.6) | |

Перевірено: `cargo check`, `cargo test --release --bin liteshell` (277 ok; новий `shell_clipboard::tests::files_round_trip_through_clipboard` — через реальний буфер). Release перебудовано, host перезапущено Winlogon-ом. **Smoke клавішами вживу в sole-shell не проганявся.**

## 2. P0 — OLE drag & drop

| Сценарій | LiteShell | Що треба |
|---|---|---|
| Перетягнути іконку столу в інший застосунок (браузер-аплоад, месенджер, редактор) | **немає** — лише внутрішній drag і drop на бар | `IDropSource` + `SHDoDragDrop` з тим самим `IDataObject`, що й для Ctrl+C |
| Drop на стіл | `WM_DROPFILES` (лише `CF_HDROP`, завжди копія) | `RegisterDragDrop` + `IDropTarget`: віртуальні файли (браузер / Outlook), Shift = move, Ctrl = copy, права кнопка → меню «Копіювати / Перемістити / Ярлик» |
| Drop **на** іконку теки / Кошика / exe на столі | немає | у `IDropTarget::DragOver` hit-test іконки → делегувати `IDropTarget` цієї теки (`GetUIObjectOf(IDropTarget)`) |
| Drop з Files-попапу | немає | спільний `IDataObject` |

**Еталон:** `bentodesk\crates\bentodesk-backend\src\drag_drop\{drag_manager,drop_target}.rs`,
`aetherstudio-cn__AetherStudio\crates\aether-win32\src\file_drag_drop.rs`.

## 3. P0/P1 — Files: launcher чи файловий менеджер?

`src/files.rs` + `paint_files_panel`: Known Folders + одна тека, відкрити / показати в Explorer / Властивості.
Немає: буфера, клавіатури, мультивиділення, drag-drop, сортування, введення шляху, пошуку, ескізів, вкладок.

**Рішення потрібне від автора.** Варіанти:
1. **Thin Explorer** (дешево, вже працює): Files лишається швидким launcher-ом, справжня робота — `explorer.exe /n,<тека>` (вікна тек у sole-shell відкриваються, Progman не перехоплює — C4.2).
2. **Власний менеджер** (дорого): повторити пункти 1–2 у egui + `IShellFolder`-навігацію. Сенс лише якщо thin Explorer неприйнятний (RAM / вигляд).

Рекомендація: (1) + у Files додати Ctrl+C / Ctrl+V / Del / F2 через той самий модуль `shell_clipboard`, що й для столу.

## 4. P1 — ролі Explorer, які треба перевірити або додати

| Роль | Стан у коді | Дія |
|---|---|---|
| Win+Стрілки (Snap), Win+M / Win+Shift+M, Win+Home | невідомі чорди йдуть `ReplayChord` у систему; Snap-клавіатура живе в Explorer | **перевірити вживу**; якщо мертві — власний snap (`SetWindowPos` у половини `work_area`) |
| Win+I, Win+P, Win+K, Win+V, Win+, , Win+Pause | не в `win_key_state` | перевірити; Win+I → власна сторінка / CPL-хаб, решта — thin exe (`DisplaySwitch.exe`) |
| Alt+F4 на столі → діалог вимкнення | немає (є лише `shutdown_for_explorer_restore`) | власний діалог: Вимкнути / Перезавантажити / Вийти / Сон (`ExitWindowsEx`, `SetSuspendState`) |
| Безпечне вилучення USB | не знайдено (`CM_Request_Device_Eject` відсутній) | пункт «Вилучити» для знімних дисків у Files / треї |
| AutoPlay при вставці носія | немає (у CPL лише налаштування) | `SHChangeNotifyRegister(SHCNE_MEDIAINSERTED \| SHCNE_DRIVEADD)` → тост/меню «Відкрити теку» |
| AppBar-протокол для чужих застосунків (`ABM_GETTASKBARPOS`, `ABM_QUERYPOS`) | `explorer_bar.rs` лише **клієнт** Explorer; `WM_COPYDATA dwData=0` на нашому `Shell_TrayWnd` ігнорується (`handle_copydata` бере лише `COPYDATA_TRAY`) | відповідати `APPBARDATA` з геометрією бару — інакше сповіщення / попапи сторонніх програм стають під/на бар |
| Балуни `NIF_INFO` (старі сповіщення трею) | розбирається в `tray.rs`; показ — **перевірити** | показувати як тост LiteShell |
| Тости WinRT у sole-shell | `UserNotificationListener` часто `Denied` | дослідити, хто малює тости без `ShellExperienceHost` |
| Public Desktop, «показувати приховані» | missing у gap-doc | злиття `FOLDERID_PublicDesktop`; тумблер у View |
| Кошик: очистити / відновити | через shell-меню; `SHEmptyRecycleBin` не викликається | перевірити ПКМ на Кошику; при потребі — власний пункт |
| Пошук файлів (Win+S) | лише ярлики | skip або Windows Search через `ISearchFolderItemFactory` |
| Default apps / «Відкрити за допомогою» | `ms-settings:defaultapps` мертвий | `OpenWith.exe`; сторінка default apps — skip |
| Зміна DPI / Night light | blocked / нема | later |

## 5. P2 — якість відмальовки та логів

1. **Аудит усіх попапів** після п.0 на 100 / 125 / 150 % DPI: Wi-Fi, BT, Quick Settings (ліміт 360×480), Battery, Language, WinX, Calendar, Update, Personalize, Display, Files. Шукати: ліміт `popout_fit_limits` < вмісту, `add_sized` із сумою ширин > `available_width`, `min_size(available_width)` поряд зі смугою.
2. Правило для нових панелей: ширини рядів рахувати через `ui.spacing().item_spacing`, не магічні числа; не ставити ліміт висоти ближче ніж «вміст + 2×PAD_PANEL».
3. Лог: `audio probe: GetDefaultAudioEndpoint: Element not found` — ~20 тис. рядків (немає пристрою виводу) → логувати на зміну стану. Ротація `liteshell.log` при старті (> 8 МБ → `.old`) у `logutil::init`.
4. Іконка Cut, hover / фокус-рамка на столі для клавіатурної навігації.

## 6. Порядок робіт

1. ✅ Модуль `src/shell_clipboard.rs`: `IDataObject` з PIDL-ів, `set_files(paths, cut)`, `get_files() -> (paths, cut)`. Тести: round-trip через реальний буфер (як `windows_update::policy_round_trip_in_hkcu`).
2. ✅ Стіл: Ctrl+C / X / A, Enter, Esc, F5, Shift+F10 / Menu, Alt+Enter; Ctrl+V з move. → smoke у sole-shell (ще не проганявся).
3. OLE drag-drop столу (`IDropSource` + `IDropTarget`), прибрати `WM_DROPFILES`.
4. Клавіатурна навігація (стрілки, type-ahead, Shift-діапазон).
5. Live-матриця п.4 (Win-чорди, Alt+F4, USB, AppBar, балуни) → закрити мертві ролі.
6. Files: рішення з п.3; щонайменше буфер / Del / F2.
7. Аудит попапів п.5.

## Джерела в датасеті (`D:\Local_LLM\finetune\data\repos`)

| Що | Репозиторій |
|---|---|
| Буфер файлів, `Preferred DropEffect`, drag-drop для «fences» на столі | `DayuanJiang__PecoFence` |
| `IDataObject` / `IDropTarget` / drag manager | `ZRainbow1275__bentodesk` |
| Rust-заміна оболонки Windows (бар, лаунчер, AppBar) | `eythaann__Seelen-UI` |
| Тайлінг / snap вікон | `LGUG2Z__komorebi`, `glzr-io__glazewm` |
| Сигнатури COM / Shell у `windows` crate | `microsoft__windows-rs` |
