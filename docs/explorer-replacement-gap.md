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
| Стрілки, type-ahead, Shift-діапазон | зроблено (крок 4 п.6, див. §2 «Стан … крок 4») | |
| Ctrl+Z | не зроблено | |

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

### Стан (2026-10-21, крок 3 з п.6) — `src/desktop_dragdrop.rs`

| Сценарій | Стан |
|---|---|
| Drop на шпалери | **зроблено**: `RegisterDragDrop` → наша `IDropTarget` пересилає в drop target теки Desktop (`SHGetDesktopFolder().CreateViewObject`) — copy/move за клавішами, віртуальні файли, ПКМ-меню роблять самі shell-обробники. Нові іконки — у точці drop (`arm_drop_place`, точка живе `PENDING_PLACE_TTL`, бо shell копіює асинхронно) |
| Drop на іконку теки / Кошика / exe / zip | **зроблено**: hit-test (`desktop::drop_spot_at`) → `SHBindToParent` + `GetUIObjectOf(IDropTarget)` елемента; без власного drop target (txt, This PC) — як на шпалери. Ціль підсвічується hover-рамкою |
| Drag-образ при drop ззовні | `IDropTargetHelper` (`CLSID_DragDropHelper`) |
| Іконку столу **на іконку** теки / програми / архіву (drag усередині столу) | **зроблено** (2026-10-21, після звіту «нічого не змінилось»): живий drag знав лише Кошик і бар. Тепер `drag_drop_item` (під перетягуваними іконками, кеш `accepts_drops`) підсвічує ціль, а відпускання віддає файли її `IDropTarget` (`desktop_dragdrop::drop_on_item`: `DragEnter` + `Drop` з Shift/Ctrl/Alt). Кошик — старий тихий шлях |
| Перетягнути іконку столу в інший застосунок | **зроблено (гібрид)**: поки курсор над столом / баром LiteShell — старий живий drag (рух іконок, pin на бар I3, Кошик). Щойно курсор над вікном **іншого процесу** — іконки повертаються на місця, далі `SHDoDragDrop` з тим самим data object, що й Ctrl+C. Повернення на шпалери під час цього drag — лише переміщення іконок (`self_drop`), без файлових операцій |
| `WM_DROPFILES` | лише запасний шлях, якщо `RegisterDragDrop` не вдався (`WS_EX_ACCEPTFILES` прибрано) |

Лог: `desktop dragdrop: OLE drop target registered`, `drag out — N item(s)`, `drag out done effect=…`,
`drop on Background / Item(…)`, `N item(s) into <тека> effect=…`. `effect=0` після переміщення — норма
(оптимізований move: ціль сама переносить файл).

**Smoke вживу 2026-10-21** через `scripts/ui-probe.ps1` (справжня миша, `SendInput`), усе ✅:
1. файл столу → іконка теки на столі: файл у теці, зі столу зник;
2. файл столу → вікно Explorer (`explorer /n`): переміщено в теку вікна;
3. файл столу → вікно Explorer → назад на шпалери: файл лишився, без копії, іконка на новому місці;
4. файл з вікна Explorer → іконка теки на столі: файл у теці.

### Стан (2026-10-21, крок 4 з п.6) — навігація клавіатурою на столі

Стрілки (найближча іконка в напрямку в межах 2:1 до осі — на краю стовпця стоїть, не стрибає по діагоналі),
Home / End (порядок читання: вниз по стовпцю, потім наступний), Shift+стрілки і Shift+клік — діапазон від
якоря в порядку читання, Ctrl+Shift додає, Ctrl+стрілки — лише фокус, Ctrl+Space — перемкнути фокусну,
набір літер (type-ahead, пауза 1 с; одна літера повторно — по колу). Пунктирна фокус-рамка (`DrawFocusRect`)
лише після клавіатури, клік мишею її гасить. Тести: `reading_order_*`, `arrows_*`, `home_end_*`,
`range_*`, `type_ahead_*`. Ctrl+Z — не зроблено.

## 3. P0/P1 — Files: launcher чи файловий менеджер?

`src/files.rs` + `paint_files_panel`: Known Folders + одна тека, відкрити / показати в Explorer / Властивості.
Немає: буфера, клавіатури, мультивиділення, drag-drop, сортування, введення шляху, пошуку, ескізів, вкладок.

**Рішення потрібне від автора.** Варіанти:
1. **Thin Explorer** (дешево, вже працює): Files лишається швидким launcher-ом, справжня робота — `explorer.exe /n,<тека>` (вікна тек у sole-shell відкриваються, Progman не перехоплює — C4.2).
2. **Власний менеджер** (дорого): повторити пункти 1–2 у egui + `IShellFolder`-навігацію. Сенс лише якщо thin Explorer неприйнятний (RAM / вигляд).

Рекомендація: (1) + у Files додати Ctrl+C / Ctrl+V / Del / F2 через той самий модуль `shell_clipboard`, що й для столу.

