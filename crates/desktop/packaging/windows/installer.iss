; The Windows installer (D25, D106): per machine, in Program Files, built with Inno Setup 7.
; scripts/package/app.mjs compiles it and passes the product identity from config/product.toml as
; /D defines, with the folder holding the staged files (Stage) and where to write the installer.

#ifndef Stage
  #error Build this installer with scripts/package/app.mjs.
#endif

[Setup]
; The identifier names this install for upgrades and the uninstaller, so it never changes.
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#Publisher}
AppPublisherURL={#Website}
AppSupportURL={#Repository}/issues
AppUpdatesURL={#Repository}/releases
AppComments={#Summary}
AppContact={#SupportEmail}
VersionInfoVersion={#FileVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoCompany={#Publisher}
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} installer
VersionInfoOriginalFileName={#OutputName}.exe
DefaultDirName={autopf}\{#AppName}
DisableWelcomePage=no
DisableProgramGroupPage=yes
PrivilegesRequired=admin
SetupArchitecture=x64
ArchitecturesAllowed={#Arch}
ArchitecturesInstallIn64BitMode={#Arch}
MinVersion={#MinVersion}
; Restart Manager closes a running copy before its files are replaced; it holds no unsaved work.
CloseApplications=force
RestartApplications=no
UninstallLogging=yes
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\{#AppExe}.exe
UninstallDisplayName={#AppName}
; Matches Wirecatch Light (#f7f8fa / #eef0f4) and Wirecatch Dark (#1a1d23 / #15181d) from assets/theme.json.
WizardStyle=modern dynamic hidebevels
WizardBackColor=#f7f8fa
WizardBackColorDynamicDark=#1a1d23
WizardImageFile=wizard-sidebar-light-100.png,wizard-sidebar-light-125.png,wizard-sidebar-light-150.png,wizard-sidebar-light-200.png,wizard-sidebar-light-250.png
WizardImageFileDynamicDark=wizard-sidebar-dark-100.png,wizard-sidebar-dark-125.png,wizard-sidebar-dark-150.png,wizard-sidebar-dark-200.png,wizard-sidebar-dark-250.png
WizardImageBackColor=#eef0f4
WizardImageBackColorDynamicDark=#15181d
; Both regular and DynamicDark lists must be set in dynamic mode so dark mode keeps custom art; identical files are stored once.
WizardSmallImageFile=wizard-small-100.png,wizard-small-125.png,wizard-small-150.png,wizard-small-200.png,wizard-small-250.png
WizardSmallImageFileDynamicDark=wizard-small-100.png,wizard-small-125.png,wizard-small-150.png,wizard-small-200.png,wizard-small-250.png
WizardSmallImageBackColor=none
WizardSmallImageBackColorDynamicDark=none
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename={#OutputName}

[Messages]
BeveledLabel={#AppName} {#AppVersion}
WelcomeLabel1=Install [name]
WelcomeLabel2=This installs [name/ver] and its browser extension bridge on your computer.
FinishedHeadingLabel=[name] is ready

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
; If one still cannot be closed at uninstall, it goes at the next restart.
Source: "{#Stage}\{#AppExe}.exe"; DestDir: "{app}"; Flags: ignoreversion uninsrestartdelete notimestamp
Source: "{#Stage}\{#BridgeExe}.exe"; DestDir: "{app}"; Flags: ignoreversion uninsrestartdelete notimestamp
; The PhantomJS stand-in, alone in its folder: the app puts that folder first on yt-dlp's PATH (D281).
Source: "{#Stage}\{#StandIn}\{#StandIn}.exe"; DestDir: "{app}\{#StandIn}"; Flags: ignoreversion uninsrestartdelete notimestamp
Source: "{#Stage}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion notimestamp
Source: "{#Stage}\{#NoticesFile}"; DestDir: "{app}"; Flags: ignoreversion notimestamp

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}.exe"; AppUserModelID: "{#AppId}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}.exe"; AppUserModelID: "{#AppId}"; Tasks: desktopicon

[Run]
; Started as the person who ran the installer, never elevated (D25.4).
Filename: "{app}\{#AppExe}.exe"; Description: "Start {#AppName}"; Flags: nowait postinstall skipifsilent runasoriginaluser
; An update the app started runs silently, and the new version starts by itself (D111).
Filename: "{app}\{#AppExe}.exe"; Flags: nowait runasoriginaluser; Check: WizardSilent

[Code]
const
  EVENT_MODIFY_STATE = $0002;
  SYNCHRONIZE = $00100000;
  // Longer than OPEN_PATIENCE + QUIT_PATIENCE (25s) in crates/shell/src/quit.rs, the most the app takes to quit.
  APP_QUIT_WAIT_MS = 30000;

var
  // Set while this setup replaces the app that started it (D111).
  UpdatingFromApp: Boolean;
  Installed: Boolean;

function OpenEvent(Access: DWORD; Inherit: BOOL; Name: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function SetEvent(Handle: THandle): BOOL;
  external 'SetEvent@kernel32.dll stdcall';
function OpenProcess(Access: DWORD; Inherit: BOOL; ProcessId: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Milliseconds: DWORD): DWORD;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';

procedure AlignFooterLabel(Footer: TNewStaticText; LeftEdge: Integer; RefButton: TNewButton);
begin
  Footer.Caption := Trim(Footer.Caption);
  Footer.Left := LeftEdge;
  Footer.Top := RefButton.Top + ((RefButton.Height - Footer.Height) div 2);
  Footer.BringToFront;
end;

procedure InitializeWizard();
var
  ButtonGap: Integer;
begin
  // Extend OuterNotebook to the full window height so the Welcome and Finished sidebars reach the bottom edge.
  WizardForm.InnerNotebook.Anchors := [akLeft, akTop, akRight];
  WizardForm.RunList.Anchors := [akLeft, akTop, akRight];
  WizardForm.OuterNotebook.Height := WizardForm.ClientHeight;
  WizardForm.OuterNotebook.SendToBack;
  // Match the gap between Back and Next/Install to the gap between Next/Install and Cancel.
  ButtonGap := WizardForm.CancelButton.Left - (WizardForm.NextButton.Left + WizardForm.NextButton.Width);
  if ButtonGap > 0 then
    WizardForm.BackButton.Left := WizardForm.NextButton.Left - WizardForm.BackButton.Width - ButtonGap;
  // Align the footer version label with the page content margin and center it on the button row.
  AlignFooterLabel(WizardForm.BeveledLabel, WizardForm.InnerNotebook.Left, WizardForm.CancelButton);
end;

procedure InitializeUninstallProgressForm();
begin
  AlignFooterLabel(
    UninstallProgressForm.BeveledLabel,
    UninstallProgressForm.InnerNotebook.Left,
    UninstallProgressForm.CancelButton
  );
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  DirInfo: String;
  Summary: String;
begin
  DirInfo := MemoDirInfo;
  if (DirInfo = '') and (WizardDirValue <> '') then
    DirInfo := SetupMessage(msgReadyMemoDir) + NewLine + Space + WizardDirValue;
  Summary := 'Included:' + NewLine +
    Space + '{#AppName} desktop app' + NewLine +
    Space + 'Browser extension bridge (all users)' + NewLine +
    Space + 'Media script helper';
  if DirInfo <> '' then
    Summary := DirInfo + NewLine + NewLine + Summary;
  if MemoTasksInfo <> '' then
    Summary := Summary + NewLine + NewLine + MemoTasksInfo;
  Result := Summary;
end;

// This setup has its approval: tells the app, which waits until now to quit, and gives it time,
// since Restart Manager would otherwise end it while its downloads stop.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  RawPid: UInt64;
  Pid: DWORD;
  Handle: THandle;
begin
  Result := '';
  RawPid := StrToUInt64Def(ExpandConstant('{param:UPDATEFROM|0}'), 0);
  if (RawPid = 0) or (RawPid > $FFFFFFFF) then
    exit;
  Pid := RawPid;
  UpdatingFromApp := True;
  Handle := OpenEvent(EVENT_MODIFY_STATE, False, 'Local\AppUpdateApproved-' + UIntToStr(RawPid));
  if Handle <> 0 then
  begin
    SetEvent(Handle);
    CloseHandle(Handle);
  end else
    LogFmt('Could not open update approval event for pid %u (error %d)', [Pid, DLLGetLastError]);
  Handle := OpenProcess(SYNCHRONIZE, False, Pid);
  if Handle <> 0 then
  begin
    WaitForSingleObject(Handle, APP_QUIT_WAIT_MS);
    CloseHandle(Handle);
  end else
    LogFmt('Could not open updating process %u (error %d)', [Pid, DLLGetLastError]);
end;

// The app quit for an update that failed: Setup has rolled back, so the old version starts again.
procedure DeinitializeSetup();
var
  Code: Integer;
begin
  if UpdatingFromApp and not Installed then
    ExecAsOriginalUser(ExpandConstant('{app}\{#AppExe}.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

function RunProgram(Exe: String; Params: String): Integer;
var
  Path: String;
  Code: Integer;
  Ran: Boolean;
begin
  Path := ExpandConstant('{app}\' + Exe + '.exe');
  try
    Ran := ExecAndLogOutput(Path, Params, '', SW_HIDE, ewWaitUntilTerminated, Code, nil);
  except
    LogFmt('Output logging unavailable for %s: %s', [Exe, GetExceptionMessage]);
    Ran := Exec(Path, Params, '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  if not Ran then
    Code := -1;
  Result := Code;
end;

function RunBridge(Params: String): Integer;
begin
  Result := RunProgram('{#BridgeExe}', Params);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    exit;
  Installed := True;
  WizardForm.StatusLabel.Caption := 'Connecting browser extensions...';
  WizardForm.FilenameLabel.Caption := '';
  // Every user's browsers reach the bridge in Program Files, which only administrators can change (D25.2).
  Code := RunBridge('install --all-users');
  if Code <> 0 then
  begin
    LogFmt('%s install --all-users exited with %d', ['{#BridgeExe}', Code]);
    SuppressibleTaskDialogMsgBox(
      'Browser extension could not be connected',
      '{#AppName} is installed, but the browser extension could not be connected to it for every user of this computer. Run this installer again to try once more.',
      mbError, MB_OK, [], 0, IDOK);
  end;
end;

// CloseApplications covers Setup only. By path, not by name: a copy run from elsewhere is not this install.
// The bridge first, since a bridge left running starts the app again; WMI reads ExecutablePath across architectures.
procedure StopInstalledPrograms();
var
  PowerShell: String;
  Folder: String;
  Params: String;
  Code: Integer;
  Ran: Boolean;
begin
  PowerShell := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
  Folder := AddBackslash(ExpandConstant('{app}'));
  StringChangeEx(Folder, '''', '''''', True);
  Params :=
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' +
    '$folder = ''' + Folder + '''; $q = [char]39; ' +
    'foreach ($name in ''{#BridgeExe}.exe'', ''{#StandIn}.exe'', ''{#AppExe}.exe'') { ' +
    '$ids = @(try { Get-CimInstance Win32_Process -Filter (''Name='' + $q + $name + $q) -ErrorAction Stop | ' +
    'Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($folder, [StringComparison]::OrdinalIgnoreCase) } | ' +
    'Select-Object -ExpandProperty ProcessId } catch { ' +
    'Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($name)) -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -and $_.Path.StartsWith($folder, [StringComparison]::OrdinalIgnoreCase) } | ' +
    'Select-Object -ExpandProperty Id }); ' +
    'if ($ids) { $procs = @(Get-Process -Id $ids -ErrorAction SilentlyContinue); ' +
    'if ($procs) { $procs | Stop-Process -Force -ErrorAction SilentlyContinue; ' +
    '$procs | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue } } }; exit 0"';
  try
    Ran := ExecAndLogOutputWithNativeSysDir(PowerShell, Params, '', SW_SHOWNORMAL, ewWaitUntilTerminated, Code, nil);
  except
    LogFmt('Output logging unavailable for PowerShell: %s', [GetExceptionMessage]);
    Ran := ExecWithNativeSysDir(PowerShell, Params, '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  if not Ran then
    Log('PowerShell could not be started to close the running programs')
  else if Code <> 0 then
    LogFmt('PowerShell exited with %d while closing running programs', [Code]);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  // Before the files go, so no browser is left pointing at a bridge that no longer exists. Only the
  // account running the uninstaller can be reached for the per-user parts.
  Code := RunBridge('uninstall --all-users');
  if Code <> 0 then
    LogFmt('%s uninstall --all-users exited with %d', ['{#BridgeExe}', Code]);
  Code := RunBridge('uninstall');
  if Code <> 0 then
    LogFmt('%s uninstall exited with %d', ['{#BridgeExe}', Code]);
  // The app owns where its start-at-sign-in entry is kept.
  Code := RunProgram('{#AppExe}', '--remove-start-entry');
  if Code <> 0 then
    LogFmt('%s --remove-start-entry exited with %d', ['{#AppExe}', Code]);
  // Remove the per-user toast notification identity for the account running the uninstaller (D52.5).
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\{#AppId}');
  StopInstalledPrograms();
end;
