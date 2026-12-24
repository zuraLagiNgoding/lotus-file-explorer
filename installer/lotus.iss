; Inno Setup 6 script for Lotus File Explorer
; Build with: ISCC.exe /DMyAppVersion=0.2.1 installer\lotus.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.2.1"
#endif

#define MyAppName "Lotus"
#define MyAppPublisher "Lotus"
#define MyAppURL "https://github.com/zuraLagiNgoding/lotus-file-explorer"
#define MyAppExeName "lotus-gui.exe"
#define MyAppCliName "lotus.exe"

[Setup]
; Stable AppId ensures upgrades replace previous versions cleanly in place.
AppId={{7B2F8A1E-4D9C-4E3A-B1C2-8F0D6E5A4C3B}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
; Per-user install by default (no admin required), with option for all-users dialog.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=Lotus-Setup-{#MyAppVersion}
SetupIconFile=..\assets\lotus.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
; Notify running apps after the PATH update in [Code] (new terminals pick it up).
ChangesEnvironment=yes
; Never touch %APPDATA%\Lotus\config.json during install, upgrade, or uninstall.

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\{#MyAppCliName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\lotus.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\lotus.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\lotus.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
function NormalizePathEntry(const Value: string): string;
begin
  Result := Trim(Value);
  while (Length(Result) > 3) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
  Result := LowerCase(Result);
end;

function PathContainsEntry(const PathValue, Entry: string): Boolean;
var
  Rest, Part, Target: string;
  P: Integer;
begin
  Target := NormalizePathEntry(Entry);
  Rest := PathValue;
  Result := False;
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P > 0 then
    begin
      Part := Copy(Rest, 1, P - 1);
      Delete(Rest, 1, P);
    end
    else
    begin
      Part := Rest;
      Rest := '';
    end;
    if NormalizePathEntry(Part) = Target then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function AppendPathEntry(const PathValue, Entry: string): string;
begin
  if Trim(PathValue) = '' then
    Result := Entry
  else if PathValue[Length(PathValue)] = ';' then
    Result := PathValue + Entry
  else
    Result := PathValue + ';' + Entry;
end;

function RemovePathEntry(const PathValue, Entry: string): string;
var
  Rest, Part, Target, Kept: string;
  P: Integer;
begin
  Target := NormalizePathEntry(Entry);
  Rest := PathValue;
  Kept := '';
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P > 0 then
    begin
      Part := Copy(Rest, 1, P - 1);
      Delete(Rest, 1, P);
    end
    else
    begin
      Part := Rest;
      Rest := '';
    end;
    if (Part <> '') and (NormalizePathEntry(Part) <> Target) then
    begin
      if Kept <> '' then
        Kept := Kept + ';';
      Kept := Kept + Part;
    end;
  end;
  Result := Kept;
end;

procedure AddAppToPath();
var
  RootKey: Integer;
  AppDir, OldPath, NewPath: string;
begin
  AppDir := ExpandConstant('{app}');
  if IsAdminInstallMode then
    RootKey := HKEY_LOCAL_MACHINE
  else
    RootKey := HKEY_CURRENT_USER;
  if not RegQueryStringValue(RootKey, 'Environment', 'Path', OldPath) then
    OldPath := '';
  if PathContainsEntry(OldPath, AppDir) then
    Exit;
  NewPath := AppendPathEntry(OldPath, AppDir);
  if not RegWriteExpandStringValue(RootKey, 'Environment', 'Path', NewPath) then
    MsgBox('Lotus could not add its folder to PATH. Add "' + AppDir + '" manually to use the lotus command.', mbError, MB_OK);
end;

procedure RemoveAppFromPath();
var
  RootKey: Integer;
  AppDir, OldPath, NewPath: string;
begin
  AppDir := ExpandConstant('{app}');
  if IsAdminInstallMode then
    RootKey := HKEY_LOCAL_MACHINE
  else
    RootKey := HKEY_CURRENT_USER;
  if not RegQueryStringValue(RootKey, 'Environment', 'Path', OldPath) then
    Exit;
  if not PathContainsEntry(OldPath, AppDir) then
    Exit;
  NewPath := RemovePathEntry(OldPath, AppDir);
  RegWriteExpandStringValue(RootKey, 'Environment', 'Path', NewPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    AddAppToPath;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RemoveAppFromPath;
end;
