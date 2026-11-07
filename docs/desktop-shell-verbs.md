# Desktop shell verbs (черга E)

Контракт sole-shell столу без `Progman`. Код: `src/desktop.rs`, `src/shell_ops.rs`, `src/files.rs`.

## Іконки

- Пікселі: `icons::rgba_from_path` → BGRA bottom-up **з premultiplied alpha**.
- Blit: `AlphaBlend` (`AC_SRC_OVER` + `AC_SRC_ALPHA`), не `BitBlt` SRCCOPY (інакше α=0 → чорна рамка).

## Приховані файли

`desktop::list_items` читає теку Desktop через `read_dir` і пропускає те, що Explorer не показує за замовчуванням (`desktop_entry_hidden`): імена з `.`, `desktop.ini` (без урахування регістру, навіть якщо біти атрибутів загубились при копіюванні) і будь-який запис з атрибутом `FILE_ATTRIBUTE_HIDDEN` та/або `FILE_ATTRIBUTE_SYSTEM` (той самий підхід, що в `startup_run.rs`). Перемикача «показувати приховані» немає — такі файли видно у Files / Explorer. Unit: `desktop_hides_ini_dotfiles_and_hidden_system`.

## Settings launchers

**Реальність sole-shell (проби F1, 2026-10-11, без `explorer.exe`):** активація packaged-застосунків не працює взагалі — немає immersive shell.

