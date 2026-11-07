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
| Звук / Sound | Обладнання / Hardware | `mmsys.cpl` → LiteShell «Звук» (`open_classic`) |
| Електроживлення / Power Options | Обладнання | LiteShell: `OpenPower` (`power_page.rs` + `ui/sys_pages.rs`) |
| Клавіатура / Keyboard | Обладнання | `main.cpl,@1` → LiteShell «Миша й клавіатура» |
| Миша / Mouse | Обладнання | `main.cpl` → LiteShell «Миша й клавіатура» |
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
| Програми за замовчуванням / Default Programs | Програми | LiteShell: `OpenDefaults` (`defaults_page.rs`) |
| Безпека й обслуговування / Security and Maintenance | Система | LiteShell: `OpenSecurity` (`security_page.rs`); `wscui.cpl`, `windowsdefender:` теж сюди |
| Система / System | Система / System | `msinfo32.exe` |
| Перегляд подій / Event Viewer | Система | `eventvwr.msc` |
| Служби / Services | Система | `services.msc` |
| Керування комп'ютером / Computer Management | Система | `compmgmt.msc` |

Прибрано зі списку (лише редірект у Settings): Folder Options, Indexing Options, Sync Center, Work Folders, BitLocker, Backup and Restore, Recovery, Troubleshooting, Storage Spaces, Ease of Access, Speech Recognition, Windows Update, Windows Security, Security and Maintenance, Notification Area Icons, AutoPlay. «Адміністрування» (`shell:Administrative Tools` відкривав Explorer) замінено окремими консолями.

## Власні сторінки (етап 4)

Одне плаваюче вікно `PopoutId::SysPage` (`LiteShellSysPage`, 560×760 DIP) показує сторінку `SysPage` — сторінки-теки Explorer (`powercfg` / `ncpa` / `appwiz` / `firewall`, принтери, шрифти) переходять у нього по черзі. Вікно показується лише після першого читання (`show_when_loaded`) — інакше воно центрується для «Читання…» і, вирісши, виходить за екран.

**Електроживлення** (`power_page.rs`, powrprof напряму, без прав адміністратора для схем):
- схеми: список, «Зробити активною» (або подвійний клік), «Створити копію…» (`PowerDuplicateScheme` + назва), «Перейменувати…», «Видалити» (не активну; вбудовані Windows не дає), «Типові значення» (`PowerRestoreIndividualDefaultPowerScheme`), «Відновити всі схеми»; параметри показуються для вибраної схеми, не лише активної;
- «Режим живлення» (overlay: ефективність / збалансований / продуктивність) — лише при активній «Збалансованій», як у Параметрах; виклики `PowerGet/SetActiveOverlayScheme` беруться з `powrprof.dll` через `GetProcAddress` (їх нема в `powrprof.lib`);
- «Екран і сон»: дисплей, сон (лише якщо S1–S3 / AoAC є), гібернація (якщо є S4 і `hiberfil.sys`) — вибір як у класичній сторінці (1 хв … 5 год, «Ніколи»), нестандартне значення лишається в списку; стовпці «від батареї / від мережі» лише з батареєю, без неї одне значення пишеться для обох;
- «Кнопки живлення та кришка»: кнопка живлення, кнопка сну (якщо є), кришка (якщо є), пароль під час пробудження;
- «Завершення роботи» (HKLM, UAC через `liteshell.exe --power-admin <op>`): гібернація (`powercfg /hibernate`), швидкий запуск (`HiberbootEnabled`), «Сон» / «Гібернація» / «Заблокувати» у меню живлення (`FlyoutMenuSettings`). Меню живлення LiteShell (Alt+F4 на столі, Win+X) їх виконують; «Завершити роботу» з увімкненим швидким запуском — `shutdown /s /hybrid`, як у Windows;
- «Додаткові параметри»: усе дерево схеми (`PowerEnumerate`), приховані (`ATTRIBUTE_HIDE`) — за прапорцем, пошук; вибір — за індексом можливого значення (`powercfg /q` «Possible Setting Index»; `PowerReadPossibleValue` — внутрішній код, не те, що пишеться), діапазон — `DragValue` з одиницями, а лічильники секунд — двома полями «хв» і «с»; «Класичний діалог…» — `powercfg.cpl,,3` (справжній діалог, у sole-shell працює).

