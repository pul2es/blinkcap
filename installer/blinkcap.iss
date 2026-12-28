; Installer of Blinkcap, for Inno Setup 6. scripts\release.ps1 builds it and names the program, its
; version and the folder to write to.

#define Name "Blinkcap"
#define Assets SourcePath + "..\crates\app\assets"
#ifndef Exe
  #error Run scripts\release.ps1
#endif
#ifndef Licences
  #define Licences Assets + "\THIRD-PARTY.txt"
#endif

[Setup]
; Never change AppId: an update finds the installed app by it.
AppId={{86A7B160-A818-4858-968C-65E634BBBC07}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=The Blinkcap contributors
VersionInfoVersion={#Version}
; The current user only, no administrator rights. The app replaces itself in this folder.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#Name}
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 11, since the app counts on how it treats the Print Screen key.
MinVersion=10.0.22000
; The code below asks the app itself to close, so that a recording is finished and saved.
CloseApplications=no
SetupIconFile={#Assets}\app.ico
UninstallDisplayIcon={app}\blinkcap.exe
UninstallDisplayName={#Name}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Out}
OutputBaseFilename=Blinkcap-Setup

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "blinkcap.exe"; Flags: ignoreversion
Source: "{#SourcePath}..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourcePath}..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Licences}"; DestDir: "{app}"; DestName: "THIRD-PARTY.txt"; Flags: ignoreversion

[Icons]
; The app gives Windows the same ID, so a pinned icon and the window are one.
Name: "{autoprograms}\{#Name}"; Filename: "{app}\blinkcap.exe"; AppUserModelID: "{#Name}"

[Run]
Filename: "{app}\blinkcap.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent
; A silent update starts again only what it has closed.
Filename: "{app}\blinkcap.exe"; Parameters: "--quiet"; Flags: nowait; Check: WasClosedSilently

[InstallDelete]
; What an update that was cut off left behind. The version installed now is the one that counts.
Type: files; Name: "{app}\blinkcap.old.exe"
Type: files; Name: "{app}\blinkcap.new.exe"

[UninstallDelete]
Type: files; Name: "{app}\blinkcap.old.exe"
Type: files; Name: "{app}\blinkcap.new.exe"

[Code]
const
  { The running app holds this name. }
  Running = 'Local\Blinkcap';
  StillRuns = 'Blinkcap is still running. It may be recording. Close it and try again.';

var
  WasClosed: Boolean;

function WasClosedSilently: Boolean;
begin
  Result := WasClosed and WizardSilent;
end;

{ True if the app does not run any more. The app waits up to 30 seconds for the running copy. }
function CloseApp: Boolean;
var
  Code: Integer;
begin
  Result := not CheckForMutexes(Running);
  if Result then
    Exit;
  Exec(ExpandConstant('{app}\blinkcap.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := not CheckForMutexes(Running);
  WasClosed := Result;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if CloseApp then
    Result := ''
  else
    Result := StillRuns;
end;

function InitializeUninstall: Boolean;
begin
  Result := CloseApp;
  if not Result then
    SuppressibleMsgBox(StillRuns, mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
  Code: Integer;
begin
  { While the program and its note about the former setting are still there. }
  if CurUninstallStep = usUninstall then
    Exec(ExpandConstant('{app}\blinkcap.exe'), '--give-back', '', SW_HIDE,
      ewWaitUntilTerminated, Code);
  if CurUninstallStep <> usPostUninstall then
    Exit;
  Data := ExpandConstant('{localappdata}\{#Name}');
  DelTree(Data + '\updates', True, True, True);
  { A silent uninstall asks nothing and keeps them. }
  if FileExists(Data + '\settings.json') and not UninstallSilent and (MsgBox(
      'Keep your settings?' + #13#10#13#10 +
      'Your pictures and videos stay in any case.',
      mbConfirmation, MB_YESNO) = IDNO) then
    DelTree(Data + '\*', False, True, False);
  { These go only if they are empty: "work" may hold a recording that was cut off. }
  RemoveDir(Data + '\work');
  RemoveDir(Data);
end;
