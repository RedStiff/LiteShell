# RAM для користувача: план «XP-lean» без втрати продуктивності

**Мета (користувач):** «зменшити системні витрати RAM до рівня Win XP, або зробити усе можливе, щоб
ресурси належали користувачу, а не з'їдались системою, без втрати продуктивності».

**Чесна рамка.** Буквально XP-idle (~100–200 MB на всю ОС) у Win11 недосяжний: DWM-композиція,
сучасні драйвери (GPU, Wi-Fi, аудіо-сервіси OEM), Defender, VBS/HVCI, ~90+ `svchost` — усе це
дороге за конструкцією і не є «shell». Тому план розділяє:

- **XP-feel (аспірація)** — оболонка, що нічого не робить у фоні, швидко відкривається і не тримає
  зайвих хостів. Це досяжно, і частково вже зроблено.
- **Реалістична стеля sole-shell** — скільки можна зняти з *shell-стеку* та *фонового сміття
  сесії* без ламання toasts / Settings glue / store-застосунків / оновлень (див. «Діапазони»).

Правило з [host-service-replace.md](./host-service-replace.md): **заміна UI → не-запуск → HKCU
policy → DEMAND_START (opt-in) → soft-hide**. Kill / delete SystemApps — ні. Масове відключення
служб — лише opt-in профілі з restore.

---

## 1. Baseline — як міряти

### Інструменти

| Що | Як | Що дивитись |
|----|----|-------------|
| Shell-стек | `scripts\measure-shell-rss.ps1` | `liteshell`, `explorer`, `ShellHost`, Start/Search/SEH/Widgets, `msedgewebview2`, `sihost`, `dwm`, `TextInputHost`; рядок «Shell-ish WS sum» |
| Уся сесія | Task Manager → Details (стовпці *Working set*, *Commit size*); або Process Explorer → *Private Bytes*, групування по дереву | OEM-служби, Edge/OneDrive, UWP glue |
| Ядро / кеш | `Get-Counter '\Memory\Committed Bytes','\Memory\Pool Nonpaged Bytes','\Memory\Pool Paged Resident Bytes','\Memory\Cache Bytes'` | Pool nonpaged > 1 GB — драйвери, не shell |
| Деталь процесу | RAMMap (Sysinternals) → *Use Counts*, *Processes* | Standby ≠ «зайнято»: це кеш, віддається миттєво |

**Що *не* є витратою:** Standby / Cached у Task Manager — вільна пам'ять із кешем файлів; Windows
віддає її застосункам без затримки. Ціль — **Private / Commit** процесів, що користувачу не
потрібні, а не «Free = максимум».

### Категорії для замірів (однаково щоразу)

1. **LiteShell** — `liteshell.exe` (UI) + `liteshell.exe --tray-agent`.
2. **Shell-ish хости** — `explorer` (зокрема COM-фабрика `/factory,{…} -Embedding`), `ShellHost`,
   `StartMenuExperienceHost`, `SearchHost`, `ShellExperienceHost`, `Widgets`.