Маршрути: рядок хабу, Win+X «Параметри вимкнення», будь-який `shell_ops::open_classic("powercfg.cpl")` без параметрів (`power_page::open`; без UI в процесі — класичний шлях).

**Мережеві підключення** (`network_page.rs` + `ui/sys_pages/network.rs`):
- список — `INetConnectionManager` (`CLSID_ConnectionManager`, netshell; той самий, що в теці `ncpa`, з вимкненими адаптерами; `INetSharingManager` без прав адміністратора дає «Access denied»); Wi-Fi впізнається за `IfType` 802.11 з IP Helper;
- відомості з `GetAdaptersAddresses` + `GetIfEntry2`: швидкість, IPv4/IPv6, шлюз, DNS, DHCP (і сервер), DNS-суфікс, MAC, MTU, трафік; «Копіювати відомості»;
- «Увімкнути» / «Вимкнути» / «Перейменувати…» — `INetConnection::Connect` / `Disconnect` / `Rename` у `liteshell.exe --net-admin <op>…` з UAC (перейменування спершу пробується без нього);
- «Налаштування IP…» — форма як у властивостях IPv4 (DHCP або адреса / маска (`255.255.255.0` чи `24`) / шлюз; DNS авто або два сервери, IPv4 чи IPv6), перевірка до UAC, застосування — `netsh interface ipv4|ipv6 set address|dnsservers name=<IfIndex>` в тому ж помічнику; ім'я передається hex-UTF-16, адреси — розібрані `IpAddr`, тож у командний рядок нічого довільного не потрапляє;
- VPN / віддалений доступ: «Підключити…» — `rasphone -d`, «Відключити» — `rasdial /disconnect`;
- оновлення — `NotifyIpInterfaceChange` (пачка змін → одне `UserEvent::NetChanged` через 400 мс), перечитується лише коли сторінка показана.

Маршрути: Win+X «Мережеві підключення», рядок хабу, будь-який `shell_ops::open_classic("ncpa.cpl")` без параметрів (`network_page::open`), зокрема запасний шлях `ms-settings:network-wifi`.

**Програми й засоби** (`programs_page.rs` + `ui/sys_pages/programs.rs`):
- список — ключі `Uninstall` HKLM (64- і 32-бітний вигляд) і HKCU, як у теці `appwiz`: без `SystemComponent`, оновлень (`ReleaseType`, `ParentKeyName`) і записів без команди; дублікати (той самий запис у двох виглядах) — один рядок;
- рядок: значок (`DisplayIcon`, вантажиться по кілька за кадр), назва, видавець, версія, дата встановлення, розмір; пошук за назвою й видавцем, сортування за назвою / видавцем / датою / розміром, підсумок «Програм: N · разом …»;
- «Видалити» (з підтвердженням; подвійний клік теж) / «Змінити» / «Відновити» — власна команда програми через ShellExecute (`UninstallString` / `ModifyPath`, для Windows Installer — `msiexec /X` / `/I` / `/FA` з кодом продукту), UAC просить маніфест самого деінсталятора; коли його процес завершився — список перечитується;
- «Розташування» — `InstallLocation` у Files, «Сайт» — `URLInfoAbout` / `HelpLink` (лише http/https), «Компоненти Windows…» — `optionalfeatures.exe`.

