; Claude & Codex Sessions: the Windows installer (Inno Setup 6). Per user, no administrator rights.
;
; It installs the tray app and the hook to %LOCALAPPDATA%\Programs\claude-codex-sessions (no space in the path: the
; hook commands it writes into settings.json then need no quotes, which PowerShell would read as a string), adds a
; Start-menu shortcut carrying the AppUserModelID that toasts are shown under, can start the tray when you sign in,
; and wires the hooks into every Claude Code and Codex account. Uninstalling unwires them, which also puts back any
; status line the hook had replaced.
;
; Built by .github/workflows/release.yml (and ci.yml), from the repository's root:
;   iscc /DVersion=1.2.3 /DArch=x64 /DBinDir=..\..\target\x86_64-pc-windows-msvc\release packaging\windows\claude-codex-sessions.iss

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Arch
  #define Arch "x64"
#endif
#ifndef BinDir
  #define BinDir "..\..\target\release"
#endif

#define AppName "Claude & Codex Sessions"
; the same as APP_ID in crates/platform/src/windows.rs
#define AppUserModelId "DhiaBenHamouda.ClaudeCodexSessions"
#define Tray "claude-codex-sessions-tray.exe"
#define Hook "claude-codex-sessions-hook.exe"
#define Url "https://github.com/Dhia-dbh/claude-codex-sessions-tray"
; the same as RUN_VALUE in crates/platform/src/windows.rs, so the settings' switch and this task are one
#define RunValue "Claude Codex Sessions"
#define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"

[Setup]
AppId={{6875B61B-3500-4B99-852A-B5521C89A5EA}
AppName={#AppName}
AppVersion={#Version}
AppVerName={#AppName} {#Version}
AppPublisher=Dhia Ben Hamouda
AppPublisherURL={#Url}
AppSupportURL={#Url}/issues
AppUpdatesURL={#Url}/releases
DefaultDirName={localappdata}\Programs\claude-codex-sessions
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=claude-codex-sessions-{#Version}-{#Arch}-setup
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\icon.ico
UninstallDisplayName={#AppName}
LicenseFile=..\..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif

[Tasks]
Name: "autostart"; Description: "Start {#AppName} when I sign in"
Name: "wire"; Description: "Wire the hooks into every Claude Code and Codex account (%USERPROFILE%\.claude*, .codex*)"

[Files]
Source: "{#BinDir}\{#Tray}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\{#Hook}"; DestDir: "{app}"; Flags: ignoreversion
Source: "icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#Tray}"; IconFilename: "{app}\icon.ico"; AppUserModelID: "{#AppUserModelId}"; Comment: "A light in the tray for every Claude Code and Codex session"

[Registry]
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "{#RunValue}"; ValueData: """{app}\{#Tray}"""; Tasks: autostart

[Run]
Filename: "{app}\{#Hook}"; Parameters: "install"; Flags: runhidden waituntilterminated; Tasks: wire; StatusMsg: "Wiring the hooks into Claude Code and Codex..."
Filename: "{app}\{#Tray}"; Description: "Start {#AppName} now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; first the hooks: unwiring reads what they replaced from the settings this uninstall may remove after
Filename: "{app}\{#Hook}"; Parameters: "uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "Unwire"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM {#Tray}"; Flags: runhidden waituntilterminated; RunOnceId: "StopTray"

[Code]
procedure StopRunning();
var
  ResultCode: Integer;
begin
  { the tray, and the hooks waiting for a usage limit to reset (resume-wait), which hold the hook's file: the tray
    types `continue` into the sessions they were to wake }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#Tray}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#Hook}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunning();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopRunning();
  if CurUninstallStep = usPostUninstall then
  begin
    { started by the task, or by the settings' switch }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunKey}', '{#RunValue}');
    if (not UninstallSilent) and (MsgBox('Remove the sessions'' state and the settings too?', mbConfirmation, MB_YESNO) = IDYES) then
    begin
      DelTree(ExpandConstant('{localappdata}\claude-codex-sessions'), True, True, True);
      DelTree(ExpandConstant('{userappdata}\claude-codex-sessions'), True, True, True);
    end;
  end;
end;
