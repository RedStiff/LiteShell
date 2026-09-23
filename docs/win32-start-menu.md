# Win32-контракти для MVP меню Пуск

Канонічний стан реалізації: [liteshell-plan.md](./liteshell-plan.md) і `src/`. Тут — імена API та інваріанти, які агент не повинен ламати.

## Каталог ярликів

**Фактичний код** (`catalog.rs`) будує корені з `%APPDATA%` і `%ProgramData%` (`Start Menu\Programs`), рекурсивно збирає `.lnk`. Це працює на типовій домашній машині, але шлях може бути перенаправлений політикою. Бажане покращення (ще не зроблене): `SHGetKnownFolderPath` з `FOLDERID_Programs` / `FOLDERID_CommonPrograms` і `CoTaskMemFree`.

Для метаданих `.lnk` на вже ініціалізованому STA (`CoInitializeEx` у `main`, `COINIT_APARTMENTTHREADED`):

1. `CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)` → `IShellLinkW`.
2. `cast` до `IPersistFile`, `Load(PCWSTR, STGM_READ)`.
3. `IShellLinkW::GetPath` (`SLGP_RAWPATH`), `GetArguments`, `GetWorkingDirectory`.
4. Display name = `file_stem` ярлика. Запуск завжди по **шляху `.lnk`**, не склеєному target.

COM-інтерфейси не передавати на інші потоки. `PCWSTR` не володіє буфером: `Vec<u16>` з NUL має жити до кінця виклику.

## Іконки

`SHGetFileInfoW(..., SHGFI_ICON | SHGFI_LARGEICON)`. Якщо повернуто ненульовий handle і `SHFILEINFOW.hIcon` валідний — процес **володіє** `HICON` і викликає `DestroyIcon` після копіювання.

Копіювання: `CreateCompatibleDC` + `CreateDIBSection` (32 bpp, `biHeight` від’ємний) + `DrawIconEx(..., DI_NORMAL)` + BGRA→RGBA, PNG у `%LOCALAPPDATA%\LiteShell\icon_cache\{hash}.png`. Ключ: шляхи source/lnk + `last_write_time` ярлика (`DefaultHasher`).

Невдала іконка не вилучає пункт. Microsoft попереджає, що `SHGetFileInfoW` може блокувати UI; зараз виклик під час `catalog::load()` на головному потоці до winit `resumed`.

Не знищувати системний image list (`SHGFI_SYSICONINDEX` у MVP не використовується).

## Запуск

`ShellExecuteW(None, "open", абсолютний шлях .lnk, None, None, SW_SHOWNORMAL)`. Успіх — значення > 32 (`INT_PTR`); код зараз ігнорує код повернення й лише логує шлях. Для `GetLastError` краще `ShellExecuteExW`.

## Один екземпляр

