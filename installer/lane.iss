; Lane's installer: a normal Windows setup wizard, for the current user, with no admin rights.
;
; Build it with scripts/package-windows.ps1, which passes the version and the built exe:
;   ISCC.exe /DAppVersion=1.0.0 /DSourceExe=..\target\release\lane.exe installer\lane.iss
;
; Lane.exe is also the MCP server (`Lane.exe mcp`), and agents keep copies of it running. Those
; hold the file open, so an upgrade sets the old file aside instead of replacing it, and the
; servers carry on until their agents restart them. An uninstall stops them.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\lane.exe"
#endif

#define AppName "Lane"
#define AppExe "Lane.exe"

[Setup]
; Never change this: Windows knows the installed app by it, for upgrades and uninstalling.
AppId={{5F0033EF-9195-41FB-94BF-E7CDC2A4704E}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Beroris
AppPublisherURL=https://github.com/Beroris/lane
AppSupportURL=https://github.com/Beroris/lane/issues
AppComments=A project board that your coding agents can use too.
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} Setup
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#AppName}
DisableDirPage=yes
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableWelcomePage=no
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
SetupIconFile=..\platforms\windows\res\app.ico
WizardStyle=modern
WizardSizePercent=100
WizardSmallImageFile=..\assets\icon.png
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\dist
OutputBaseFilename=Lane-{#AppVersion}-Setup
; Lane is closed by the code below, so Windows' "close these apps" page isn't needed.
CloseApplications=no
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Put a shortcut on the desktop"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; Comment: "Project board"
Name: "{userdesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Comment: "Project board"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "Start {#AppName} now"; Flags: postinstall nowait skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\Lane.old*.exe"
Type: dirifempty; Name: "{app}"

[Code]
{ Asks the running app to close, so its exe can be set aside or removed. }
procedure QuitLane();
var
  Code: Integer;
  I: Integer;
  Exe: String;
begin
  Exe := ExpandConstant('{app}\{#AppExe}');
  if FileExists(Exe) then
    Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  for I := 1 to 50 do
  begin
    if not CheckForMutexes('Local\Beroris.Lane.Instance') then
      Break;
    Sleep(100);
  end;
end;

{ Deletes the copies earlier upgrades set aside. One still in use by a server stays for next time. }
procedure DeleteSetAside();
var
  Dir: String;
  Find: TFindRec;
begin
  Dir := ExpandConstant('{app}');
  if FindFirst(Dir + '\Lane.old*.exe', Find) then
  begin
    try
      repeat
        DeleteFile(Dir + '\' + Find.Name);
      until not FindNext(Find);
    finally
      FindClose(Find);
    end;
  end;
end;

{ Moves the installed exe out of the way under another name. Windows allows that while MCP
  servers are running from it, where replacing the file would fail. }
procedure SetAside();
var
  Dir, Old: String;
  I: Integer;
begin
  Dir := ExpandConstant('{app}');
  if not FileExists(Dir + '\{#AppExe}') then
    Exit;
  I := 0;
  repeat
    I := I + 1;
    Old := Dir + '\Lane.old-' + IntToStr(I) + '.exe';
  until not FileExists(Old);
  RenameFile(Dir + '\{#AppExe}', Old);
end;

{ Ends every process running from the installed exe: the MCP servers agents started. Copies of
  Lane elsewhere, such as a portable one, are left alone. }
procedure StopServers();
var
  Locator, Service, List, Proc: Variant;
  I: Integer;
  Exe, Path: String;
begin
  Exe := Lowercase(ExpandConstant('{app}\{#AppExe}'));
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Service := Locator.ConnectServer('.', 'root\CIMV2');
    List := Service.ExecQuery('SELECT ProcessId, ExecutablePath FROM Win32_Process WHERE Name = "{#AppExe}"');
    for I := 0 to List.Count - 1 do
    begin
      Proc := List.ItemIndex(I);
      { A process this user can't look into has no path, and isn't ours. }
      if not VarIsNull(Proc.ExecutablePath) then
      begin
        Path := Proc.ExecutablePath;
        if Lowercase(Path) = Exe then
          Proc.Terminate();
      end;
    end;
  except
  end;
  { Windows lets go of the file a moment after its last process ends. }
  for I := 1 to 30 do
  begin
    if DeleteFile(Exe) or not FileExists(Exe) then
      Break;
    Sleep(100);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  QuitLane();
  SetAside();
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    DeleteSetAside();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    QuitLane();
    StopServers();
  end;
  if (CurUninstallStep = usPostUninstall) and DirExists(ExpandConstant('{userappdata}\{#AppName}')) and not UninstallSilent() then
  begin
    if MsgBox('Also remove your Lane boards and settings?' #13#10#13#10 'Keep them if you might install Lane again. Every project, item and backup is in them.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(ExpandConstant('{userappdata}\{#AppName}'), True, True, True);
  end;
end;