3. **UWP glue (не чіпати)** — `sihost`, `RuntimeBroker`, `ApplicationFrameHost`, `ctfmon`/`TextInputHost`, `dwm`.
4. **Edge / OneDrive / WebView2** — `msedge`, `msedgewebview2` (з'ясувати власника по дереву), `OneDrive`.
5. **Служби** — `svchost` (кількість / сума), `MsMpEng`, OEM (`esrv*`, `SurSvc`, `XtuService`,
   `PresentMonService`, `RtkAudUService`, Logi…), Docker / WSL (`vmmemWSL`) — це вже «користувацьке».

### Відомі цифри

| Зріз | Shell-ish WS | Джерело |
|------|-------------:|---------|
| B0: Explorer = shell + overlay LiteShell (2026-10-09) | **~973 MB** | [shell-replace-b0.md](./shell-replace-b0.md) |
| Post-B1 sole-shell (2026-10-10), `liteshell` 283 MB + `ShellHost` 71 MB | **~354 MB** | там само |
| Після panic-циклу (2026-10-10), хости прокинулись | ~670 MB | там само |
| **Live 2026-10-15 23:00** (щойно перезапущений release, ця сесія) | **~705 MB** | нижче |

Зріз 2026-10-15 (машина 64 GB, використано ~27 GB, commit ~31 GB, pool nonpaged ~1.2 GB):

| Процес | WS MB | Private MB | Коментар |
|--------|------:|-----------:|----------|
| `liteshell` (UI) | 402 | 249 | **зросла з 283** (B0→тепер: Files, Personalize, Display, Update, Switcher, Desks… — кожне вікно = свій GL+egui контекст, див. M4) |
| `liteshell --tray-agent` | 12 | 2 | ок |
| `explorer /factory,{682159d9-…} -Embedding` | 230 | 163 | **не shell**: COM-фабрика, живе з 10:26 після thin-Explorer відкриття (B4) і не закривається сама |
| `ShellHost` | 60 | 34 | soft-hide, no kill (C4.3 accept) |
| `msedgewebview2` ×6 | 300 | 128 | власник не встановлений — з'ясувати (Claude Desktop / Widgets / інше) |
| `dwm` | 661 | 678 | композиція; залежить від моніторів / роздільності / кількості вікон. Не чіпати |
| `MsMpEng` | 635 | 629 | Defender; не чіпати (опції — лише exclusions для dev-тек, за рішенням користувача) |
| `svchost` ×93 | 1800 | 737 | 137 запущених служб |
| OEM: `esrv_svc` + `esrv` + `SurSvc` + `XtuService` + `PresentMonService` | ~770 | ~1 100 | Intel energy/usage/XTU/PresentMon — **найбільший «системний» шматок, і він не Microsoft** |
| `OneDrive` | 83 | — | HKCU Run |
| Користувацькі (Chrome, Cursor, WSL, Claude, Docker, LM Studio…) | >18 000 | — | це і є «ресурси користувача» |

**Висновок зрізу:** shell-ish стек — ~0.7 GB з 27 GB. Найбільші *системні* виграші тут:
(a) OEM-служби (~1 GB private), (b) забута explorer-фабрика (~0.2 GB), (c) власний RSS LiteShell
(~0.25 GB private, частина — дублікати на кожне вікно), (d) Startup-записи.

### Що перемірювати після кожного кроку

Той самий набір: `measure-shell-rss.ps1` + рядки `svchost` count/WS + `Committed Bytes`; через
~5 хв після логіну (не одразу — Defender / індексатор / OEM-агенти доганяють) і після 1 год
роботи. Записувати у таблицю нижче (M1) з датою і кроком.

---

## 2. Уже зроблено

- **Sole-shell без Explorer** (B1): `HKCU Winlogon\Shell` → host.vbs → LiteShell. Start / Search /
  SEH / Widgets здебільшого **не запускаються** (їх піднімав Explorer). −~619 MB vs B0.
- **Власні ролі UI:** Start, таскбар, tray host (B2, NIM), desktop (B3), Files (B4), Quick Settings,
  календар, Alt+Tab, desks, Run, Win+X, Display / Personalize / Update — замість UWP-хостів.
- **Скріншоти:** PrtSc = свій оверлей фрагмента, Win+Shift+S = увесь екран, Alt+PrtSc / Win+PrtSc —
  без Snipping Tool / `ms-screenclip:` (не будимо UWP-хост).
- **B5 declutter** (`declutter_shell_hosts`, default on, `slim_hosts.rs`): HKCU policy для Widgets /
  Feeds / Copilot (+ `AppBkgnd=0`), Search UI, Blocked CLSID; `SW_HIDE` `ShellHost` кожні 15 с;
  restore на Explorer відкочує все.
- **B5.5 opt-in `slim_search_indexer`** (default off): `WSearch` → stop + `DEMAND_START` (admin) або
  лише HKCU policies.
- **B5.6 Edge quiet:** `StartupBoostEnabled=0`, `BackgroundModeEnabled=0` (HKCU policy); `msedge`
  без видимого вікна завершується.
- **Startup apps** (`startup_run.rs`): LiteShell сам запускає HKLM/HKCU Run, RunOnce і теки Startup
  (Explorer більше не робить цього).

---

## 2a. Гілка «RAM safe increments + MSA cut» (2026-10-15)

### Рамка (зафіксовано)

**Не чіпаємо shell-шар:** `shell_swap.rs`, Winlogon `Shell`, host.vbs; існуючий B5 у
`slim_hosts.rs` лишається default-on як є (лише *додані* opt-in R6/MSA-хелпери + restore-хуки).
Panic restore / `restore-explorer-shell.ps1` — розширено лише відкатом нових opt-in ключів.

**Не робимо (уповільнення):** `SysMain` off, `EmptyWorkingSet`, default-on `WSearch` DEMAND,
масовий SCM-твікер; kill / rename SystemApps (`ShellHost`, `StartMenuExperienceHost`,
`ShellExperienceHost`, `SearchHost`); вимкнення Defender / pagefile / VBS / Windows Update
(`wuauserv` / `UsoSvc`). Нічого, що гальмує холодний старт застосунків користувача.

**Нове (явний запит):** opt-in профіль **«Без Microsoft-акаунта»** (R13) — від'єднати MSA і
пов'язані служби, з повним restore. Не default, потребує UAC.

### Інвентар hosts — статус і прогноз

«Прогноз» = очікуваний *додатковий* виграш після поточних кроків (без подвійного рахунку B1).

| Host / процес | Роль | Статус зараз | Дія в цій гілці | Прогноз WS (дод.) | Нотатка |
|---|---|---|---|---:|---|
| `explorer` (shell) | оболонка | **0** у sole-shell | не чіпати Shell | **вже −~450 MB** vs B0 | — |
| `explorer /factory -Embedding` | COM thin-Explorer | ~230 MB live | **R3** idle close | **−150…−230 MB** | лише без видимих вікон |
| `StartMenuExperienceHost` | Пуск | 0 (не стартує) | dismiss, якщо з'явиться | **0** (вже) | не kill |
| `SearchHost` | Win+S UI | 0 типово | B5 HKCU лишається | **0** (вже); spike −70…−160, якщо прокинеться | soft only |
| `ShellExperienceHost` | toasts / flyouts | 0…100 | **не гасити** | **0** | toasts |
| `ShellHost` | XAML tray | ~60–71 soft-hide | лишаємо soft-hide | **0** (процес живе) | kill — never |
| `Widgets` / Feeds | віджети | 0 + B5 policy | лишається | **0** (вже) | — |
| `copilot.exe` | Copilot | B5 soft-hide | лишається | **0…−40**, якщо був видимий | — |
| `msedgewebview2` ×N | WebView2 | ~300 WS live | **R4** з'ясувати власника; якщо MSA/Widgets — під R13/R6 | **0…−300** | залежить від дерева |
| `OneDrive` | sync | ~80 | R1/R2, якщо вимкнено в Startup | **−80**, якщо disabled | не примусово |
| `PhoneExperienceHost` / `CrossDeviceService` / `CrossDeviceResume` | Phone Link | 164 MB live (CrossDevice ×2) | **R6** BackgroundAccess + Mobile devices off | **−20…−160** | `CrossDeviceResume` живе в CBS-пакеті — лише HKCU-перемикач Resume |
| `GameBar*` / Xbox | DVR / overlay | 0 live | **R6** GameDVR HKCU | **−20…−100** | якщо був |
| `RuntimeBroker` ×N | UWP glue | кілька | не чіпати масово | **0** | never mass-kill |
| `TextInputHost` / `sihost` / `dwm` | ввід / сесія / композиція | обов'язкові | **never** | **0** | — |

### R13 — «Без Microsoft-акаунта» (opt-in, UAC)

**Передумова:** локальний Windows-акаунт (не вхід MSA у сесію). Перестануть працювати: вхід у
Store / Xbox / OneDrive, «Додати обліковий запис Microsoft» у Settings, Windows Hello для MSA,
Phone Link, синхронізація Пошти; Store-застосунки можуть деградувати. Windows Update **якісні**
оновлення лишаються (`wuauserv` / `UsoSvc` не чіпаємо); оновлення функцій, які Microsoft
пропонує через MSA-канал, можуть не з'являтися — ризик задокументовано (MS privacy doc для
`wlidsvc`: служба потрібна для частини сценаріїв Windows Update / Store).