**Хаб — повніший список (2026-11-06):** до рядків додано те, що класична Панель керування і тека «Інструменти Windows» давали через Explorer, — кожне окремою програмою / консоллю / діалогом: ігрові контролери (joy.cpl), телефон і модем (	elephon.cpl), віддалений робочий стіл (mstsc), компоненти Windows (optionalfeatures), відновлення системи (
strui), диск відновлення, параметри індексування (`Control_RunDLL srchadmin.dll` — справжній діалог, без Explorer; раніше прибрано, бо `control /name` перенаправляв у Settings); група «Інструменти Windows»: очищення диска, дефрагментація, керування дисками, монітор ресурсів, системний монітор, планувальник завдань, конфігурація системи, відомості про систему, редактор реєстру, локальна політика безпеки, групова політика, локальні користувачі й групи, сертифікати, спільні теки, ODBC, діагностика пам'яті, служби компонентів, керування друком, iSCSI, DirectX, таблиця символів; група «Спеціальні можливості»: лупа, екранна клавіатура, диктор. Центр синхронізації (mobsync) не додано — він відкриває сторінку Explorer.

**Облікові записи користувачів** (`users_page.rs` + `ui/sys_pages/users.rs`): локальні облікові записи (`NetUserEnum`, рівень 3), тип — членство в групі адміністраторів за SID `S-1-5-32-544` (назва локалізована), стан, останній вхід, параметри пароля, групи, тека профілю (`ProfileList\<SID>`); вбудовані вимкнені записи Windows — згорнутим блоком. «Змінити мій пароль…» — `NetUserChangePassword` без прав. Додавання — форма на сторінці (ім'я, повне ім'я, тип, «змінити пароль при першому вході»). Для вибраного запису: ім'я для входу (перейменування, `USER_INFO_0`), повне ім'я, опис, тип, «пароль не закінчується», «не може змінити пароль», «змінити пароль при наступному вході» (`net user /logonpasswordchg`), членство в будь-якій локальній групі — ці зміни збираються в список і застосовуються одним запитом UAC (`liteshell.exe --users-admin <op>…`, перейменування — останнім). Одразу (з питанням): «Задати пароль…», «Увімкнути / Вимкнути», «Видалити, лишивши файли…», «Видалити разом із файлами…» (`DeleteProfileW` за SID, знятим до видалення). Пароль ніколи не йде в командний рядок — його питає сам помічник у прихованому полі (`prompt_password_owned`, `ES_PASSWORD`), двічі. Запобіжники: себе не видалити й не вимкнути, останнього увімкненого адміністратора не зробити стандартним. «Розширене керування» — `netplwiz`. Маршрути: рядок хабу, `open_classic("netplwiz.exe")`.

**Годинник і регіон** (`clock_page.rs` + `ui/sys_pages/clock.rs`): час і довга дата наживо (сторінка перемальовується щосекунди лише поки показана); часовий пояс — список `EnumDynamicTimeZoneInformation` з локалізованими назвами (`MUI_Display` → `SHLoadIndirectString`), пошук у списку, зміна без прав адміністратора (`SeTimeZonePrivilege` + `SetDynamicTimeZoneInformation`); через UAC (`--clock-admin`): автоматичний часовий пояс (служба `tzautoupdate`), синхронізація з інтернетом (`w32tm /config`), «Синхронізувати зараз» (`w32tm /resync /force`), «Змінити дату й час…» (`SetLocalTime`), мова програм без Юнікоду (`Set-WinSystemLocale`, після перезавантаження). Для користувача: регіональний формат (`NlsUpdateLocale(SELECT | CLEAR_USER_DATA)` — те, що робить `Set-Culture`, без його синхронної хмарної синхронізації на хвилину; 661 формат з пошуком), коротка / довга дата, короткий / довгий час, перший день тижня (запис у `HKCU\Control Panel\International` + `WM_SETTINGCHANGE "intl"`; `SetLocaleInfoW` з процесу з застарілим кешем NLS повертав старі значення — не викликається; зразки — `GetDateFormatEx` / `GetTimeFormatEx`), країна (`SetUserGeoID`), мови й розкладки (`Set-WinUserLanguageList`: додати за кодом, прибрати, зробити основною; готово, щойно список у `International\User Profile\Languages` став потрібним — хмарну синхронізацію PowerShell доводить у фоні). Посилання Параметрів `ms-settings:dateandtime` / `regionlanguage` / `regionformatting` ведуть на сторінку. Перевірка вживу — з процесу поза пакетом Claude (MSIX віртуалізує HKCU дочірніх процесів). Класичні `timedate.cpl` / `intl.cpl` — кнопками напряму через `rundll32`; `open_classic` цих аплетів веде на сторінку.