**Рішення автора (2026-10-22): Files — як Explorer, власний, без thin explorer.** Принцип проєкту: LiteShell
< 300 МБ на інтерфейс проти кількох ГБ `explorer.exe`, тож ролі робимо своїми, а не надбудовами над процесами
Windows. Зроблено: клік виділяє, Ctrl/Shift+клік — додати / діапазон, подвійний клік / Enter відкриває;
↑↓ PgUp/PgDn Home/End (Shift — діапазон), Ctrl+A, Ctrl+C / X / V (спільний з робочим столом
`desktop::paste_clipboard_into` — Cut переміщує; у власну теку — « - копія»; зайняте ім'я — вікно LiteShell «Замінити / Зберегти обидва / Пропустити / Скасувати», для тек «Об'єднати / Замінити повністю», «так само для решти» (`file_conflict`, 2026-11-03; кольори й контур шелу — `prompt_chrome`); RDP-віртуальні файли), Del / Shift+Del
(`desktop::delete_items`, з підтвердженням), F2, F5, Backspace / Alt+← (вгору — виділено теку, з якої вийшли);
ПКМ — меню оболонки для всього виділення. Клавіші ловляться до egui (`files_key`: egui-winit сам
перетворює Ctrl+C/X і губить Ctrl+V, коли в буфері файли); іменовані клавіші — за `logical_key`, літери — за
`physical_key`, модифікатори — з `ModifiersChanged`. Live: виділення / ↓ / Shift+↓ / Ctrl+C+V / Del / вхід і
вихід з теки ✅. **Теки у Files — за перемикачем `Settings::own_folder_windows` (за замовчуванням вимкнено, 2026-10-22:
автор — «підключимо, коли Files буде готовий до щоденної роботи»).** Увімкнено: `taskbar::shell_execute_open`
на справжній теці → `files::open_at` (стіл, Пуск, піни, «Цей ПК»), корені Files = «Цей ПК» (без рядка
`shell:MyComputerFolder`). Вимкнено — як і раніше, Explorer. Саме вікна тек тримали фабрику Explorer (248 МБ, 65+ потоків) —
прорахунок у [recycle-bin-own-estimate.md](./recycle-bin-own-estimate.md). Live: подвійний клік по теці на
столі → Files, нового `CabinetWClass` немає ✅. **2026-10-22, вигляд:** значки оболонки (кеш за типом; для exe / lnk / ico і коренів — за шляхом; до 24 нових за
кадр), колонки «Ім'я / Змінено / Тип / Розмір» (вузьке вікно — без «Тип», далі без дати), клік по заголовку —
сортування (повторно — навпаки; теки першими; виділення йде за шляхами), лише видимі рядки
(`ScrollArea::show_rows`: System32 ~4900 записів — без затримки, End — до останнього з прокруткою за зміщенням).
Після переходу за адресою фокус — у списку. Далі: кілька вікон Files, drag-drop, власний кошик, прибрати «У Explorer»,
тоді увімкнути `own_folder_windows`.

## 4. P1 — ролі Explorer, які треба перевірити або додати