Код: `src/msa_cut.rs`; helper `liteshell.exe --msa-cut apply|restore <json>` (UAC). Перед першою
SCM-зміною попередній StartType кожної служби пишеться в
`%LOCALAPPDATA%\LiteShell\msa-restore.json` (повторний apply *не* перезаписує оригінал).
Файл = єдине джерело істини «застосовано».

| Служба | Що робить | Цільовий StartType | Очік. виграш Private/WS | Ризик |
|---|---|---|---:|---|
| `wlidsvc` | Microsoft Account Sign-in Assistant | **Disabled** | малий у простої (~0–15 MB); прибирає фонові MSA-підключення | немає логіну MSA |
| `TokenBroker` | Web Account Manager / SSO apps | **Manual** + stop | ~0–30 MB (live: 26 WS) + менше CPU-спайків | Settings → Accounts / Store SSO |
| `NgcSvc` / `NgcCtnrSvc` | Microsoft Passport / Windows Hello keys | **Manual** | ~0–20 MB | Hello / PIN для MSA; **локальний PIN перевірити після apply** |
| `XblAuthManager` / `XblGameSave` / `XboxGipSvc` / `XboxNetApiSvc` | Xbox identity / save | **Manual** + stop | **−20…−80 MB**, якщо Xbox-стек живий | Xbox / Game Pass |
| `CDPSvc` / `CDPUserSvc*` | Connected Devices Platform (Phone Link glue) | **Manual** + stop (шаблон `CDPUserSvc`, інстанси `_<luid>` лише stop) | **−10…−50 MB** (live: 24 + 22 WS) | Phone Link / Continue on PC |
| `OneSyncSvc*` | Mail/Calendar sync | **Manual** | **−10…−40 MB**, якщо Mail крутиться | Mail app |

