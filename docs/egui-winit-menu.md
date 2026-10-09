# Меню оболонки: winit EventLoop + egui (без eframe)

Канонічний UI LiteShell — **один compositor stack** на весь DE: `winit` 0.30 `EventLoop<UserEvent>` що **ніколи не припиняє pump**, плюс `egui` 0.32 через `egui_glow` / `egui-winit`. Таскбар завжди видимий. Start, Wi-Fi, Volume, Bluetooth, overflow, task-menu — **окремі** top-level HWND (не reused Start flyout). Hide popout **не** ховає бар (інакше #5229 / freeze).

**Не** використовувати `eframe` і **не** слати `ViewportCommand::Visible(false)` — egui [#5229](https://github.com/emilk/egui/issues/5229): після hide немає `RedrawRequested`, UI мертвий.

**Win32 `LISTBOX`/`EDIT` попап був невдалий обхід.** Він не продукт. У логу HWND створювався, але перший show зависав на `SendMessage`+`Mutex` (немає рядка `ui show menu`). Не повторювати.

Жоден шлях не тягне Edge / WebView2 / `wry` / Tauri / CEF.

## Інваріанти циклу

- Кілька top-level вікон на життя процесу. Бар: `CloseRequested` ігнорується. Popout: `CloseRequested` → hide, не `event_loop.exit()`.
- Бар: `with_visible(true)` від `resumed`, `ControlFlow::WaitUntil` (~1 с для годинника; ~200 мс лише якщо є 1× dismiss-retry; Wi-Fi refresh ~3 с поки панель відкрита).
- Hide popout: `Window::set_visible(false)` на **тому** вікні. Бар лишається. UserEvent будить цикл.
- Show Start: ліворуч над баром, 480×640 DIP. Show Wi-Fi/Vol/BT/overflow: низ-право над баром, фіксований розмір. Бар **ніколи** не змінює висоту (monitor×48 DIP, `min=max`, `SWP_NOACTIVATE`).
- Після show ігнорувати `Focused(false)` ~400 мс і якщо FG — будь-який наш HWND (bar або popout).
- Після кожного solo-Win toggle: `dismiss_native_start(skip_our_hwnds)` без Esc. Skip **усі** LiteShell HWND, включно з Wi-Fi/volume.
- Зовнішній розмір: **ігнорувати** egui `ViewportCommand::InnerSize` / Min/Max / OuterPosition. Після `egui_glow.run` snap `min=max` до locked geom. `set_inner_size` лише при DPI/моніторі.
- Win-клавіша: хук-потік робить `EventLoopProxy::send_event(UserEvent::ToggleMenu)`. Callback хука не логіть і не робить `SendInput`.

## Win32 non-client paint і білий спалах

Для запобігання caption/frame flash при активації встановлювати власний subclass WndProc **і на HWND бара, і на кожен popout HWND** одразу після створення:

- Зберігати попередню процедуру вікна окремо для кожного HWND; для всіх інших повідомлень передавати керування через `CallWindowProcW`.
- `WM_NCACTIVATE` обробляти локально й повертати `LRESULT(1)`, не передаючи повідомлення попередній процедурі.
- `WM_NCPAINT` обробляти локально й повертати `LRESULT(0)`, не малюючи неклієнтську область.
- Не змінювати `GWL_STYLE`/`WS_CAPTION` та інші frame bits, не викликати `SetWindowPos(..., SWP_FRAMECHANGED)` для виправлення спалаху. Така зміна стилів створює видиму рамку й не є допустимою реалізацією.
- Залишати frameless-конфігурацію winit (`decorations(false)`) та встановлення subclass під час створення вікон; не встановлювати його повторно при кожному show.

Канонічна реалізація: `install_frameless_wnd_proc` / `frameless_wnd_proc` у `src/ui.rs`. Будь-які зміни цього контракту перевіряти на барі й popout окремо: біла рамка не повинна з'являтися ні при відкритті меню, ні при втраті/поверненні активації бару.

## Вигляд (Start + taskbar v1)

Темний flyout ~480×640 DIP, низ-ліво **над баром** (не поверх нього). DPI `GetDpiForMonitor` / 96. Без OS chrome (`decorations(false)`, `skip_taskbar`, rounded corners). Пошук, A–Z jump, групи `CollapsingHeader`. Escape / втрата фокусу flyout після `saw_focus` / повторна Win — hide flyout.

Стиль: Chrome OS Flex shelf — токени в [shell-chrome.md](./shell-chrome.md) / `src/chrome.rs` (`#202124`, pill search, Inter/Segoe, `BAR_HEIGHT_DIP = 48`).

Таскбар: повна ширина монітора, overlay `rcMonitor.bottom`, TOPMOST, **висота завжди `BAR_HEIGHT_DIP` (48)**. Чіпи відкривають **окремі** popout-вікна. Кнопки pinned+running — іконки-only 36 DIP, sticky HWND order. Quick Launch + `User Pinned\TaskBar` навіть якщо `pinned.json` порожній. `SPI_SETWORKAREA` — наступний інкремент.

## Модель стану

- `visible`, `query`, `selected`, `saw_focus`, `focus_search`
- snapshot `Vec<StartGroup>` до циклу (`Group { name, items }`)
- `textures: HashMap` за шляхом `.lnk` (PNG з `icon_cache`)
- HWND з `raw-window-handle` Win32 лише для TOPMOST / foreground

COM / `HICON` у egui-стані не тримати.

## Пошук і клавіші

`query.trim().to_lowercase()` substring по `item.name`. Порожній query — увесь список.

| Подія | Дія |
|---|---|
| Текст | фільтр |
| `ArrowDown` / `ArrowUp` | selection |
| `Enter` / клік | `ShellExecuteW` `.lnk`, hide |
| `Escape` | hide |
| A–Z | scroll до першої групи з цією літерою |
| ліва Win | `UserEvent::ToggleMenu` + dismiss native Start |
| втрата focus flyout | hide flyout лише після `saw_focus` |

## DPI та розміщення

Process: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` до вікон. Монітор курсора → `rcMonitor`. Бар на нижньому краї; flyout `y = bar.top - height`. `SetWindowPos` і `set_outer_position` — physical. Не множити scale двічі.

## Хук і proxy

`WH_KEYBOARD_LL` лишається на окремому потоці з `HWND_MESSAGE` `LiteShellHookHost` (dummy `vkE8` / акорди через `PostMessage` → `SendInput` поза callback). UI будиться **лише** `EventLoopProxy`, не `PostMessage` на GPU HWND і не таймер 50 мс.

Правила callback: без `SendInput`, без `SetForegroundWindow`, без файлового I/O; solo Win без `VK_LWIN`; injected skip; timeout < 1000 мс.

## Рендеринг

`egui_glow` + `glutin` / `glutin-winit`, glow 0.16. Два незалежні GL-контексти; перед paint — `make_current` відповідної поверхні. Створення в `ApplicationHandler::resumed`. Помилка create → `logutil::error`, цикл все одно живе.

Panic → `liteshell.log`.
