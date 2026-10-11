param([string]$Mode, [string]$Aumid = 'Microsoft.WindowsCalculator_8wekyb3d8bbwe!App')
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
[ComImport, Guid("2e941141-7f97-4756-ba1d-9decde894a3d"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IApplicationActivationManager {
  [PreserveSig] int ActivateApplication([MarshalAs(UnmanagedType.LPWStr)] string id, [MarshalAs(UnmanagedType.LPWStr)] string args, int opts, out uint pid);
}
[ComImport, Guid("000214e4-0000-0000-c000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IContextMenu {
  [PreserveSig] int QueryContextMenu(IntPtr hmenu, uint idx, uint first, uint last, uint flags);
  [PreserveSig] int InvokeCommand(ref CMIC info);
  [PreserveSig] int GetCommandString(UIntPtr id, uint flags, IntPtr res, IntPtr name, uint cch);
}
[StructLayout(LayoutKind.Sequential)] public struct CMIC { public int cbSize; public int fMask; public IntPtr hwnd; public IntPtr lpVerb; public IntPtr lpParameters; public IntPtr lpDirectory; public int nShow; public int dwHotKey; public IntPtr hIcon; }
[ComImport, Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IShellItem {
  [PreserveSig] int BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, [MarshalAs(UnmanagedType.IUnknown)] out object ppv);
}
public static class P {
  [DllImport("shell32.dll", CharSet=CharSet.Unicode)] public static extern int SHCreateItemFromParsingName(string name, IntPtr pbc, ref Guid riid, out IShellItem item);
  [DllImport("user32.dll")] public static extern IntPtr CreatePopupMenu();
  [DllImport("user32.dll")] public static extern bool DestroyMenu(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetMenuItemID(IntPtr h, int pos);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetMenuString(IntPtr h, uint item, StringBuilder s, int n, uint flags);
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  public static List<string> Windows() {
    var list = new List<string>();
    EnumWindows((h, l) => { if (IsWindowVisible(h)) { uint pid; GetWindowThreadProcessId(h, out pid); var c = new StringBuilder(128); GetClassName(h, c, 128); var t = new StringBuilder(128); GetWindowText(h, t, 128); if (t.Length > 0) list.Add(h + "|" + pid + "|" + c + "|" + t); } return true; }, IntPtr.Zero);
    return list;
  }
  public static string Activate(string aumid) {
    var t = Type.GetTypeFromCLSID(new Guid("45BA127D-10A8-46EA-8AB7-56EA9078943C"));
    var m = (IApplicationActivationManager)Activator.CreateInstance(t);
    uint pid; int hr = m.ActivateApplication(aumid, "", 0, out pid);
    return String.Format("hr=0x{0:X8} pid={1}", hr, pid);
  }
  public static string Verb(string parsing, string verb) {
    Guid iidItem = new Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe"); IShellItem item;
    int hr = SHCreateItemFromParsingName(parsing, IntPtr.Zero, ref iidItem, out item);
    if (hr != 0) return String.Format("SHCreateItemFromParsingName hr=0x{0:X8}", hr);
    Guid bhid = new Guid("b8c0bd9f-ed24-455c-83e6-d5390c4fe8c4"); // BHID_SFUIObject
    Guid iidCm = new Guid("000214e4-0000-0000-c000-000000000046"); object o;
    hr = item.BindToHandler(IntPtr.Zero, ref bhid, ref iidCm, out o);
    if (hr != 0) return String.Format("BindToHandler hr=0x{0:X8}", hr);
    var cm = (IContextMenu)o; IntPtr menu = CreatePopupMenu();
    hr = cm.QueryContextMenu(menu, 0, 1, 0x7fff, 0);
    var sb = new StringBuilder(); int n = GetMenuItemCount(menu);
    for (int i = 0; i < n; i++) { var s = new StringBuilder(128); GetMenuString(menu, (uint)i, s, 128, 0x400); sb.Append("[" + GetMenuItemID(menu, i) + ":" + s + "]"); }
    var info = new CMIC(); info.cbSize = Marshal.SizeOf(typeof(CMIC)); info.fMask = 0x400; info.nShow = 1;
    info.lpVerb = Marshal.StringToHGlobalAnsi(verb);
    int hr2 = cm.InvokeCommand(ref info);
    DestroyMenu(menu);
    return String.Format("QueryContextMenu hr=0x{0:X8} items={1} InvokeCommand({2}) hr=0x{3:X8}", hr, sb, verb, hr2);
  }
}
'@
$before = [P]::Windows()
$sw = [Diagnostics.Stopwatch]::StartNew()
switch ($Mode) {
  'activate' { $r = [P]::Activate($Aumid) }
  'verb'     { $r = [P]::Verb("shell:AppsFolder\$Aumid", 'open') }
  'explorer' { $p = Start-Process explorer.exe -ArgumentList "shell:AppsFolder\$Aumid" -PassThru; $r = "explorer pid=$($p.Id)" }
  'shellexec'{ try { Start-Process "shell:AppsFolder\$Aumid"; $r = 'ShellExecute ok' } catch { $r = "ShellExecute failed: $($_.Exception.Message)" } }
  'none'     { $r = 'baseline' }
}
"RESULT $Mode : $r  (${($sw.ElapsedMilliseconds)} ms)"
"elapsed_ms=$($sw.ElapsedMilliseconds)"
Start-Sleep -Seconds 5
$after = [P]::Windows()
"NEW WINDOWS:"; $after | Where-Object { $before -notcontains $_ }
"ShellWindow=$([P]::GetShellWindow()) Progman=$([P]::FindWindow('Progman',$null)) Tray=$([P]::FindWindow('Shell_TrayWnd',$null))"