**Не в R13 (жорсткий guard `PROTECTED` у коді):** `WpnService` / `WpnUserService` (toasts
LiteShell), `ClipSVC` / `AppXSvc` (Store-бінарники), `wuauserv` / `UsoSvc`, Defender, `VaultSvc`,
`SamSs`.

**HKCU-половина (без admin):** BackgroundAccess off для `Microsoft.AccountsControl` і
`Microsoft.XboxIdentityProvider` (лише якщо пакет установлено) — той самий журнал, що R6
(`HKCU\Software\LiteShell\SlimHosts\Journal\MSA`).

**UI:** Personalize → «Панель» → картка **«Без Microsoft-акаунта (opt-in)»**: червоне
попередження, стан кожної служби (Auto / Manual / Disabled), двокрокове підтвердження →
UAC; після apply — кнопка **«Повернути служби»** (читає JSON, видаляє його лише якщо всі служби
повернулися). **Panic restore → Explorer** також відкочує: HKCU синхронно, SCM — окремий UAC-helper
(fire-and-forget, вихід 42 не блокується); `restore-explorer-shell.ps1` робить те саме через
`sc.exe config` (elevated, журнал лишається, якщо UAC скасовано).

### Прогнозований виграш (зведення)

База: live sole-shell 2026-10-15 (~705–770 MB shell-ish з factory explorer) і типові фонові
MSA/Xbox/OneDrive.

| Пакет кроків | Що знімає | Прогноз Private / WS | Упевненість |
|---|---|---:|---|
| **Вже (B1+B5)** | Explorer shell + Start/Search/Widgets/SEH | **−~600 MB** shell-ish vs Explorer-shell | висока (заміряно) |
| **R1 + R2** | вимкнені автозапуски реально не стартують | **−100…−1000+ MB** (на цій машині вимкнені в Task Manager, але досі стартували: OneDrive ~80, Docker Desktop, Edge AutoLaunch, Nextcloud) | висока для цієї машини |
| **R3** | idle explorer factory | **−150…−230 MB** | висока на цій машині |
| **R9** | дублікати шрифтів egui | **−20…−40 MB** LiteShell | середня |
| **R6** | GameDVR / Phone / Xbox apps background | **−20…−160 MB** | середня (CrossDevice ×2 = 164 MB live) |
| **R13 MSA cut** | wlidsvc / TokenBroker / Ngc / Xbox svc / CDP / OneSync | **−30…−150 MB** + менше фонового мережевого I/O (live own-svchost: 72 MB) | середня |
| **R4** (лише якщо WebView2 = MSA/Widgets) | зайві `msedgewebview2` | **−0…−300 MB** | низька до дерева процесів |

**Реалістичний підсумок гілки (R1+R3+R9+R6+R13):** типово **−200…−450 MB** WS сесії; якщо
вимкнено товстий Run (Docker / OneDrive / uTorrent) + живий Xbox/Phone — **−0.5…−1.2 GB**.
OEM Intel (`esrv` / `SurSvc` / XTU ~1 GB private) — **поза** гілкою (лише показ у M1).
Не обіцяємо XP-idle усієї ОС; shell-стек ціль після R3+R9: **~250–320 MB** (без factory).

### Активний backlog (порядок)

**R1 → R9 → R3 → R6 → R13 → R2 → M1** — усі сім реалізовано в цій гілці (статус і заміри — §2b).
Далі: R4 (власник WebView2), R10 / R11 (self-RSS LiteShell), R7 (OEM-аудит), Lean/MaxLean.