**Програми за замовчуванням** (`defaults_page.rs` + `ui/sys_pages/defaults.rs`): групи «Інтернет і пошта», «Документи», «Мультимедіа», «Архіви» — що відкриває кожен тип (власний «Завжди» LiteShell з `open-with.json`, інакше `AssocQueryString(FRIENDLYAPPNAME)`), «Змінити…» — вибір програм LiteShell (`open_with::show_assign`: «Завжди» LiteShell і `UserChoice` Windows), «Скинути» — прибрати власний вибір; будь-який інший тип за розширенням. Веб-переглядач і пошта (`http` / `mailto`, UCPD) — кнопка «У Параметрах Windows…» (`shell_ops::open_windows_settings` — повз власний маршрут `ms-settings:defaultapps`).

**Безпека й обслуговування** (`security_page.rs` + `ui/sys_pages/security.rs`): Microsoft Defender (`Get-MpComputerStatus`: режим, захист у реальному часі, захист від втручання, визначення, давність сканувань) та антивіруси з Security Center (`root/SecurityCenter2`, `productState`); журнал захисту (`Get-MpThreatDetection` + назви з `Get-MpThreat`, 10 останніх); «Швидке сканування» / «Оновити визначення» — `MpCmdRun.exe` без прав адміністратора; брандмауер (профілі, без читання правил), UAC (`ConsentPromptBehaviorAdmin` / `PromptOnSecureDesktop` / `EnableLUA` → рівень повзунка `UserAccountControlSettings`), SmartScreen; обслуговування — журнал стабільності (`perfmon /rel`), очищення / оптимізація дисків, точки й відновлення системи, диск відновлення, перегляд подій, перевірка пам'яті, служби. Застосунок «Безпека Windows» (UWP) не потрібен.

**Звук** (`sound_page.rs` + `ui/sys_pages/sound.rs`): пристрої відтворення й запису (Core Audio, усі стани), типовий і для дзвінків, рівень і вимкнення звуку для кожного; «Зробити типовим» / «Для дзвінків» — `IPolicyConfig::SetDefaultEndpoint` (інтерфейс діалогу «Звук», не в SDK); звукова схема й розширені вкладки — `mmsys.cpl,,N` напряму. Виклики Core Audio — поза потоком UI.

**Миша й клавіатура** (`input_page.rs` + `ui/sys_pages/input.rs`): кнопки, швидкість і точність вказівника, подвійне клацання (з перевіркою), прив'язка до типової кнопки, приховування під час введення, слід; коліщатко (рядки / цілий екран, вбік, неактивні вікна); затримка й швидкість повтору, блимання й товщина курсору (поле для перевірки). Усе — `SystemParametersInfo` з `SPIF_UPDATEINIFILE | SPIF_SENDCHANGE` поза потоком UI (розсилка чекає на всі вікна); повзунки застосовуються, коли їх відпущено. Схеми вказівників і обладнання — `main.cpl,,N`.

