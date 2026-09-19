# Fallback: .NET 10 + WinForms

Це лише план відкату, якщо Rust MVP **об’єктивно** блокується на COM `.lnk`, глобальному keyboard hook або DPI. Основний стек лишається Rust у `d:\Projects\LiteShell`. Джерело scope — [liteshell-plan.md](./liteshell-plan.md).

Поточний Rust-хук і winit+egui flyout **вже зібрані**; довга компіляція чи перший `unsafe` **не** є причиною відкату. Переходити лише після нового блокера, який не лікується ізоляцією callback / `EventLoopProxy`.

## Єдиний дозволений профіль

Відтворити перевірений профіль Acer Predator Tool (`d:\Projects\Acer_Predator_Tool-PHN18-71`):

```xml
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>WinExe</OutputType>
    <TargetFramework>net10.0-windows</TargetFramework>
    <UseWindowsForms>true</UseWindowsForms>
  </PropertyGroup>
</Project>
```

Саме `Microsoft.NET.Sdk`: `UseWindowsForms=true` імпортує Desktop SDK. Windows TFM потрібен для WinForms API.

Не використовувати:

- `.NET 8`, `net8.0-windows` або multi-targeting;
- WPF, MAUI, Blazor Hybrid, WebView2;
- `Microsoft.NET.Sdk.WindowsDesktop` як legacy-обхід;
- фоновий ASP.NET host чи browser UI.

## Коли активувати fallback

Лише після мінімального spike **і** зафіксованого блокера, наприклад:

- стабільно не вдається `IShellLinkW` / `IPersistFile` у windows-rs на реальних `.lnk`;
- `WH_KEYBOARD_LL` знову конфліктує з UI message loop після дотримання правил «немає `SendInput` у callback»;
- PerMonitorV2 + glow дає невиправний дефект позиції flyout на цільовому моніторі Acer.

Порівнювати **release** на цільовому ПК: correctness, startup, idle CPU, RSS, кілька циклів open/hide Win.

## Та сама архітектура, інший runtime

Один `WinExe`, ті самі межі:

- `Program`: startup, logging, named mutex, lifecycle;
- `ShortcutCatalog`: user/common Programs, Shell Link, кеш іконок;
- `StartMenuForm`: query, selection, launch;
- `HotkeyService`: `WH_KEYBOARD_LL` на окремому потоці; callback без I/O і без `SendInput`; dummy vk / акорди — через message-only window, як у Rust.

Пошук in-process, запуск `ShellExecute` абсолютного `.lnk`. Controls: `TextBox`, owner-drawn/virtualized список, одне borderless `Form` (`TopMost`, позиція `rcWork`). Не класти бізнес-логіку в event handlers.

DPI: PerMonitorV2 application manifest **до** `Application.Run`. Обробляти `DpiChanged`. Не фіксувати розміри форми в px дизайнера.

Win-key: ті самі інваріанти, що в [win32-start-menu.md](./win32-start-menu.md) — не `RegisterHotKey` для голої `LWin`; не `SendInput(VK_LWIN)` після solo.

## Не змішувати CLR і Rust

Fallback **замінює** `liteshell.exe`, а не доповнює. Заборонені CLR hosting у Rust, P/Invoke Rust DLL, C++/CLI, два UI-процеси з IPC, спільний in-memory cache.

## Acceptance checklist

- один екземпляр і лог у `%LOCALAPPDATA%\LiteShell`;
- обидва каталоги Programs і Unicode `.lnk`;
- пошук без I/O на клавішу;
- Enter запускає ярлик; Escape / клік зовні / Win ховають форму; процес і хук живуть;
- одиночна ліва Win не відкриває Explorer Start на 1-му, 2-му, 3-му натисканні;
- Win+E / Win+R / Win+D / Win+L / Win+Tab працюють;
- PerMonitorV2, низ-ліво work area;
- немає WebView2/Edge;
- RSS release виміряно поруч із Rust.

## Джерела

- Microsoft Learn: [MSBuild properties for WinForms/WPF](https://learn.microsoft.com/dotnet/core/project-sdk/msbuild-props-desktop)
- Microsoft Learn: [Target frameworks in SDK-style projects](https://learn.microsoft.com/dotnet/standard/frameworks)
- Microsoft Learn: [WinForms and WPF use `Microsoft.NET.Sdk`](https://learn.microsoft.com/dotnet/core/compatibility/sdk/5.0/sdk-and-target-framework-change)