## 2b. Що приземлилось (2026-10-15)

| # | Де | Поведінка |
|---|----|-----------|
| R1 | `startup_run.rs` | перед запуском HKCU/HKLM `Run` і тек Startup читає `Explorer\StartupApproved\{Run,StartupFolder}` того ж hive; **непарний перший байт (`03`/`07`) = вимкнено**, `02`/`06` = увімкнено (перевірено на живому реєстрі: Task Manager пише `03…` для вимкнених). Лог `startup_run: skip disabled (StartupApproved) name=…`. RunOnce — без змін (Explorer теж не дивиться). `Run32` (WOW6432Node\Run) LiteShell не запускає взагалі — окремий пункт, свідомо не додано (лише більше автозапусків). |
| R9 | `chrome.rs` | `static OnceLock<Option<FontDefinitions>>`: файли шрифтів читаються один раз, кожен egui-контекст отримує клон з тими самими `Arc<FontData>`. Лог `ui font … (loaded once…)` один раз. Атлас / розпарсений шрифт у кожному контексті лишається своїм (це egui). |
| R3 | `explorer_factory.rs`, тік 60 с | лише коли LiteShell = зареєстрований Shell; лише `explorer.exe` з `/factory,` + `-Embedding` (command line через `NtQueryInformationProcess(ProcessCommandLineInformation)`); ніколи PID, що володіє Progman / Shell_TrayWnd / GetShellWindow; 10 хв без жодного видимого top-level вікна → `WM_CLOSE` його прихованим вікнам → ще 60 с без вікон → `TerminateProcess` лише цього PID. Будь-яке видиме вікно скидає таймер. «У Explorer» після цього просто піднімає нову фабрику. Setting `idle_explorer_factory` (default on). |
| R6 | `slim_hosts.rs` (нові fn), Setting `quiet_background_apps` (default **off**) | HKCU: `GameConfigStore\GameDVR_Enabled=0`, `GameDVR\AppCaptureEnabled=0`, `Mobility\CrossDeviceEnabled=0`, `CrossDeviceResume\Configuration\IsResumeAllowed=0`, `BackgroundAccessApplications\<pfn>\Disabled/DisabledByUser=1` для встановлених Phone Link / CrossDevice / Xbox overlay / Teams / Skype. Кожна зміна журналюється (`…\SlimHosts\Journal\R6`: «не було» → delete, «було N» → повернути N). Вимкнення тумблера або restore на Explorer відкочує рівно це. |
| R13 | `msa_cut.rs` | див. §2a. |
| R2 | Personalize → «Панель» → «Автозапуск» | список HKCU/HKLM Run + теки Startup з чекбоксом, що пише `StartupApproved` у форматі Task Manager (`02…` / `03`+FILETIME). HKLM-записи без прав адміна — помилка в лог (як у Task Manager без elevation). Жодних авто-вимкнень. |
| M1 | `scripts\measure-shell-rss.ps1` v2 | групи shell / glue / apps / msa-svc / system; `explorer` vs `explorer-factory`; MSA-служби зі станом і WS власного svchost (спільний svchost позначено `shared`); svchost count/WS, running services, Committed; `-Csv -Label "…"` → `%LOCALAPPDATA%\LiteShell\rss-log.csv`. |

### Заміри M1 (rss-log.csv, 2026-10-15/16)

| Рядок | До (старий бінар) | Після (новий, +13 хв) | Коментар |
|---|---:|---:|---|
| `liteshell` ×2 WS / Private | 479.9 / 276.9 | 388.9 / 225.5 | R9 + свіжий процес (не чисте A/B: старий жив довше) |
| `explorer-factory` WS / Private | 230.1 / 162.9 | 140.1 / 162.9 | R3 **не спрацював — правильно**: у фабриці відкрите видиме вікно Провідника користувача |
| Shell-ish WS sum | 770.4 | 581.0 | |
| OneDrive / Phone* / MSA own-svchost | 82.5 / 164.1 / 72.2 | 73.7 / 136.0 / 69.4 | R6 / R13 не застосовувались (opt-in) |
| R1 у лозі рестарту | OneDrive, Docker Desktop, Edge AutoLaunch — `launched` | ці три — `skip disabled (StartupApproved)` | повний виграш — з наступного входу (OneDrive ще живий з минулого старту) |

---

## 3. Наступні інкременти (пріоритезований backlog)