**Кошик** (`recycle.rs` + `ui/sys_pages/bin.rs`): кожен фіксований диск — розмір кошика зараз, «Не переміщувати файли до Кошика» (`NukeOnDelete`) і максимальний розмір (`MaxCapacity`, МБ) у `BitBucket\Volume\{GUID}` (GUID тому — `GetVolumeNameForVolumeMountPointW`), «Питати підтвердження» — власне налаштування LiteShell (`HKCU\Software\LiteShell\ConfirmRecycle`, типово так: `fNoConfirmRecycle` Windows вимкнено з Windows 8, і слідування йому мовчки прибрало б питання), «Відкрити Кошик», «Очистити Кошик…». Маршрути: «Властивості» Кошика на столі (меню оболонки) і `show_properties`; з процесу Files сторінки відкриває шел (`WM_COPYDATA` `0x4C53` на його `Shell_TrayWnd`).

**Служби й фонова робота** (`services_page.rs` + `ui/sys_pages/services.rs`): добраний список того, що найбільше навантажує слабкий ПК і без чого Windows працює далі, — кожен рядок зі станом («як у Windows» / «вимкнено» / «частково», «працює») і тим, що перестане працювати. Рекомендоване (одна кнопка, один UAC): DiagTrack, dmwappushservice, завдання збору даних (оцінювач сумісності, MareBackup, CEIP, діагностика диска, відгуки), політики мінімуму даних (`AllowTelemetry` = 1, без відгуків, рекламного ID, історії дій і самовстановлення «рекомендованих» програм), Оптимізація доставки без роздачі (`DODownloadMode` = 0 — службу Windows захищає, оновлення й Store її потребують), MapsBroker, RetailDemo, Fax, WpcMonSvc, wisvc, TrkWks. За бажанням, з питанням: SysMain, WSearch (вручну), WerSvc, PcaSvc, служби Xbox, Spooler. Ніколи не пропонуються служби, без яких Windows не запускається, не оновлюється чи не входить (тест). Помічник `--svc-admin <id>=off|on` бере лише id рядків. Журнал у `HKLM\SOFTWARE\LiteShell\{Services,Tasks,Policies}Journal`: тип запуску до першої зміни, лише завдання, які були ввімкнені, попереднє значення політики — «Повернути» відновлює саме це, а не «типове Windows» (завдання, які Windows вимкнула сама, лишаються вимкненими).

**Політики «тиші»** (`slim_hosts::QUIET_POLICIES`, сторінка «Віджети й Copilot»): Edge без Startup Boost і фонового режиму, пошук без вебрезультатів / хмари / Cortana — `HKCU\Software\Policies`, які Windows дозволяє записувати лише з правами адміністратора: шел без прав їх більше не пробує щостарту, а записує `--builtin-admin quiet-policies=on` за один запит UAC.

**Система** (`system_page.rs` + `ui/sys_pages/system.rs`): ім'я пристрою, виробник і модель плати, процесор і логічні процесори, встановлена / доступна пам'ять, відеоадаптери (клас пристроїв Display — не лише активні виходи, у віддаленому сеансі видно й справжні), тип системи, коди пристрою й продукту, час роботи; випуск (`ProductName` «Windows 10» на збірці 22000+ → «Windows 11»), версія, збірка з UBR, дата встановлення, власник; «Копіювати відомості»; діалоги Windows `SystemProperties{ComputerName,Advanced,Performance,Protection,Remote}.exe` (окремі exe, без Explorer), «Диспетчер пристроїв». Маршрути: «Цей комп'ютер» → Властивості на столі (`shell_ops::show_properties`; «Мережа» → Властивості — «Мережеві підключення»), Win+X «Система» (`open_system_settings`), рядок хабу (`CplAction::OpenSystem`), панель швидкого доступу.

