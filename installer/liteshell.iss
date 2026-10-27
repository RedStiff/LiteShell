; LiteShell per-user Setup.exe (no admin).
; Built by scripts\package-release.ps1 after the dist layout exists.
; SourceDir is set on the ISCC command line: /DPkgDir=...\dist\LiteShell-...

#ifndef PkgDir
  #error "Pass /DPkgDir=<path to packaged LiteShell-*> folder"
#endif

#define MyAppName "LiteShell"
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#define MyAppPublisher "RedStiff"
#define MyAppURL "mailto:RedStiff47@gmail.com"
#define MyAppExeName "liteshell.exe"

[Setup]
AppId={{A8F3C2E1-9B4D-4F70-8E2A-7C1D0B5E4A21}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
DefaultDirName={localappdata}\LiteShell
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile={#PkgDir}\LICENSE
InfoBeforeFile={#PkgDir}\INSTALL.md
OutputDir={#PkgDir}\..
OutputBaseFilename=LiteShell-{#MyAppVersion}-Setup
SetupIconFile=..\assets\liteshell.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\bin\{#MyAppExeName}
CloseApplications=yes
RestartApplications=no
; Do not touch HKCU Winlogon Shell here — user opts in via Settings / -RegisterShell.

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "launchafter"; Description: "Launch LiteShell after install"; Flags: checkedonce

[Files]
Source: "{#PkgDir}\bin\*"; DestDir: "{app}\bin"; Flags: ignoreversion recursesubdirs
Source: "{#PkgDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\INSTALL.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\install-liteshell.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\uninstall-liteshell.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\set-liteshell-shell.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\restore-explorer-shell.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PkgDir}\diag-browser.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\bin\{#MyAppExeName}"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\bin\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\bin\{#MyAppExeName}"; Description: "Launch LiteShell"; Flags: nowait postinstall skipifsilent; Tasks: launchafter

[UninstallRun]
; Restore Explorer shell first if this machine was on sole-shell (best-effort, no admin).
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\restore-explorer-shell.ps1"""; Flags: runhidden waituntilterminated; RunOnceId: "RestoreExplorer"

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
end;

procedure SHChangeNotify(wEventId: Integer; uFlags: Cardinal; dwItem1, dwItem2: Integer);
  external 'SHChangeNotify@shell32.dll stdcall';

{ Folders open in Explorer again: LiteShell's «Open in Files» default verb points at the exe
  being removed — left behind, every folder fails to open. Only our own verb and default. }
procedure RemoveFolderVerb(const ClassName: String);
var
  ShellKey, Value: String;
begin
  ShellKey := 'Software\Classes\' + ClassName + '\shell';
  RegDeleteKeyIncludingSubkeys(HKCU, ShellKey + '\LiteShellFiles');
  if RegQueryStringValue(HKCU, ShellKey, '', Value) and (Value = 'LiteShellFiles') then
    RegDeleteValue(HKCU, ShellKey, '');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveFolderVerb('Directory');
    RemoveFolderVerb('Drive');
    { SHCNE_ASSOCCHANGED, SHCNF_IDLIST }
    SHChangeNotify($08000000, 0, 0, 0);
  end;
end;