Оцінки RSS — **очікування до заміру**, не обіцянки. Кожен пункт: замір до/після за §1.

| # | Що | Зусилля | Ризик | Очік. виграш | Як перевірити |
|---|----|---------|-------|--------------|---------------|
| R1 ✅ (§2b) | **`startup_run` поважає `StartupApproved`.** Зараз (grep: жодного `StartupApproved` у `startup_run.rs`) записи, які користувач вимкнув у Task Manager, усе одно стартують під LiteShell. Читати `HKCU/HKLM\…\Explorer\StartupApproved\Run`, `Run32`, `StartupFolder` (байт 0 = `02`/`06` → вимкнено), як Explorer | S | низький (так поводиться Explorer) | залежить від користувача: OneDrive ~80, uTorrent, Edge AutoLaunch, Docker… — 100–1 000+ MB | вимкнути запис у Task Manager → relogin → процесу немає; лог `startup_run: skip disabled` |
| R2 ✅ (§2b) | **Startup audit UI** у Settings: список автозапусків (Run/RunOnce/Startup/StartupApproved) з тумблером → пише `StartupApproved` (той самий формат, що Task Manager — повністю зворотно). Окремо показувати `MicrosoftEdgeAutoLaunch_*` з поясненням | M | низький | як R1, але доступно без Task Manager | тумблер off → relogin → не стартує; on → стартує |
| R3 ✅ (§2b) | **Забута explorer-фабрика.** Після thin-Explorer (`/factory,{…} -Embedding`) процес живе годинами (~230 MB). На reconcile: якщо у *цього* explorer.exe немає видимих top-level вікон N хв (напр. 10) → `WM_CLOSE` його прихованим вікнам / завершення **лише коли немає вікон**; ніколи, якщо Explorer = shell або є видимі вікна | M | середній (COM-клієнти, що тримають ShellWindows, отримають RPC-помилку; Files/«У Explorer» перезапустять фабрику) | ~150–250 MB | відкрити «У Explorer» → закрити → через N хв процесу немає; повторне «У Explorer» працює; Common Item Dialog працює |
| R4 | **Власник `msedgewebview2`** — встановити по дереву процесів. Якщо Widgets / Copilot / Search — посилити B5; якщо застосунок користувача — лише показати в аудиті | S (дослідження) | — | 0–300 MB | Process Explorer tree |
| R5 | **Slim search indexer: лишити opt-in**, але показувати в Lean-профілі (нижче). Перед default-on перевірити, що Files / Start не використовують `SystemIndex` (grep зараз: не використовують) і що Outlook/пошук у застосунках користувача не потрібні | S | середній (пошук в Outlook / Settings) | 40–100 MB + менше дискового I/O | `Get-Service WSearch` = Manual/Stopped; Start-пошук працює |
| R6 ✅ (§2b) | **Залишки Xbox / GameBar / GameDVR, Skype/Teams consumer, Phone Link** — HKCU: `GameDVR_Enabled=0`, `AppCaptureEnabled=0`, `BackgroundAccessApplications` per-package `Disabled=1` для відомого списку (Phone Link, Xbox app, Your Phone…). Все HKCU, restore видаленням | S | низький | 20–150 MB (якщо ці процеси взагалі піднімаються) | після relogin процесів `GameBar*`, `PhoneExperienceHost` немає; Win+G, якщо треба, вмикається назад |
| R7 | **OEM-аудит (не авто).** Сторінка «Фонові служби виробника»: `esrv*`/`SurSvc` (Intel energy / usage report), `PresentMonService`, `XtuService`, Logi, Realtek UService — показати RSS + пояснення + кнопку «Manual» (SCM, admin) / «Повернути Automatic». Ніколи не default | M | середній (OEM-фічі: XTU-профілі, RGB, гарячі клавіші) | **на цій машині ~1 GB private** | після Manual + reboot — процесів немає; функції, потрібні користувачу, перевірити вручну |
| R8 | **Opt-in служби (Microsoft):** `DiagTrack` (телеметрія), `PcaSvc`, `MapsBroker`, `lfsvc`, `WerSvc` → Manual; `SysMain` — лише MaxLean і **лише якщо системний диск SSD/NVMe** (на HDD шкодить холодному старту) | M | низький–середній | 30–150 MB + менше фонового I/O; `SysMain` RSS малий, але звільняє Standby-кеш, що *не* є виграшем — тому не в Lean | `Get-Service` StartType; cold start часто вживаних застосунків — не повільніше (M5) |
| R9 ✅ (§2b) | **LiteShell self-RSS: шрифти один раз.** `chrome::install_fonts` читає `segoeui.ttf` + `SegoeIcons.ttf` (~1.4 MB) **на кожен egui-контекст** (~21 вікно). Завантажити один раз у `static OnceLock<Arc<FontData>>` і клонувати `Arc` | S | низький | ~20–40 MB (байти + розпарсені шрифти) | `measure-shell-rss` liteshell до/після; лог `ui font` один раз |
| R10 | **LiteShell self-RSS: лінива створення рідкісних вікон.** Зараз `make_popout` створює всі ~19 popouts на старті, кожен = WGL-контекст + egui + атлас. Гарячі (Start, Switcher, Volume/QS, Calendar, Wi-Fi, TaskMenu, Overflow) — eager; холодні (Personalize, Display, Update, ControlPanel, Settings, Files, DesksOverview, WinX, Language, Battery, Run) — створювати при першому відкритті і **знищувати після N хв прихованості** | L | середній (перший відкрив +50–150 мс; ризик спалаху / порядок z / cloak) | 60–150 MB (оцінка: 5–10 MB на GL-контекст у драйвері) | `liteshell` WS: старт vs після відкриття/закриття; спалаху немає; Start / Alt+Tab без регресу латентності |
| R11 | **LiteShell: текстури.** `textures` / `bar_textures` / `thumbs` / `switcher_thumbs` — обмежити LRU (іконки застосунків, яких немає у списку N хв), мініатюри пікера шпалер — уже чистяться; перевірити `thumb_preview` | S–M | низький | 5–30 MB | WS після 1 год роботи ≈ WS після старту ±10% |
| R12 | **LiteShell: trim у простої** — `SetProcessWorkingSetSizeEx(-1,-1)` / `EmptyWorkingSet` після годин без взаємодії? **Не робимо за замовчуванням:** WS просто переїжде у standby і повернеться page-fault-ами при першому Win → гірша латентність. Лише як експеримент із заміром | S | **шкодить інтерактивності** | косметичний (Private не змінюється) | — |