**Брандмауер Windows** (`firewall_page.rs` + `ui/sys_pages/firewall.rs`):
- читання — `INetFwPolicy2` без прав адміністратора: три профілі (домен / приватна / загальнодоступна, підключені позначені), для кожного «Брандмауер увімкнено», «Блокувати всі вхідні», «Сповіщати, коли програму заблоковано», дія без правила; усі правила (назва, група — `@dll,-id` розв'язується `SHLoadIndirectString`, програма, служба, напрямок, дія, профілі, протокол, порти);
- правила: пошук за назвою / програмою / групою, «Вхідні / Вихідні / Усі», «Лише увімкнені», таблиця з перемикачем на кожному рядку (`show_rows` — малюються лише видимі), вибране правило — відомості й «Увімкнути / Вимкнути правило»;
- зміни — `liteshell.exe --fw-admin <op>…` з UAC: перемикачі профілів, вмикання правила (за назвою + напрямком + програмою + протоколом: назви не унікальні, пара TCP / UDP має одну), «Дозволити програму…» (системний діалог вибору exe → вхідне правило «<назва> (LiteShell)» на профілях підключених мереж), «Відновити типові…» (з підтвердженням, `RestoreLocalFirewallDefaults`); «Розширені параметри…» — `wf.msc`.

**Пристрої та принтери** (`devices_page.rs` + `ui/sys_pages/devices.rs`):
- пристрої — ті самі контейнери, що показує тека (`DevGetObjects(DevObjectTypeDeviceContainerDisplay)`: один фізичний пристрій — одна плитка, комп'ютер теж), назва, виробник, модель, категорія → тип і значок, стан підключення; їхні функції — присутні пристрої з тим самим `ContainerId`; «Властивості…» (подвійний клік) — діалог властивостей пристрою `devmgr.dll,DeviceProperties_RunDLL`, «Диспетчер пристроїв», «Додати пристрій…» — `DevicePairingWizard.exe`;
- принтери — `EnumPrintersW` (локальні й підключення): стан, документи в черзі, драйвер, порт, типовий; «Зробити типовим» — `SetDefaultPrinterW` (без прав адміністратора), «Черга друку» (подвійний клік), «Налаштування друку…», «Властивості принтера…», «Пробна сторінка», «Видалити…» (з підтвердженням) — діалоги Windows з `printui.dll,PrintUIEntry` (`/o` `/e` `/p` `/k` `/dl` | `/dn`), «Додати принтер…» — `/il`; ім'я з лапками не передається;
- принтер не дублюється серед пристроїв; плитки фіксованого розміру сіткою на ширину сторінки.

Маршрути: рядок хабу (`CplAction::OpenDevices`), `explorer.exe shell:PrintersFolder` / `shell:::{A8A91A66-…}` / Bluetooth-тека `{28803F59-…}` через `open_classic` (зокрема запасні шляхи `ms-settings:bluetooth` / `connecteddevices`), панель швидкого доступу. Значки пристроїв — у тій самій смузі `page-icons.png` (комп'ютер, клавіатура, миша, навушники, геймпад, телефон, камера, накопичувач, пристрій).

**Шрифти** (`fonts_page.rs` + `ui/sys_pages/fonts.rs`):
- родини — `EnumFontFamiliesExW` (без вертикальних `@…`), файли — значення ключів `…\Windows NT\CurrentVersion\Fonts` HKLM (системні) і HKCU (встановлені користувачем); до родини належать назви, де після неї лише слова стилю (Bold, Light, Demi, SemiCondensed…, обрізане GDI останнє слово теж), тож «Courier New» окремо від «Courier», а «Bahnschrift Light» — стиль Bahnschrift;
- рядок: назва, стилі, зразок — назва, намальована цим шрифтом через GDI (`render_sample`: DIB, згладжування, покриття → альфа, тон теми) у власному атласі сторінки (`PREVIEW_ATLAS`), що звільняється, коли сторінку залишено чи вікно закрито; малюються лише видимі рядки (`show_rows`), кілька за кадр; пошук, «Лише встановлені мною»;
- вибрана родина: зразок «Щастям б'єш жук…» 16 / 24 / 36, файли й стилі, «Показати файл» (тека у Files);
- «Встановити шрифти…» (кілька файлів .ttf / .otf / .ttc / .fon) і «Видалити…» (лише встановлені користувачем, з підтвердженням) — без прав адміністратора: файл у `%LOCALAPPDATA%\Microsoft\Windows\Fonts`, значення HKCU, `AddFontResourceExW` / `RemoveFontResourceExW`, `WM_FONTCHANGE`; системні шрифти позначено, їх не видаляємо.

Маршрути: рядок хабу (`CplAction::OpenFonts`), `explorer.exe shell:Fonts` / `{BD84B380-…}` через `open_classic`, панель швидкого доступу. Жоден рядок хабу більше не веде в тонкий Explorer (тест `no_item_needs_a_thin_explorer`).

Маршрути: будь-який `shell_ops::open_classic("firewall.cpl")` без параметрів (`firewall_page::open`), панель швидкого доступу.

Маршрути: рядок хабу «Програми та компоненти», будь-який `shell_ops::open_classic("appwiz.cpl")` без параметрів (`programs_page::open`), зокрема запасний шлях `ms-settings:appsfeatures`.

Вікна власних сторінок (і хаб, Персоналізація, Дисплей, Оновлення) — звичайні вікна програм (`app_window_title`): не поверх усього, кнопка на панелі LiteShell і в Alt+Tab з назвою сторінки і власним значком (`app_window_icon`, `SysPage::icon`).

**Одне вікно Панелі керування** (`PopoutId::SysPage`, `ui/sys_pages.rs`): хаб «Усі елементи», Персоналізація, Дисплей, Оновлення Windows — тепер його сторінки, а не окремі вікна (`cpl_win` / `personalize` / `display` / `update_win` не створюються — менше вікон і GL-контекстів). Їхні панелі малює `ui.rs` (`paint_cpl_panel`, `paint_personalize_panel`, …) у вмісті вікна під його заголовком (`paint_embedded` вимикає їхній власний `floating_header`); `open_control_panel` / `open_personalize` / `open_display` / `open_update` і Win+I відкривають відповідну сторінку; перемальовування — `request_page_redraw`; мініатюри шпалер вантажаться в контекст цього вікна. Перехід з «Дисплея» на іншу сторінку чи закриття вікна повертає непідтверджений режим (`display_revert`), з «Персоналізації» — закриває вибір шпалер; Esc у виборі шпалер / кольору закриває лише його.

Вікно змінює розмір, розгортається (розмір зберігається в `PopoutSizes::sys_page_size`, типово 1000×720) і має ліворуч панель швидкого доступу: «Усі елементи»; Персоналізація, Дисплей, Електроживлення, Оновлення Windows; Мережеві підключення, Брандмауер, Програми й засоби — усе перемикається в цьому ж вікні. Широке вікно розкладає сторінки ширше: «Електроживлення» — дві колонки карток, «Мережеві підключення» — список ліворуч і відкрите підключення праворуч, «Програми й засоби» — таблиця (назва, видавець, версія, дата, розмір) з діями вибраної програми над нею; вузьке — як раніше, одна колонка.

**Значки** (`page_icons.rs`, `assets/page-icons.png`): власні, згенеровані у стилі шелу (темна плитка, світло-синій гліф) локальною Flux.2 klein base 4B у ComfyUI (`scripts/page-icons/gen.py` — 512 px, 20 кроків, CFG 5, по одному; `sheet_build.py` — фон у прозорість, смуга 256 px). Смуга (комірки 256 px) вбудована в exe; у сторінках значок кладеться в спільний атлас (`icon_atlas.rs`, одна текстура на всі — і значки програм у «Програмах й засобах») одразу в тому розмірі у фізичних пікселях, у якому показується, зменшений Lanczos на процесорі: GPU без mipmap, стискаючи великий значок у кілька разів, дає пікселізацію. Значок вікна (64 px) вирізається з тієї ж смуги.

## Поза скоупом (шар A)

Повний XAML-tray, WPA UI, per-app volume, Search/Task View як повноцінні панелі.

**Shell:** фази **B0–B5** у коді закриті; sole-shell backlog (panic verify, desktop polish, live thumbs) — черга **C** у [liteshell-plan.md](./liteshell-plan.md).
