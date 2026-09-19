# Меню оболонки: winit EventLoop + egui (без eframe)

Канонічний UI LiteShell — **один compositor stack** на весь DE: `winit` 0.30 `EventLoop<UserEvent>` що **ніколи не припиняє pump**, плюс `egui` 0.32 через `egui_glow` / `egui-winit`. Таскбар і стіл пізніше сідають на **цей самий** стек (темна панель, та сама типографіка, іконки, flyout над `rcWork`).

**Не** використовувати `eframe` і **не** слати `ViewportCommand::Visible(false)` — egui [#5229](https://github.com/emilk/egui/issues/5229): після hide немає `RedrawRequested`, UI мертвий.

**Win32 `LISTBOX`/`EDIT` попап був невдалий обхід.** Він не продукт. У логу HWND створювався, але перший show зависав на `SendMessage`+`Mutex` (немає рядка `ui show menu`). Не повторювати.

Жоден шлях не тягне Edge / WebView2 / `wry` / Tauri / CEF.

## Інваріанти циклу

- Одне top-level вікно flyout на життя процесу; `CloseRequested` → hide, не `event_loop.exit()`.
- Старт: `with_visible(false)`, `ControlFlow::Wait`.
- Hide: `Window::set_visible(false)` + `ControlFlow::Wait`. UserEvent **продовжує** будити цикл (це не eframe).
- Show: `set_visible(true)` + `WindowLevel::AlwaysOnTop` + `SetWindowPos(HWND_TOPMOST, rcWork)` + `SetForegroundWindow` з UI-потоку + `request_redraw`.
- Win-клавіша: хук-потік робить `EventLoopProxy::send_event(UserEvent::ToggleMenu)`. Callback хука не логіть і не робить `SendInput`.

## Вигляд MVP (модуль 1 — Start)

Темний flyout ~480×640 DIP, низ-ліво `MONITORINFO.rcWork`, DPI `GetDpiForMonitor` / 96. Без OS chrome (`decorations(false)`, `skip_taskbar`, rounded corners). Пошук зверху, список ярликів з PNG-іконками, selection/hover. Escape / втрата фокусу після `saw_focus` / повторна Win — hide.

Стиль: фон `#202024`, рядок `#0067C0`, текст `#F2F2F2`. Той самий chrome пізніше для таскбара.

## Модель стану

- `visible`, `query`, `selected`, `saw_focus`, `focus_search`
- snapshot `Vec<StartItem>` до циклу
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
| ліва Win | `UserEvent::ToggleMenu` |
| втрата focus | hide лише після `saw_focus` |

## DPI та розміщення

Process: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` до вікон. Монітор курсора → `rcWork.left`, `rcWork.bottom - height`. `SetWindowPos` і `set_outer_position` — physical. Не множити scale двічі.

## Хук і proxy

`WH_KEYBOARD_LL` лишається на окремому потоці з `HWND_MESSAGE` `LiteShellHookHost` (dummy `vkE8` / акорди через `PostMessage` → `SendInput` поза callback). UI будиться **лише** `EventLoopProxy`, не `PostMessage` на GPU HWND і не таймер 50 мс.

Правила callback: без `SendInput`, без `SetForegroundWindow`, без файлового I/O; solo Win без `VK_LWIN`; injected skip; timeout < 1000 мс.

## Рендеринг

`egui_glow` + `glutin` / `glutin-winit`, glow 0.16. Створення GL/вікна в `ApplicationHandler::resumed`. Помилка create → `logutil::error("start flyout window create failed: …")`, цикл все одно живе, наступний Win логує ignore.

Panic → `liteshell.log`.