**Lean-профіль у Settings** (окремий інкремент, зводить R5–R8 в один перемикач з поясненнями):

| Профіль | Що вмикає | Права | Restore |
|---------|-----------|-------|---------|
| **Balanced** (default) | поточний B5 declutter + Edge quiet + R1 (StartupApproved) + R9 | немає | B5 restore |
| **Lean** | Balanced + R6 (GameDVR / background apps HKCU) + R3 (idle explorer-фабрика) + пропозиція R2 (аудит, без авто-вимкнень) | немає | видалення HKCU значень, як B5 |
| **MaxLean** | Lean + `slim_search_indexer` + R8 Microsoft opt-in служби (+ `SysMain` лише на SSD) + показати R7 | admin (UAC на застосування) | збережений JSON попередніх StartType (`%LOCALAPPDATA%\LiteShell\lean-restore.json`) + кнопка «Повернути служби»; restore на Explorer відкочує також |

Принципи профілів: усе видно в UI (що саме змінено), кожен крок зворотний, SCM — лише через
записаний попередній StartType, жодних змін без явної дії користувача.

**Що не можна різати без поломок (лишається):**

- `dwm`, `sihost`, `ctfmon` / `TextInputHost`, `RuntimeBroker` (масово), `ApplicationFrameHost` —
  композиція, сесія, ввід, UWP.
- `ShellExperienceHost` — toasts / системні flyouts; `ShellHost` — лише soft-hide.
- Служби оновлень (`wuauserv`, `UsoSvc`, BITS), Defender, `AppXSvc` / `ClipSVC` / `StateRepository`
  (store-застосунки), `WpnService` / `WpnUserService` (toasts), `TokenBroker` (входи MS-акаунта —
  лише opt-in R13 для локального акаунта, §2a), `AudioSrv`, `Dhcp`/`Dnscache`/`NlaSvc`, `Spooler` якщо є принтер.

---

## 4. Діапазони-цілі (реалістичні, на 64 GB машині з цим залізом)