| Спосіб | Результат |
|---|---|
| `ShellExecute ms-settings:…` | блокує ~45 с, далі `0x80070483` (no association) |
| `IApplicationActivationManager::ActivateApplication` / `ActivateForProtocol` (AUMID Settings) | блокує 45 с, `0x80040900` (TWinUI 5961, фаза «COM App activation») |
| `SystemSettings.exe` напряму | PID є, процес сам завершується без вікна |
| `control.exe /name Microsoft.Display`, `desk.cpl`, `sysdm.cpl` | exit 1 / без UI (редірект у Settings) |
| `shell:AppsFolder\…Calculator…!App` | «Class not registered» — те саме для всіх пакетованих зі Start → [G1](#packaged-apps-зі-start-g1) |

Тому ланцюг `shell_ops::open_settings_uri` іде **в окремому потоці** (UI не блокується) і рахує лише реальний успіх:

1. `ActivateForProtocol(AUMID, ms-settings:…)` → `ActivateApplication(AUMID, "page=…")` — HRESULT + PID ≠ 0, очікування 6 с. Таймаут ⇒ активація вважається недоступною на 10 хв, кроки 2–3 пропускаються.
2. `SystemSettings.exe [page=…]` — PID ще живий через 2 с.
3. `ShellExecute ms-settings:…`.
4. Класичний Win32-відповідник, інакше MessageBox «немає відповідника».

| Сторінка | Класичний відповідник (крок 4) |
|---|---|
| Personalize | chrome popout LiteShell «Персоналізація» (H4, `ui.rs` + `src/personalization.rs`); класичний CLSID `{ED834ED6-4B5A-4bfe-8F11-A626DCB6A921}` більше не викликається |
| System (`about`) | `msinfo32.exe` — **перевірено** |
| Settings home | thin `explorer.exe shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}` (Панель керування) — не перевірено |
| sound / network-wifi / regionlanguage / powersleep / appsfeatures | `mmsys.cpl` / `ncpa.cpl` / `intl.cpl` / `powercfg.cpl` / `appwiz.cpl` — не перевірено |
| **Display** | не йде цим ланцюгом — власне вікно LiteShell (нижче) |
| bluetooth, notifications, quiethours | немає → MessageBox |

З Explorer-shell (overlay) спрацьовує крок 1. Лог: `shell_ops: personalization via ActivateForProtocol ms-settings:personalization pid=…` / `… via classic msinfo32.exe`.

API: `shell_ops::open_display_settings` / `open_personalization_settings` / `open_system_settings` / `open_settings_home`; будь-який `taskbar::open_uri("ms-settings:…")` (чипи бару, Win+X) іде тим самим ланцюгом через `shell_ops::open_special_uri` — окрім `ms-settings:display`.

## Packaged apps зі Start (G1)

**Проби 2026-10-11, sole-shell (`GetShellWindow` = `LiteShellDesktop`, без Progman):**

| Спосіб | Результат |
|---|---|
| `ShellExecute shell:AppsFolder\Family!App` | одразу (~60 мс) `0x80040154` «Class not registered» — і для UWP, і для full-trust (Notepad, Paint) |
| `ActivateApplication(AUMID, "", AO_NONE)` | Calculator: процес `CalculatorApp.exe` стартує **без вікна**, виклик висить 45 с → `0x80040900` (TWinUI 5961, «COM App activation»); процес сам зникає за ~1 хв |
| thin `explorer.exe shell:AppsFolder\…` | діалог помилки explorer + два зайві `explorer.exe`; застосунок не відкривається |
| `IShellItem::BindToHandler(BHID_SFUIObject, IContextMenu)` | `E_NOINTERFACE` |
| `IDesktopAppXActivator` (недокументований) | IID/vtable залежать від збірки Windows (відкрив теку пакета / AV) — не використовується |
| exe пакета напряму, UWP (`CalculatorApp.exe`) | процес без вікна |
| **exe пакета напряму, full-trust** (`…\WindowsApps\<пакет>\PaintApp\mspaint.exe`) | **працює**: справжнє вікно, без Progman, без explorer |
| `shell:AppsFolder\{KnownFolder}\app.exe` (непакетовані елементи) | звичайний ShellExecute працює |

Ланцюг `shell_ops::open_packaged_app` (окремий потік; `taskbar::open_uri` → `open_special_uri` ловить кожен `shell:AppsFolder\Family!App` — сітка Start, пошук, `LaunchExe` бару):

1. `ShellExecute` шляху — працює з Explorer-shell (overlay); у sole-shell швидко падає.
2. Корінь пакета = властивість `System.AppUserModel.PackageInstallPath` елемента → `AppxManifest.xml` → `<Application Id=…>`. **Full-trust** (`EntryPoint="Windows.FullTrustApplication"` або `uap10:RuntimeBehavior` = `win32App` / `packagedClassicApp`) → запуск `Executable` напряму.
3. UWP → `ActivateApplication`, 6 с; таймаут вимикає крок на 10 хв (спільний прапорець із Settings).
4. MessageBox «застосунок UWP… у sole-shell не активуються» + лог `shell_ops: app … — all launchers failed`.

Перевірено в sole-shell: Notepad, Photos, Terminal (передає запуск наявному екземпляру), Paint — відкриваються. На цій машині full-trust 22 із 36 пакетованих застосунків Start. **UWP не запускаються**: Calculator, Годинник, Камера, Погода, Media Player, Store, To Do, Звукозаписувач, Безпека Windows, Settings тощо — їм потрібна immersive shell, яку створює лише Explorer у ролі оболонки. Перший клік по UWP чекає 6 с до повідомлення, далі — одразу.

`catalog::apps_folder_launch_path` тепер завжди дає `shell:AppsFolder\<AUMID>`: `SIGDN_DESKTOPABSOLUTEPARSING` для цих елементів повертає голий AUMID без префікса.

Лог: `shell_ops: app <AUMID> via package exe <шлях>` / `… via ShellExecute` / `… is UWP (…) — needs packaged activation`. Жива перевірка одного шляху: `LITESHELL_G1_URI='shell:AppsFolder\…' cargo test --bin liteshell g1_live_launch -- --ignored --nocapture`.

### Display window (F2)

`display_settings::open()` — власне Win32-вікно «Параметри дисплея» (клас `LiteShellDisplaySettings`), окремий потік зі своїм message loop, тож виклик ніколи не блокує UI. Сюди ведуть `shell_ops::open_display_settings` (ПКМ столу → Display) і `ms-settings:display` через `open_special_uri`; packaged-ланцюг для Display не пробується взагалі (також і в overlay-режимі з Explorer).

- Комбо «Дисплей» (`EnumDisplayDevicesW`, лише attached; основний — за замовчуванням) + список режимів `EnumDisplaySettingsW`: поточна орієнтація й глибина кольору, без дублів, «Ш × В @ Гц», поточний виділено.
- «Застосувати» / OK / подвійний клік: `CDS_TEST` → `ChangeDisplaySettingsExW(…, 0)` (динамічно, без реєстру) → 15 с на підтвердження. «Зберегти» → `CDS_UPDATEREGISTRY`; «Повернути» / Esc / закриття вікна / таймаут → попередній режим. Enter під час підтвердження нічого не зберігає.
- Одне вікно: повторний виклик піднімає наявне. Після `WM_DISPLAYCHANGE` вікно центрується на робочій області основного монітора.
- Масштаб — лише рядок «Масштаб: N % (DPI)»; зміни масштабу, орієнтації, розташування моніторів немає.
- Без manifest comctl32 v6 контроли мають класичний вигляд.
- Лог: `shell_ops: display via LiteShell window`, `display_settings: apply 1920 × 1080 @ 60 Гц result=0` / `keep …` / `revert to …`.

## Paint (F1.2)

`paint()` малює в back buffer (`PaintCache`, thread-local): шар шпалер (per-monitor `StretchBlt`) кешується окремим bitmap і перемальовується лише коли змінюється `WALLPAPER_GEN` (нові шпалери / `WM_DISPLAYCHANGE`) або розмір клієнта; кадр = `BitBlt` шпалер → іконки `AlphaBlend` → один `BitBlt` у вікно. `WM_ERASEBKGND` → 1. Ціна: два DDB розміром віртуального екрана.

## Namespace-іконки

На столі (окрім файлів Desktop KF):

- **Цей ПК** — `shell:MyComputerFolder` / `FOLDERID_ComputerFolder`
- **Кошик** — `shell:RecycleBinFolder`

Open / Properties — через shell parsing name або `IContextMenu` на PIDL (не `fs::` path).

## IContextMenu

`IShellFolder` + `GetUIObjectOf` + `QueryContextMenu` / `TrackPopupMenu` / `InvokeCommand`.

- Desktop: ПКМ на іконці → меню елемента (усе виділення, якщо іконка в ньому, інакше лише вона); ПКМ на порожньому місці знімає виділення → фонове меню
- Files (`ui.rs` → `shell_ops::show_shell_context_menu`, owner = Files popout HWND): рядок cwd / корінь (вкл. `shell:MyComputerFolder`) + порожнє місце cwd; якщо меню не збирається — egui fallback (Open / Explorer / Rename / Delete / Properties). Files — окреме Free-вікно з заголовком (L2), не flyout біля Start
- LiteShell-only після separator (id `< SHELL_CMD_FIRST`): Refresh / Sort by name / Align to grid / Auto arrange, далі Display / Personalize / System — **лише у фоновому меню столу** (F3.2). Меню іконки = тільки shell verbs, або fallback Open / Rename / Delete / Properties, якщо `IContextMenu` не зібрався
- **IContextMenu2/3 (F3.3):** каскади «Створити» / «Надіслати» / «Відкрити за допомогою» shell заповнює ліниво, по `WM_INITMENUPOPUP`; owner-draw пункти розширень потребують `WM_MEASUREITEM` / `WM_DRAWITEM`. `shell_ops::track_shell_menu` на час `TrackPopupMenu` сабкласить owner (`SetWindowSubclass`) і передає ці повідомлення + `WM_MENUCHAR` у `HandleMenuMsg2` (`IContextMenu3`) або `HandleMenuMsg` (`IContextMenu2`). Owner мусить належати потоку, що викликає; `InvokeCommand` іде до `DestroyMenu`
- **ARW_HIDE (F3.1):** без Explorer згорнуті вікна лишаються заголовками внизу ліворуч. Поки LiteShell володіє столом, `desktop::set_minimized_hidden` робить GET `MINIMIZEDMETRICS` → `iArrange |= ARW_HIDE` → SET (лише сесія, без запису в реєстр); `shutdown_for_explorer_restore` знімає біт, якщо ставили ми
- **F4 (polish):**
  - *Згорнуті вікна.* `ARW_HIDE` сам по собі в Win11 без таскбару Explorer заголовків не ховає. `desktop::park_minimized` переносить iconic-вікно на −32000,−32000 (`SWP_ASYNCWINDOWPOS`, щоб не зависнути на «мертвому» застосунку); вікно лишається `IsWindowVisible`, тому `taskbar::classify_window` не змінювався. Вікна з вищим integrity level перемістити не можна (UIPI).
  - *Ланцюг F3/F4 (не ламати — регресія 2026-10).* Усі ланки обовʼязкові; прибирати park можна лише разом із робочою заміною:
    1. `ensure_surface` після створення поверхні: `set_minimized_hidden(true)` → `install_minimize_hook()` → `sweep_minimized("startup")` → дренаж черги, що накопичилась до появи поверхні.
    2. Джерела згортання: title-bar / Win+↓ / згортання самим застосунком → WinEvent `EVENT_SYSTEM_MINIMIZESTART` → `park_or_queue`; кнопка бару (`taskbar::activate`, `SW_MINIMIZE`) → `park_or_queue`; Win+D (`show_desktop`: `SW_FORCEMINIMIZE` асинхронний для чужих потоків) → `park_or_queue` на кожне вікно + `sweep_minimized("show desktop")`.
    3. `park_or_queue`: якщо вікно ще не iconic або поверхні ще нема — `PENDING_PARK` (dedupe, ≤32, 10 спроб) + таймер `PARK_RETRY_TIMER` 100 мс на desktop HWND; таймер гаситься, коли черга порожня. Без поверхні черга чекає `ensure_surface`; у режимі Explorer (Progman) `sync` її чистить.
    4. `desktop::tick()` з UI-циклу кожні 2 с (`DESKTOP_TICK` у `ui.rs`): `ARW_HIDE` reassert, перевстановлення хука, якщо зник, дренаж черги, poll `panic.flag`. Причина регресії: з комміту «Фікси» (54d4f9e) `desktop::sync` у стабільному стані більше не викликається (лише при зміні геометрії бару), тож повтори парковки й poll `panic.flag` мовчки зупинились. Нічого з цього не повертати в `sync`-only шлях.
    5. `ARW_HIDE` — session-only (без запису в реєстр), тож перезавантаження метрик (тема / DPI / інший застосунок через `SPI_SETMINIMIZEDMETRICS`, тонкий `explorer.exe`) його скидає. `reassert_minimized_hidden` на `WM_SETTINGCHANGE` (без throttle) і в `tick`.
  - *Обовʼязкові рядки логу* (smoke F3/F4): `desktop F3: ARW_HIDE=true iArrange 0x.. -> 0x..` (або `ARW_HIDE already true`) на старті; `desktop F4: minimize hook installed=true`; `desktop F4: minimized sweep (startup) parked=N`; при згортанні без `ARW_HIDE` — `desktop F4: parked iconic hwnd=… ok=true` (коли `ARW_HIDE` діє, система сама кладе вікно на −32000 і park мовчки no-op — це норма); при скиданні — `desktop F3: ARW_HIDE was cleared … — reasserting`; до появи поверхні — `desktop F4: park queued … no desktop surface yet`. `minimize hook installed=false` або `desktop F4: minimize hook missing — reinstalling` = дефект.
  - *Клітинка кліку.* Фонове меню запамʼятовує точку ПКМ (`pending_place`, TTL 120 с — майстер ярлика, довге копіювання); скасування меню або пункт, що нічого не створює, її скидає. `ensure_default_positions` ставить нові ключі через `next_free_cell` — від клітинки кліку або від лівого верхнього кута, пропускаючи зайняті.
  - *Rename.* Shell-меню збирається без `CMF_CANRENAME` і без DefView, тож власного Rename зазвичай немає (лише PowerRename). Для одного FS-елемента: якщо точний «Перейменувати» / «Rename» у shell-меню є — його id перехоплюється, інакше LiteShell вставляє свій пункт над «Властивості». Обидва ведуть у `desktop::rename_item` → `shell_ops::rename_path` → `prompt_text_owned` (Win32-вікно LiteShell, без PowerShell; імʼя без розширення виділене) — той самий діалог, що й у Files.
  - *Rename = діалог (M4).* F2 або «Перейменувати» відкриває діалог; редактора на клітинці (L1) більше немає — вибір користувача. Порожнє, незмінене імʼя чи імʼя з `\ / : * ? " < > |` — без змін; наявний файл із таким імʼям — без змін (лог), зміна лише регістру дозволена. `positions` / виділення переходять на новий шлях (`rekey_renamed`) — іконка не зсувається. Namespace-іконки не перейменовуються; у мультивиділенні F2 бере іконку, клікнуту останньою (`rename_candidate`).
  - *Дублі фонового меню.* `background_dedupe` сканує верхній рівень shell-меню (`shell_ops::menu_labels`): Refresh — точний збіг, Display / Personalize / System — за початком слова («Підсистема…» ≠ «Система»). Знайдені shell-пункти Refresh / Display / Personalize виконує LiteShell (`ms-settings:` у sole-shell мертвий); System лише не дублюється.

Learn: [IContextMenu](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-icontextmenu).

## Робочі столи: membership, live refresh, бар (P1–P5)

- **Одна тека, членство по столах (P4).** Файли лежать в одній `FOLDERID_Desktop` (без `Desktop\DeskN`). `desktop-layout.json` → `desk_members[desk]` = ключі шляхів (`member_key`, lowercase). `list_items` = namespace-іконки (Цей ПК / Кошик / … — **на кожному столі**) + FS-елементи, що є в membership столу поверхні (`DesktopState::desk`, синхронно з `on_desk_switch`).
  - `sync_membership` на кожному refresh: ключі, яких більше нема в теці, видаляються з усіх столів; елемент, якого нема в жодному столі (New folder / ярлик / Paste / drop / застосунок зберіг на стіл / restore з Кошика), отримує **поточний** стіл. Перший запуск зі старим JSON (без `desk_members`) = усе на поточний стіл. Тека нечитабельна → membership не чіпається.
  - Delete / recycle LiteShell-ом: файл як раніше + `forget_membership` з усіх столів. Rename: `rekey_renamed` переносить membership і позицію.
  - Позиції — як і раніше per-desk (`positions` / `other_desks`). Unit: `membership_*`, `member_key_is_case_insensitive`.
- **Live refresh (P5).** `ensure_surface` → `register_shell_notify`: `SHChangeNotifyRegister` на Desktop KF (shell + interrupt level) і `FOLDERID_RecycleBinFolder` (shell level), `SHCNRF_NewDelivery`, повідомлення `WM_APP_SHELL_NOTIFY` (Lock/Unlock звільняє памʼять). Події → `LIVE_REFRESH_TIMER` 150 мс (throttle) → кеш іконки Кошика скидається + `refresh_content(true)`. Fallback у `tick` (2 с): fingerprint лістингу теки, кожен 3-й tick — `SHQueryRecycleBinW` (кількість елементів); зміна → `WM_APP_LIVE_REFRESH`. Лог: `desktop P5: shell change notify registered=2`; `tick fallback saw …` часто = notify щось пропускає. Ручний Refresh для copy / restore / Empty bin не потрібен. Deregister — `WM_DESTROY`.
- **Win+Tab overview (P2)** показує вікна всіх столів, включно з SW_HIDE-нутими `desks::switch_to`: `taskbar::list_tasks_all_desks` (`Slot::TaskAllDesks` = видимі + `desks::is_desk_hidden`), колонки — `switcher::bucket_by_desk` (без тега → поточний стіл). Бар і Alt+Tab — лише поточний стіл (`list_tasks` + `visible_on_current`).
- **Перенесення вікна на інший стіл (2026-11-03):** плитку в Win+Tab тягнуть на колонку іншого столу — `BarCmd::DesksMove` → `desks::move_window_to` (ховає / показує за поточним столом); клік лишається «перейти до вікна».
- **Закріплені значки столу (2026-11-03):** стіл без власних значків показує значки панелі Windows, не тримаючи їх; перед будь-якою зміною (`pins_mut`) вони стають його списком — раніше «Відкріпити» закріплювало один значок замість решти.
- **Бар ніколи не ховається (P1).** `taskbar::is_liteshell_window` (наш PID або title/class `LiteShell*`) — жорсткий guard у `desks::note_window` / `apply_visibility` / `switch_to` (такий HWND викидається з карти столів), `slim_hosts` ShellHost rehide, `desktop::park_now`, `start_dismiss`. ShellHost rehide: 15 с, після 4 порожніх проходів — 60 с (declutter лишається). `ui::watch_bar_visibility` на кожному `DESKTOP_TICK`: бар `!IsWindowVisible` → лог `ui bar: hwnd=… found hidden … re-showing` + `SW_SHOWNA` (auto-hide зсуває бар, але не ховає).

## View / Sort (E6)

Фоновий `IContextMenu` (`CreateViewObject`) дає New / Paste / Properties + розширення. **View / Sort by / Refresh** додає DefView Explorer-а (`IShellView`), якого в sole-shell немає — тому shell-меню їх не містить, а якби й містило, вони б не керували вікном LiteShell.

- **Refresh** — завжди в LiteShell-блоці (раніше лише у fallback).
- **Sort by** — cascade Name / Size / Type / Date (J2): разова дія, скидає `positions` і пакує сітку (namespace перші), пише layout JSON. Сіре при Auto arrange.
- **View** — Small/Medium/Large (H1) + «Показати значки робочого столу» (J2).
- Поза E6: злиття Public Desktop.

## E7 spot-check

Перевірити вручну (код E6 лише `cargo check`, у рантаймі не запускався):

1. ПКМ на порожньому місці столу: shell-пункти → Refresh, Sort by name → Align / Auto arrange → Display / Personalize / System. **Немає дубля** Refresh / Sort by від shell-меню (якщо є — прибрати LiteShell-пункт у `show_context_menu`).
2. Перетягнути кілька іконок довільно → Sort by name → сітка з лівого верхнього кута, Цей ПК / Кошик перші; після рестарту порядок зберігся.
3. Auto arrange увімкнено → Sort by name сіре.
4. ПКМ на іконці: лише shell verbs, без LiteShell-блоку (F3.2).
5. Personalize / System відкривають класичний відповідник (перший раз після ~6 с таймауту активації, далі одразу); Display одразу відкриває вікно LiteShell «Параметри дисплея» (F2). Бар не зависає.
5a. Перетягування іконки / rubber-band на столі — без мерехтіння шпалер (F1.2).
6. Решта Exit E нижче + reboot/tray.

## Exit E

- [x] Немає чорної рамки іконок
- [x] Personalize / Display / System з ПКМ столу (F2 Display + classic fallbacks)
- [x] Цей ПК на столі → Properties (spot-check)
- [x] Files: This PC у корені; shell RMB
- [x] F3/F4 polish (New, rename, park minimize, no stack) — user OK 2026-10-11

**G1** (2026-10-11): full-trust пакетовані застосунки запускаються в sole-shell, UWP — ні (див. [Packaged apps](#packaged-apps-зі-start-g1)). Далі: [liteshell-plan.md](./liteshell-plan.md).