`CreateMutexW(None, true, w!("Local\\LiteShell.StartMenu.MVP"))`. Одразу `GetLastError() == ERROR_ALREADY_EXISTS` — вихід. `HANDLE` зберігається як `isize` у `OnceLock`, щоб mutex не закрився. `Local\` — поточна інтерактивна сесія, не security boundary.

## DPI

До будь-якого вікна: `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`. Manifest PerMonitorV2 ще не підключено.

Позиція меню: `GetCursorPos` → `MonitorFromPoint(..., MONITOR_DEFAULTTONEAREST)` → `GetMonitorInfoW` (`cbSize` обов’язковий) → **`rcMonitor`**. Бар: `y = rcMonitor.bottom - height` (overlay, не SPI). Flyout: `y = bar.top - flyout_h`. Розмір: `GetDpiForMonitor(..., MDT_EFFECTIVE_DPI)` , scale = dpi/96. Virtual desktop може мати від’ємні origin. Усі координати — physical `SetWindowPos`. Наступний крок для work area: `SystemParametersInfoW(SPI_SETWORKAREA)` — **ще не викликається**.

## HWND, 32 vs 64, WOW64

На Win64 `HWND` — pointer-sized. У windows-rs 0.61 це `HWND(*mut c_void)`. `raw-window-handle` 0.6 дає `Win32WindowHandle.hwnd: NonZeroIsize`. Касти лише `isize` ↔ pointer, **ніколи** обрізання до `u32`.

WOW64 (32-bit процес на 64-bit OS) має окремі правила для long pointers / `GWLP_*`. LiteShell збирається як **`x86_64-pc-windows-msvc`**. Не додавати `i686` target без аудиту всіх `HWND`/`LPARAM`/`WPARAM`.

`HWND_MESSAGE` (`HWND(-3)`) — parent для message-only вікна `LiteShellHookHost` (потік хука: dummy `vkE8` / акорди). Меню — winit window (`skip_taskbar`, `AlwaysOnTop`); hide `set_visible(false)`, вікно не знищується. Toggle UI: `EventLoopProxy`, не `PostMessage` на GPU HWND.

## Hotkey: окрема ліва Win (Open-Shell style)

`RegisterHotKey` **не** перехоплює голу `VK_LWIN`. Використовується `SetWindowsHookExW(WH_KEYBOARD_LL, LowLevelKeyboardProc, None, 0)` на **окремому** потоці з `GetMessageW` loop.

Підготовка потоку: `PeekMessageW(..., PM_NOREMOVE)` створює queue **до** того, як інші потоки постять; інакше `PostThreadMessageW` губиться. Далі `CreateWindowExW(..., HWND_MESSAGE)` клас `LiteShellHookHost`.

### Інваріант callback (`low_level_keyboard_proc`)

Якщо `code < 0` — лише `CallNextHookEx`. Інакше читати `KBDLLHOOKSTRUCT` з `lparam`.

Заборонено в callback:

- `SendInput` / `keybd_event`;
- `SetForegroundWindow`, `AttachThreadInput`;
- файловий лог, mutex, COM, alloc важкого шляху.

Дозволено: атоміки, `PostMessageW` на host HWND, `EventLoopProxy::send_event` (всередині winit — теж PostMessage), `return LRESULT(1)` (swallow) або `CallNextHookEx`.

Injected події **не** обробляти своєю логікою:

- `flags` містить `LLKHF_INJECTED` або `LLKHF_LOWER_IL_INJECTED`;
- або `dwExtraInfo == 0x4C495445` (магічний маркер LiteShell).

Повільний callback: Microsoft вимагає повернутися швидше за `LowLevelHooksTimeout` (`HKCU\Control Panel\Desktop`). На Windows 7+ прострочений хук **знімається мовчки**. Windows 10 1709+ обрізає timeout до **1000 ms**. `SendInput` / `GetMessage` / `PeekMessage` / `SendMessage` з callback спричиняють реентрантність (Learn: [Guarding Against Reentrancy](https://learn.microsoft.com/windows/win32/winauto/guarding-against-reentrancy-in-hook-functions)).

### Solo vs акорд

Логіка в тестованому `src/win_key_state.rs` (`VK_LWIN = 0x5B`).

| Подія | Дія |
|---|---|
| KEYDOWN / SYSKEYDOWN | swallow завжди; **кожен** down → `DummyCancelStart` (`vkE8`+F24+CtrlUp) |
| KEYUP без іншої клавіші | swallow; знову dummy (маска на release, як AutoHotkey / PowerToys) + `AllowForeground` + `ToggleMenu` |
| KEYUP після chord | swallow; `ReplayChordWinUp` якщо вже інжектили Win; **без** toggle |
| інший KEYDOWN поки LWin held | chord; один раз `ReplayChord { vk }` |

Host `WndProc` (після виходу з хука):

- `WM_DUMMY`: один `SendInput` пакет: `vkE8` down+up (**ненульовий scan**, fallback `0xFF` — `MapVirtualKeyW(0xE8)` часто дає 0 і win32k ігнорує маску), `VK_F24` down+up (реальний VK, щоб Start побачив акорд), `VK_LCONTROL` **keyup** (AHK leftover Ctrl). **Жодного `VK_LWIN`.** Solo down і solo up **обидва** ставлять `DummyCancelStart`, незалежно від того, видимий flyout чи ні. AutoHotkey: `A_MenuMaskKey := "vkE8"`; `~LWin::Send "{Blind}{vkE8}"`. PowerToys Run (#4874) шле dummy, коли Win відпускають раніше за другу клавішу акорду. Open-Shell: Ctrl keyup як маска меню.
- `WM_CHORD`: `VK_LWIN` down + клавіша **лише для акорду**.
- `WM_CHORD_WIN_UP`: `VK_LWIN` up.
- `dwExtraInfo = INJECT_MAGIC`.

UI toggle: `EventLoopProxy::send_event(UserEvent::ToggleMenu)` з потоку хука. Після toggle UI-потік викликає `start_dismiss::dismiss_native_start(&[bar_hwnd, flyout_hwnd])` (і retry ~80 мс). `IAppVisibility::IsLauncherVisible` — лише детекція (лог коли **true**). Цілі: `Windows.UI.Core.CoreWindow` **лише** процесу `StartMenuExperienceHost.exe` / `SearchHost.exe` / `SearchUI.exe`, плюс `ImmersiveLauncher`. **Не** Enum усіх CoreWindow (це може влучити чужі HWND). **Ніколи** не `SC_CLOSE` / `ShowWindow` / Esc на LiteShell winit HWND. Закриття рідного Пуск: `PostMessage(WM_SYSCOMMAND, SC_CLOSE)`, `WM_CLOSE`, `ShowWindow(SW_HIDE)`. **Немає глобального Esc** (`WM_KEYDOWN VK_ESCAPE`) — він закривав би наш flyout. **Не** `SendInput(VK_LWIN)` з хука і не з dismiss. **Не** `SC_TASKLIST` (0xF130 відкриває Пуск). **Не** TerminateProcess StartMenuExperienceHost. Dummy `vkE8` лишається як маска, але Win11 Start ним не глушиться на кожному другому натисканні. Solo-toggle лише на **keyup** (`win_key_state`), не на keydown+keyup.

Приховане flyout **не** зупиняє pump. Бар завжди видимий. Не `ViewportCommand::Visible(false)` (egui #5229). Hide: `Window::set_visible(false)` лише на flyout. Win32 LISTBOX попап був обхід і **deadlock** (`Mutex` + `SendMessage`); не повертати.

## Не входить у цей інкремент

- `HKCU\...\Winlogon\Shell`;
- `SPI_SETWORKAREA` (задокументовано як наступний крок у `taskbar.rs`);
- `shell:AppsFolder` / AppX;
- перехоплення правої Win і захищених комбінацій;
- elevated service / keyboard filter driver.

## Офіційні джерела

- Microsoft Learn: [`IShellLinkW`](https://learn.microsoft.com/windows/win32/api/shobjidl_core/nn-shobjidl_core-ishelllinkw), [`SHGetFileInfoW`](https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shgetfileinfow), [`ShellExecuteW`](https://learn.microsoft.com/windows/win32/api/shellapi/nf-shellapi-shellexecutew)
- Microsoft Learn: [`SetWindowsHookExW`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-setwindowshookexw), [`LowLevelKeyboardProc`](https://learn.microsoft.com/windows/win32/winmsg/lowlevelkeyboardproc), [`KBDLLHOOKSTRUCT`](https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-kbdllhookstruct)
- Microsoft Learn: [`SendInput`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-sendinput), [`CreateWindowExW`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-createwindowexw) (message-only), [`SetWindowPos`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-setwindowpos) / `HWND_TOPMOST`
- Microsoft Learn: [`CreateMutexW`](https://learn.microsoft.com/windows/win32/api/synchapi/nf-synchapi-createmutexw), [`GetDpiForMonitor`](https://learn.microsoft.com/windows/win32/api/shellscalingapi/nf-shellscalingapi-getdpiformonitor), [High-DPI desktop](https://learn.microsoft.com/windows/win32/hidpi/high-dpi-desktop-application-development-on-windows)
- Microsoft Learn: [`LowLevelKeyboardProc` timeout / dedicated thread](https://learn.microsoft.com/windows/win32/winmsg/lowlevelkeyboardproc), [Guarding Against Reentrancy in Hook Functions](https://learn.microsoft.com/windows/win32/winauto/guarding-against-reentrancy-in-hook-functions), [`KBDLLHOOKSTRUCT` flags](https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-kbdllhookstruct)
- AutoHotkey: [`A_MenuMaskKey` / `vkE8`](https://www.autohotkey.com/docs/v2/lib/A_MenuMaskKey.htm); PowerToys: [PR #4874 dummy key](https://github.com/microsoft/PowerToys/pull/4874)