| Смуга | Що входить | Було | Ціль |
|-------|-----------|-----:|-----:|
| **Shell UI stack idle** | `liteshell` ×2 + `ShellHost` + (0) explorer | ~475 MB (live) / ~354 (best) | **250–320 MB** (R3, R9, R10, R11) |
| **Сесія без браузера / IDE** | shell UI + UWP glue + `dwm` + Defender + svchost + OEM, без застосунків користувача | ~4–5 GB commit (оцінка за зрізом) | **−0.3…−1.3 GB** від поточного (R1–R3 + R7 за рішенням користувача) |
| **З браузером / IDE** | + Chrome / Cursor / WSL… | 27 GB used | системна частка не росте з часом роботи (R3, R11) — решта належить користувачу |

**XP-порівняння — маркетинг чи інженерія.** «Як XP» коректно казати про *відчуття* (shell не
тримає хостів, нічого не моргає, нічого не стартує без запиту) і про *shell-стек* (~0.3 GB проти
~1 GB Explorer+хости). Про *всю ОС* — ні: один `dwm` на 4K-моніторах або Defender більший за всю
XP-сесію. В інженерних нотатках завжди наводимо категорію і метод заміру, а не одне число.

---

## 5. Milestones

| M | Зміст | Готово, коли |
|---|-------|--------------|
| **M1 — Замір + документ** | цей документ; `measure-shell-rss.ps1` v2: + explorer-фабрика окремо, `svchost` count/WS, OEM-список, `Committed Bytes`, вивід у CSV з датою (`%LOCALAPPDATA%\LiteShell\rss-log.csv`); R4 (власник WebView2) | є 3 зрізи: після логіну +5 хв, +1 год, після R-кроку |
| **M2 — Balanced+ / Lean профіль** | R1, R2, R6, R3; Settings → «Профіль ресурсів» Balanced / Lean | вимкнений у Task Manager запис не стартує; explorer-фабрика зникає в простої; restore на Explorer відкочує все |
| **M3 — Opt-in служби / агенти** | R5, R7 (аудит OEM), R8; MaxLean з `lean-restore.json` | кнопка «Повернути служби» відновлює StartType з JSON; без admin — MaxLean показує, що саме не застосовано |
| **M4 — LiteShell self-RSS** | R9 → R11 → R10 (від дешевого до дорогого) | `liteshell` UI ≤ 250 MB WS idle (поточний 402), без регресу латентності Start / Alt+Tab |
| **M5 — Перевірка без регресу продуктивності** | чеклист нижче після кожного M | усі пункти ✓ |

**M5 чеклист:**

- [ ] Win → Start видно ≤ 1 кадр після відпускання (як зараз); Alt+Tab без затримки першого показу.
- [ ] Перше відкриття *лінивого* вікна (R10) ≤ 150 мс; повторне — як зараз.
- [ ] Холодний старт 3 найуживаніших застосунків користувача (Chrome, Cursor, термінал) — не
  повільніше за baseline (секундомір / `Measure-Command` до першого вікна, 3 прогони).
- [ ] Toasts приходять; Settings-сторінки, що працювали, працюють; Store-застосунок (Calculator) стартує.
- [ ] Друк / звук / Wi-Fi / BT без змін; Windows Update (thin) перевіряє оновлення.
- [ ] PrtSc / Win+Shift+S / Alt+PrtSc / Win+PrtSc працюють.
- [ ] Panic restore → Explorer: усі B5 / Lean / MaxLean зміни відкочені (`restore-explorer-shell.ps1` теж).
- [ ] RSS-зріз записано в M1-лог.

---

## 6. Поза межами / ніколи

Дзеркало червоних ліній [host-service-replace.md](./host-service-replace.md) і B5 у
[liteshell-plan.md](./liteshell-plan.md):

- Kill / suspend `dwm`, `sihost`, `ctfmon` / `TextInputHost`; масовий kill `RuntimeBroker`.
- Видалення / перейменування SystemApps-бінарників (`StartMenuExperienceHost`, `SearchHost`,
  `ShellExperienceHost`, `ShellHost`) — оновлення Windows їх повертають, а сесія ламається.
- Масове вимкнення служб «твікер-списком»; будь-яка SCM-зміна без збереженого попереднього стану
  і кнопки restore; SCM-зміни за замовчуванням.
- Вимкнення Defender, Windows Update, VBS/HVCI «заради RAM».
- Kill `msedge.exe`, коли є видиме вікно; блокування запуску Edge користувачем.
- Агресивний `EmptyWorkingSet` по чужих процесах («RAM cleaner») — перекладає роботу на page
  faults і робить систему повільнішою.
- Вимкнення pagefile / зміна його розміру.
- Підміна системних служб власними сервісами (`wuauserv`, Spooler, Audio).