| Роль | Стан у коді | Дія |
|---|---|---|
| Win+Стрілки (Snap), Win+M / Win+Shift+M, Win+Home | **зроблено 2026-10-21.** Live-перевірка: усі 6 чордів у sole-shell мертві (гарячі клавіші реєструє Explorer). Тепер `win_key_state` → `HostCmd::Window(WindowKey)` → UI → `src/window_snap.rs`: ←/→ половина робочої області з поправкою на невидимі рамки DWM (повтор у той самий бік — протилежна половина сусіднього монітора, інакше власний розмір), ↑ розгорнути, ↓ відновити / повернути розмір / згорнути, Home — згорнути інші (вдруге — повернути), M / Shift+M, Shift+←/→ — на сусідній монітор. Усе асинхронно (`ShowWindowAsync`, `SWP_ASYNCWINDOWPOS`). Live через `ui-probe`: ← ↑ ↓ Home M Shift+M ✅ | Win+↑ на половині → чверть (Win11) — не зроблено |
| Win+I, Win+P, Win+V, Win+Pause, Win+D | **зроблено 2026-10-21.** Усі були мертві (реплей у систему, обробника нема). Win+I → хаб налаштувань LiteShell; Win+P → вікно «Дисплей» з новою карткою «Проєкція» (`display_settings::set_projection` = `SetDisplayConfig(SDC_APPLY \| SDC_TOPOLOGY_*)`, поточна — `QueryDisplayConfig(QDC_DATABASE_CURRENT)`; у RDP-сеансі топологія невідома); Win+Pause → `sysdm.cpl`; Win+D — `window_snap::show_desktop`; Win+V — **власний журнал буфера** `src/clip_history.rs` + `PopoutId::ClipHistory` (25 записів у пам'яті: текст і списки файлів; приватне — `ExcludeClipboardContentFromMonitorProcessing` / `CanIncludeInClipboardHistory`=0 — не зберігається; ↑↓ Enter Del Esc; вибір → у буфер і Ctrl+V у вікно, над яким відкрито). Live: Win+V → ↓ → Enter вставив старіший запис у тестове поле, двічі ✅. Фокус flyout-ів: `force_keyboard_focus` тепер робить `hotkey::unlock_foreground()` (порожній ввід миші) перед `SetForegroundWindow` — без нього Windows відмовляла, коли останній ввід ішов від іншого процесу | Win+K (Cast), Win+, — skip |
| Alt+F4 на столі → діалог вимкнення | **зроблено 2026-10-21**. Знайдено баг: без `WM_CLOSE` у `desktop_wndproc` Alt+F4 на столі **знищував вікно столу** (`DefWindowProc`). Тепер `WM_CLOSE` ігнорується (перевірено: стіл живий після `WM_CLOSE`), Alt+F4 — меню по центру робочої області: Завершити роботу (типово) / Перезавантажити / Сон / Вийти / Заблокувати (`shutdown.exe`, `SetSuspendState`, `LockWorkStation`) | меню вживу не відкривалось (ризик випадкового вимкнення) |
| Безпечне вилучення USB | **зроблено 2026-10-21** — `src/removable.rs`: літера → `IOCTL_STORAGE_GET_DEVICE_NUMBER` → диск серед `GUID_DEVINTERFACE_DISK` → батьківський вузол → `CM_Request_Device_EjectW` (veto називає програму). Диски тепер у коренях Files («Мітка (E:)»), USB / знімні — з кнопкою «⏏»; вилучення у фоновому потоці, результат — діалог LiteShell | **вживу не перевірено** (немає підключених USB-дисків) |
| AutoPlay при вставці носія | **зроблено 2026-10-21**: `WM_DEVICECHANGE` / `DBT_DEVICEARRIVAL` (`DBT_DEVTYP_VOLUME` розсилається всім top-level вікнам — його отримує стіл) → знімний том → вікно Files на його корені (`files::open_at` → `UserEvent::OpenFilesAt`) | вживу не перевірено; налаштування «що робити» — ні |
| «Відкрити за допомогою» | **зроблено 2026-10-21** — `src/open_with.rs`, `PopoutId::OpenWith`. Корінь бага «вікно за межами екрана»: `.bmp` → «Фотографії» (пакетний, `DelegateExecute`) не активується без Explorer → Windows падає в `OpenWith.exe -Embedding`, а той відкривається **порожнім** у (0,0) як tool-вікно (без кнопки в барі). Тепер: (1) файли з LiteShell (стіл, Files) з пакетною типовою програмою йдуть через її **аліас виконання** (`%LOCALAPPDATA%\Microsoft\WindowsApps\<family>\*.exe` — ідентичність пакета через звичайний `CreateProcess`; так стартує Paint, Блокнот, …); без аліасу або без асоціації — власне вікно: `SHAssocEnumHandlers` (рекомендовані окремим проходом), пакетні без аліасу — неактивні з підказкою, «Інша програма…» (`IFileOpenDialog`), «Завжди … (у LiteShell)» → `open-with.json`; (2) ПКМ на файлі столу → «Відкрити за допомогою…»; (3) ~~`SetWinEventHook(EVENT_OBJECT_SHOW)` закриває кожне вікно класу `Open With` процесу `OpenWith.exe`~~ — **2026-11-04:** закривати без заміни лишало Властивості «Змінити…» і «Вибрати іншу програму» без вікна. Тепер шел сам обслуговує COM-клас `Execute Unknown` `{e44e9428-…}` (`open_with_com.rs`, `CoRegisterClassObject`, без запису в реєстр): `IOpenWithLauncher::Launch` (діалог API `SHOpenWithDialog` — Властивості, `OpenAs_RunDLL`) і `IExecuteCommand` + `IObjectWithSelection` (`DelegateExecute` меню) → вікно LiteShell; `OpenWith.exe` не стартує. Без шелу — системне вікно, як раніше. **2026-11-05, «Змінити…»:** `Launch` з прапорцями `0x4004` (Властивості) — режим «Програма для файлів цього типу»: клік не відкриває файл, а призначає програму — і в LiteShell (`open-with.json`), і в самій Windows (`user_choice.rs`: `UserChoice` з хешем; `IAssocHandler::MakeDefault` повертав `S_OK` і нічого не міняв). Хеш — MD5 + два проходи змішування (схема SetUserFTA), перед записом звіряється з наявними `UserChoice` (145/145 на цій машині); `UserChoiceLatest` (новий, непублічний хеш Windows 11) для типу видаляється — без нього Windows читає `UserChoice`. ProgId: свій ProgId типу з тим самим exe, інакше `Applications\<exe>` (за потреби створюється в HKCU). `.pdf` / `http(s)` захищає драйвер UCPD — там лишається вибір LiteShell. Live: `.zip` → `Applications\7zFM.exe`, `AssocQueryString` → 7zFM, Властивості «Застосунок: 7-Zip File Manager» ✅. Live: `rundll32 shell32.dll,OpenAs_RunDLL test.zip` → вікно LiteShell ✅, `OpenWith.exe` 0 ✅. Live через `ui-probe`: подвійний клік на `.bmp` → вікно (15 програм) → Paint відкрив файл ✅; системний діалог закрито < 1 с ✅ | пакетні застосунки **без** аліасу («Фотографії») у sole-shell не запускаються — `ActivateForFile` не перевірявся **2026-10-22, баг архівів:** `.zip` (типова — сам Explorer, «Стиснута тека», AUMID `Microsoft.Windows.Explorer`) потрапляв у вибір як «пакетна без alias»; тепер відкривається звичайним ShellExecute. Вибір програми з exe (7-Zip, Explorer) — пряме `exe "файл"` (Explorer — `/n,`), а не `IAssocHandler::Invoke`: той повертав `0x80070483` / `E_UNEXPECTED` і блокував потік UI. Системне підменю «Відкрити за допомогою» в меню оболонки (Files, стіл) замінено пунктом LiteShell (`shell_ops::replace_open_with_submenu`) — його «Вибрати іншу програму» вело в мертвий `OpenWith.exe`. Live: .zip подвійним кліком → вікно архіву; ПКМ → «Відкрити за допомогою…» → 7-Zip → `7zFM` за ~1,1 с ✅ |
| Перетягування вікна до краю (Aero Snap) | **зроблено 2026-10-21** — `src/drag_snap.rs`. Live: без Explorer системного snap немає (вікно їде за край). Своє: `EVENT_SYSTEM_MOVESIZESTART/END` + `EVENT_OBJECT_LOCATIONCHANGE` лише процесу вікна, що тягнуть; край ліворуч/праворуч — половина, кути (96 DIP від верху/низу) — чверть, верх — розгорнути; верх посередині — **панель макетів** (½|½, ⅔|⅓, ⅓×3, ½ + дві ¼, ¼×4): наведення на клітинку — прев'ю зони, drop — туди. Прев'ю — layered-вікно кольору акценту (alpha 96, скруглене), панель — GDI. Вікно, поставлене в зону, пам'ятає власний розмір (`window_snap::remember_zone`): Win+↓ або drag геть повертає його. Live через `ui-probe`: лівий край → половина ✅; панель → ліва третина ✅ **Помічник макета** (2026-10-25, `src/snap_assist.rs`): вікно стало в зону (край, кут, клітинка панелі, Win+←/→) — у першому вільному слоті макета з'являються інші відкриті вікна (живі мініатюри DWM `DwmRegisterThumbnail`, значок і назва; згорнуті — значком); клік / стрілки + Enter ставить вибране в слот і переходить до наступного, Esc або клік деінде — закрити. Звичайне Win32-вікно на UI-потоці, без egui-поверхні | Win11-підказка «перетягніть сюди» біля кнопки розгортання — ні |
| Alt+Tab (власний, `switcher.rs`) | **перевірено 2026-10-21**: показ за логом — медіана 28 мс, макс. 80 мс (15 вимірів), список вікон 0–2 мс; DWM-мініатюри перевикористовуються, властивості оновлюються лише при зміні rect; порядок — z-order `EnumWindows` | відмінність від Windows: згорнуті вікна йдуть у кінець (z-order, не історія активацій). Оптимізувати нема чого. 2026-11-03: з вікном вищої цілісності попереду (Диспетчер завдань, Steps Recorder з uiAccess) хук не викликається — Alt+Tab / Alt+Shift+Tab ще й зареєстровані гарячі клавіші (`hotkey.rs`), перемикач тоді бере фокус (інакше вікно попереду ховає стан Alt і перемикання спрацьовувало відразу), відпускання Alt — опитування лише на час перемикача, Esc — тимчасова гаряча клавіша. Активне вікно завжди перше в списку (z-order ставив «поверх усіх» попереду, і перший Alt+Tab вибирав активне вікно); вибір перемикача ніколи не згортає (`taskbar::switch_to`). Вікна вищої цілісності: відновлення — `SwitchToThisWindow`, закриття — `EndTask` (UIPI відмовляє ShowWindow / WM_CLOSE) |
| Панель під повноекранним вікном (`fullscreen.rs`) | 2026-11-03: активне вікно на весь монітор (гра, RDP, відео F11; не розгорнуте вікно з заголовком) — панель того монітора виходить з topmost під нього, після — знову topmost; без опитування: WinEvent переднього плану + зміни розміру лише потоку активного вікна (F11); перевірено вживу | ABN_FULLSCREENAPP іншим AppBar не шлемо |
| AppBar-протокол для чужих застосунків (`ABM_GETTASKBARPOS`, `ABM_QUERYPOS`) | **зроблено 2026-10-21** — `src/appbar_host.rs`: `WM_COPYDATA dwData=0` → `APPBAR_COMMAND` (64 Б, як ReactOS); вхід `QUERYPOS/SETPOS` і всі відповіді — через спільну пам'ять викликача (`SHLockShared`). GETTASKBARPOS (rect + край бару), GETSTATE (`ALWAYSONTOP` [+`AUTOHIDE`]), GETAUTOHIDEBAR(EX), QUERYPOS/SETPOS (стек під бар на його краю, обрізка на інших), NEW/REMOVE. Live через справжній `SHAppBarMessage` з PowerShell ✅. `work_area::native_taskbar_pos` ігнорує відповідь власного процесу | сповіщення `ABN_POSCHANGED` чужим appbar при русі бару — не зроблено |
| Балуни `NIF_INFO` (старі сповіщення трею) | **зроблено 2026-10-21**: `tray.rs` читає `szInfo` / `szInfoTitle` / `dwInfoFlags` (wire 288 / 804 / 932) з `NIM_ADD`/`NIM_MODIFY` → `UserEvent::Balloon` → тост `PopoutId::Balloon` біля області статусу **без фокусу** і без закриття відкритих flyout-ів; 9 с (під курсором — не зникає), клік по тосту → `NIN_BALLOONUSERCLICK`, × / таймаут → `NIN_BALLOONTIMEOUT`, показ → `NIN_BALLOONSHOW`, порожній `szInfo` прибирає. Live через `NotifyIcon.ShowBalloonTip` з PowerShell: програма отримала `shown, closed` і `shown, clicked` ✅. Попутно: `NIM_MODIFY` без `NIF_TIP` скидав підказку іконки до імені exe — тепер зберігається | звук / quiet hours / `NIIF_USER`-іконка — ні |
| Позиція значка трею для програм (`Shell_NotifyIconGetRect`) | **зроблено 2026-11-02** — `tray.rs` відповідає на `WM_COPYDATA dwData=3`: запит — magic, 1 (лівий верхній кут) / 2 (**розмір**, не правий нижній кут), cbSize, 4 байти, hWnd, uID, GUID; відповідь `MAKELONG`. Прямокутники з кадру панелі: значок на панелі → значок у відкритій панелі переповнення → шеврон. Live (`Shell_NotifyIconGetRect` з PowerShell): з закритою панеллю — шеврон 54×54, з відкритою — клітинка значка (знімок збігся) ✅. Спливні вікна програм із трею більше не ставляться навмання | — |
| Клік по значку трею як в Explorer | **зроблено 2026-11-02**: подвійний клік передається як `WM_LBUTTONDBLCLK` + up (раніше — два одинарні; µTorrent 2.2.1 відкривається лише подвійним). Лівий клік більше не робить вікно програми активним (`SetForegroundWindow` лише для ПКМ-меню; для лівого — `AllowSetForegroundWindow`). Live: µTorrent з прихованого / згорнутого стану відкривається подвійним кліком у панелі переповнення ✅ | — |
| Тости WinRT у sole-shell | **зроблено 2026-10-22.** Live: без Explorer спливаючих тостів не малює ніхто — `ShellExperienceHost` не запущений, а `ShellHost` (і живий, і заморожений) їх не показує; тости лише потрапляють в історію (`UserNotificationListener` = `Allowed`, видно й чужі, напр. OpenCode). Тепер `notifications::watch`: потік раз на 2 с порівнює історію (`NotificationChanged` для unpackaged не приходить), нові → `UserEvent::Toast` → вікно балуна (`callback` 0 — програмі трею нічого не шлеться). Поважає `NOC_GLOBAL_SETTING_TOASTS_ENABLED`=0 і `Enabled`/`ShowBanner`=0 програми; ті, що були до старту, не вискакують. Клік → `shell:AppsFolder\<AUMID>` (запуск програми; аргументів активації тосту listener не дає). Live: тест-тост показано за ~20 мс після появи в історії Доопрацьовано: черга (тост, що прийшов під час показу іншого, чекає своєї черги, макс. 5); свій «Не турбувати» (`Settings::toasts_quiet`, пілюля в заголовку «Сповіщення» календаря) — тости лише в історію; відкритий календар оновлюється одразу; клік по запису історії → програма-відправник (`ToastEntry::aumid`). Live: 3 тости поспіль показано по черзі по 9 с | кнопки / зображення тостів; системний Focus Assist не читається (свій «Не турбувати» замість нього) |
| Public Desktop, «показувати приховані» | **зроблено 2026-10-21.** `scan_desktop_files` зливає `FOLDERID_Desktop` + `FOLDERID_PublicDesktop` (ярлики «для всіх користувачів»; при збігу імені лишається свій), обидві теки під `SHChangeNotifyRegister`. ПКМ → Вигляд → «Приховані елементи» (`show_hidden_files` у `desktop-layout.json`): Hidden і dot-файли видно, Hidden+System (`desktop.ini`) — ніколи. Live: 14 ярликів Public Desktop стали у вільні клітинки | видалення / перейменування в Public Desktop — через UAC оболонки (не перевірено) |
| Кошик: очистити / відновити | **перевірено 2026-10-21.** ПКМ на «Кошику» — меню оболонки з «Очистити кошик». Знайдено регресію: подвійний клік відкривав «Відкрити за допомогою» з 0 програм (`open_with::open_file` ловив `shell:RecycleBinFolder`) — шляхи `shell:` / `::` тепер мимо. Відкриття → тонке вікно Explorer «Кошик» (вихідне розташування, дата; «Відновити» в його меню), з'являється на барі | **зроблено 2026-11-04:** Кошик — місце у Files (`recycle.rs`: `IShellFolder` кошика + `undelete`, видалення назавжди парою `$R`/`$I`); Explorer не відкривається |
| Пошук файлів (Win+S) | лише ярлики | skip або Windows Search через `ISearchFolderItemFactory` |
| Default apps / «Відкрити за допомогою» | `ms-settings:defaultapps` мертвий | `OpenWith.exe`; сторінка default apps — skip |
| Зміна DPI / Night light | blocked / нема | later |

## 4a. Win+A відкривав стокову панель, клавіатура «залипала» (розслідування 2026-10-21)

Симптом від користувача: Win+A «при якомусь збігу обставин» відкриває стокову панель Windows (Wi-Fi /
BT), після чого ввід «наче затиснута клавіша». Діагностика (мітка `PROBE_MAGIC`, лог хука `probe key …
late=…`, сторож `hotkey: hook callback stuck …` / `hook_stuck`) показала **кілька незалежних причин**:

| # | Причина | Виправлення |
|---|---|---|
| 1 | `force_keyboard_focus` (показ flyout-а з фокусом) робив `AttachThreadInput(потік_активного_застосунку, UI)`. Посеред чорда система після цього тримала key-up-и **1,7–2,6 с**; за цей час `ShellHost.exe` відкривав `ControlCenterWindow` (стокові Quick Settings), а `win_key_state` вважав Win затиснутим | приєднання до чужого потоку прибрано. Права на передній план — **синхронно в колбеку хука** (`grant_foreground` = `AllowSetForegroundWindow(ASFW_ANY)` до `wake_ui`; раніше це був `PostMessage` хосту, і UI міг викликати `SetForegroundWindow` раніше). Після цього Win+A × 4 — показ / ховання / … без затримок, без `ShellHost`; Пуск і Run отримують фокус і каретку |
| 2 | Shift / Ctrl не звірялись з ОС (Alt — так): загублений key-up лишав біт, і Win+A переставав бути «своїм» → `ReplayChord` у систему → стокова панель | `WinKeyMachine::sync_modifiers` на кожну клавішу (`GetAsyncKeyState`); Win+(модифікатори)+A більше ніколи не реплеїться |
| 3 | Реплеєний Win, чий key-up загубився, лишав Win затиснутим **в ОС** | якщо ОС бачить LWin↓, а LiteShell нічого не винна — `ReplayChordWinUp` |
| 4 | Стан чорда «Win затиснутий» міг висіти назавжди (хук пропустив key-up) | таймер хоста 2 с: > 4 с без жодної клавіші при не-idle стані → скидання машини (+ віддати Win) і перевстановлення хука; idle — перевстановлення раз на 30 с, лише коли ≥ 1 с не було клавіш (`REHOOK_QUIET_MS`: перевстановлення посеред вводу губило клавішу) |
| 5 | Файлові записи логу в потоці хука (`SHGetKnownFolderPath` + open/append на кожен рядок) | `logutil::info_async` — окремий потік-писар; `SendInput` хука — окремий потік-інжектор (порядок збережено) |
| 6 | Старт: `taskkill /IM msedge.exe /T /F` синхронно в UI-потоці — **~35 с** «мертвого» бару й Win при кожному запуску | Toolhelp + `TerminateProcess` у фоновому потоці; старт ≈ 0,7 с |
| 7 | Стоковий `ControlCenterWindow` / інші вікна `ShellHost.exe` при активації | `ForeignWindowActivated` → `slim_hosts::rehide_shellhost_surfaces` + запит перевстановлення хука, flyout-и LiteShell не закриваються |
| 8 | Попри все Win+A іноді доходив до `ShellHost.exe` (поки фокус у вікні LiteShell, хук не викликається), а приховати `ControlCenterWindow` не вдавалось (`hid 0`); вбити процес марно — `sihost` перезапускає його за ~1 с | `slim_hosts::freeze_shellhost`: процес **призупинено** (`NtSuspendProcess`) на весь час роботи LiteShell — стокові Quick Settings / центр сповіщень не відкриваються взагалі; клавіатурного хука в нього немає, ввід не гальмує (20 клавіш за 3 мс). Перезапущений — заморожується на тику rehide. Вихід LiteShell / відкат на Explorer / вимкнення декларатора → `release_shellhost` (Terminate, `sihost` піднімає свіжий; resume програв би накопичені Win+A). `restore-explorer-shell.ps1` теж його прибиває |
| 9 | (тимчасовий, прибрано в #10) Обхід «самотній Win у сфокусованому flyout-і» спрацьовував на синтетичному Win від winit (Win з Win+A, яким flyout відкрито) і на Win, який хук уже обробив, — Пуск відкривався замість Quick Settings | ігноруються `is_synthetic` і Win, якщо хук бачив клавішу за останні 250 мс (`hotkey::hook_saw_key_within`) |
| 10 | **Корінь «хук мовчить, поки вікно LiteShell у фокусі».** winit за замовчуванням (`DeviceEvents::WhenFocused`) реєструє клавіатуру для raw input (`RIDEV_DEVNOTIFY`), поки його вікно у фокусі, — і тоді Windows **не викликає `WH_KEYBOARD_LL` цього ж процесу** взагалі, коли на передньому плані будь-яке вікно LiteShell (Пуск, Quick Settings, навіть робочий стіл). Win-чорди йшли в систему: повторне A при затиснутому Win не закривало Quick Settings, відпускання Win відкривало Пуск, стокова панель | `event_loop.listen_device_events(DeviceEvents::Never)` (device events LiteShell не використовує). Перевірено: probe-клавіші при сфокусованому Пуску — 0 → 4 з 4; Win↓ A A A Win↑ → показ / ховання / показ, Пуск не відкривається; набір у пошуку Пуску працює. Обхід «самотній Win у сфокусованому flyout-і» прибрано |
| 11 | Win+D нічого не робив: LiteShell реплеїв його в систему, а без Explorer обробника немає. Окремо — **UIPI**: поки на передньому плані вікно з підвищеними правами (Диспетчер завдань, адмін-консоль), Windows не викликає `WH_KEYBOARD_LL` процесу без підвищення взагалі (і не пропускає туди синтетичний ввід — тести `keybd_event` тут не показові) | `WindowKey::ShowDesktop` (`window_snap::show_desktop`: згорнути всі, якщо щось відкрите, інакше повернути згорнуті Win+D / Win+M). Запасні `RegisterHotKey` на хості хука (Win+D/E/R/S/M/Shift+M/Tab; Win+A тримає заморожений ShellHost) — спрацьовують лише коли хук не викликаний; коли викликаний, він поглинає чорд першим. Вікна підвищених процесів Win+D / Win+M не чіпають і не рахують відкритими (згорнути їх UIPI однаково не дає). Одиночний Win над підвищеним вікном Пуск не відкриває — гарячу клавішу на голий Win не зареєструвати |

Попутно: у Пуску без результатів пошуку кнопка «Показати приховані значки» показується двічі.

## 5. P2 — якість відмальовки та логів

**2026-10-22, прозорість вікон:** «Прозорість вікон» робила прозорим усе вікно (layered `LWA_ALPHA`) і не опускалась
нижче 70 %. Тепер плаваючі вікна зі змінним розміром (Files, Personalize, Дисплей, Оновлення, Панель керування) —
прозорі winit-вікна, альфа лише заливки фону (`bar_body(popout_opacity)`), 0–100 %; при 0 % — власний контур
(1 px) і непрозорий вміст. Причини, чому не працювало: GL-конфіг без альфи (`with_transparency(false)` для всіх
вікон), тінь winit (`with_undecorated_shadow` розширює рамку DWM у клієнт) і заокруглення DWM — для таких вікон
вимкнено (кути заокруглює рамка egui). **Виправлено 2026-10-22:** справжньою причиною був лише GL-конфіг без альфи; тінь і заокруглення DWM повернуто (без них кольорова рамка DWM була квадратною і перекривалась шапкою). «Додатковий фон» (картки, кнопки, шапка — `elevated` / `caption` / `hover` і заливки віджетів egui) тепер теж масштабується видимістю (`chrome::with_surface_alpha`, `apply_style_alpha`). Підписи: «Видимість панелі», «Видимість вікон». Personalize розкладено на вкладки: Фон / Стіл / Оформлення / Віджети / Панель.

**2026-10-21, аудит попапів (150 %, знімки `ui-probe`):** Wi-Fi, календар, трей, мова — без
обрізань. Гучність: шестерня все ще виходила за край — поле значення «100» ширше за
`interact_size.x`; прибрано (`show_value(false)`, рівень — великий напис над смугою), повзунок = свій
слот. Лог: `audio probe` пишеться лише при зміні помилки; `liteshell.log` > 8 МБ при старті →
`liteshell.old.log`.

**2026-10-21, аудит, другий прохід (кліками):** гучність ✅ (шестерня в межах), Bluetooth ✅, Win+X ✅
(нижній рядок під прокруткою — так і задумано), Пуск — **виправлено**: тайли тек росли з кількістю
значків (2×2 / 3×3 / 4×4 → ×1 / ×1.12 / ×1.22), у рядку — різна висота й «стрибаючі» підписи; тепер один
розмір на всю сітку (найбільший, як і ширина меню). Сховання Bluetooth за 130 мс не відтворилось —
у `ForeignWindowActivated` тепер лог `ui foreign activate … class=… exe=… closes [...]`, якщо flyout
закриє чуже вікно.

**Синтетичні Win-чорди (`ui-probe chord`) ненадійні:** діагностика хука (`probe key vk=… flags=…`, лише
для подій з міткою `PROBE_MAGIC`) показала, що після чорда, який відкриває flyout **з фокусом**
(Win+A / Win+R / Win+X), key-up подій (A↑, Win↑) хук отримує лише тоді, коли flyout ховається — до того
`lwin_held` лишається true, і наступний чорд перетворюється на перемикач. `keybd_event` повертається
миттєво. З фізичною клавіатурою не відтворено — **перевірити руками**: Win+A, відпустити, ще раз Win+A
(має закрити), і набір тексту в Run після Win+R. Для аудиту flyout-и відкривались кліками.

**2026-10-21, Files:** «Перейти» й «У Explorer» обрізані справа, рядки заходили під край. Причина: поле
шляху `available − 72`, а кнопка з відступами ≈ 94 DIP — рядок ширший за вікно розтягував увесь вміст.
Тепер кнопка фіксована (`add_sized` 96 DIP), поле = решта − проміжок − поле TextEdit. Перевірено знімком.

1. **Аудит усіх попапів** після п.0 на 100 / 125 / 150 % DPI: Wi-Fi, BT, Quick Settings (ліміт 360×480), Battery, Language, WinX, Calendar, Update, Personalize, Display, Files. Шукати: ліміт `popout_fit_limits` < вмісту, `add_sized` із сумою ширин > `available_width`, `min_size(available_width)` поряд зі смугою.
2. Правило для нових панелей: ширини рядів рахувати через `ui.spacing().item_spacing`, не магічні числа; не ставити ліміт висоти ближче ніж «вміст + 2×PAD_PANEL».
3. Лог: `audio probe: GetDefaultAudioEndpoint: Element not found` — ~20 тис. рядків (немає пристрою виводу) → логувати на зміну стану. Ротація `liteshell.log` при старті (> 8 МБ → `.old`) у `logutil::init`.
4. Іконка Cut, hover / фокус-рамка на столі для клавіатурної навігації.

## 6. Порядок робіт

1. ✅ Модуль `src/shell_clipboard.rs`: `IDataObject` з PIDL-ів, `set_files(paths, cut)`, `get_files() -> (paths, cut)`. Тести: round-trip через реальний буфер (як `windows_update::policy_round_trip_in_hkcu`).
2. ✅ Стіл: Ctrl+C / X / A, Enter, Esc, F5, Shift+F10 / Menu, Alt+Enter; Ctrl+V з move. → smoke у sole-shell (ще не проганявся).
3. ✅ OLE drag-drop столу (`SHDoDragDrop` + `IDropTarget`), `WM_DROPFILES` — лише запасний (smoke вживу ще не проганявся).
4. ✅ Клавіатурна навігація (стрілки, type-ahead, Shift-діапазон).
5. ✅ Live-матриця п.4: Win-чорди, Alt+F4, AppBar, «Відкрити за допомогою», drag-snap з панеллю макетів, USB-вилучення, AutoPlay, балуни `NIF_INFO`.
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

## Етап 5 — Explorer не відкривається (2026-11-06)

- **5.1 Files замість Explorer:** у Files немає «У Explorer» (кнопка, пункт меню, `files::open_in_explorer`, `BarCmd::FilesOpenExplorer`); «Відкрити розташування файлу» (`taskbar::open_file_location`) — Files з теки файлу, файл виділено (Files-хост: `OpenFilesAt` з файлом); «Цей ПК» (`open_explorer_home`) — корені Files; теки інших програм завжди у Files (`own_folder_windows` увімкнено назавжди, перемикач у налаштуваннях прибрано, обробник `Directory` / `Drive` реєструється на старті). Клас `Folder` свідомо не перехоплюється: так відкриваються й віртуальні теки (Панель керування, Кошик), яких Files не показує. Дозвіл «наступне вікно Explorer — залишити» (`explorer_takeover::allow_next`) прибрано: LiteShell більше не відкриває Explorer сам.
- **5.2 Останні сторінки через тонкий Explorer:** `explorer.exe` на теці Панелі керування (`{26EE0668-…}`, `{5399E694-…}`, `shell:ControlPanelFolder`) — хаб LiteShell (`cpl::open_hub`), на Персоналізації (`{ED834ED6-…}`) — сторінка «Персоналізація», принтери / Bluetooth / шрифти — їхні сторінки; `cpl_folder_page` (тонкий Explorer для `powercfg` / `ncpa` / `appwiz` / `firewall`) видалено — це сторінки LiteShell.
- **5.3 Віджети й Copilot** (сторінка «Віджети й Copilot», `builtin_apps.rs`): віджети — пакет `MicrosoftWindows.Client.WebExperience` видаляється для користувача (`Remove-AppxPackage`, без прав; повернути — Store «Windows Web Experience Pack»), `Widgets.exe` / `WidgetService.exe` закриваються, політика `Dsh\AllowNewsAndInterests=0` HKCU і (UAC, `--builtin-admin`) HKLM. Copilot — «повністю вимкнути»: `WindowsCopilot\TurnOffWindowsCopilot=1` HKCU + HKLM (UAC), `Shell\Copilot\AppBkgnd=0`, кнопка прихована, запущений `copilotapp.exe` / `copilotapp_proxy.exe` закривається (`copilot-runtime` — GitHub Copilot редактора — не чіпається), `ms-copilot:` не відкривається (`open_special_uri`); «Дозволити знову» повертає політики; «Видалити застосунок» — власний деінсталятор Copilot (`UninstallString`, сам просить UAC). Клавіша Copilot / Win+C без Explorer нічого не відкривають.
- **Пошук:** Win+S (і з прихованою кнопкою), Win+X «Пошук», `ms-search:` / `search:` / `search-ms:` у шелі — власний пошук LiteShell (`shell_ops::is_search_uri`, `set_search_opener`), SearchHost не кличеться.
- **Запобіжник:** `slim_hosts::freeze_stray_hosts` — SearchHost / StartMenuExperienceHost / Widgets / WidgetService / SearchApp, якщо щось їх запустило, заморожуються (`NtSuspendProcess`) і віддають робочий набір (`SetProcessWorkingSetSize(-1,-1)`); у журнал — хто запустив (батьківський процес). Перевірка — на показ UWP-вікна (`Windows.UI.Core.CoreWindow` → `bar_events::HOSTS`) і в такті обслуговування, без опитування процесів. Заморожений ShellHost теж віддає пам'ять (наживо: робочий набір 0 МБ, приватні 34 МБ у файлі підкачки).
- **Відкат:** `restore_all_for_explorer` і `restore-explorer-shell.ps1` знімають обробник тек Files, завершують заморожені хости (Windows запускає нові за потреби). Видалені віджети й політики Copilot — вибір користувача, відкатом не повертаються (сторінка «Віджети й Copilot» → «Дозволити Copilot знову», Store — віджети).
- **Політика віджетів і UCPD:** значення `Dsh\AllowNewsAndInterests` Windows захищає драйвером UCPD: запис відхиляється навіть процесу адміністратора (`elevated=true`, `WIN32_ERROR(5)` на `RegSetValueExW`; ключ створюється). Задати її може лише групова політика (gpedit: Компоненти Windows → Віджети → «Дозволити віджети»). Сторінка не вважає це помилкою — без пакета віджети не запускаються — і дає кнопку редактора групової політики.
- **Phone Link:** окремий перемикач на сторінці «Віджети й Copilot» (`slim_hosts::GROUP_PHONE`, журнал): фонова робота `Microsoft.YourPhone` / `MicrosoftWindows.CrossDevice` вимкнена, `Mobility\CrossDeviceEnabled=0`, `CrossDeviceResume\Configuration\IsResumeAllowed=0`, процеси `PhoneExperienceHost` / `CrossDeviceService` / `CrossDeviceResume` закриваються; зняти прапорець — журнал повертає точно попередні значення. HKCU, без прав адміністратора.
