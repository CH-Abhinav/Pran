#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif

#ifndef DistDir
  #define DistDir "..\..\dist"
#endif

[Setup]
AppId={{8F54A3E9-4B1C-4D2E-9F1A-7C3B2A1E0D94}
AppName=Pran Programming Language
AppVersion={#MyAppVersion}
AppPublisher=CH-Abhinav
AppPublisherURL=https://ch-abhinav.github.io/Pran/
AppSupportURL=https://github.com/CH-Abhinav/Pran/issues
AppUpdatesURL=https://github.com/CH-Abhinav/Pran/releases
DefaultDirName={localappdata}\Pran
DefaultGroupName=Pran
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#DistDir}
OutputBaseFilename=pran-v{#MyAppVersion}-x86_64-windows-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE

[Files]
Source: "{#DistDir}\stage\bin\pran.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#DistDir}\stage\bin\pranc.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#DistDir}\stage\lib\*"; DestDir: "{app}\lib"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\SKILL.md"; DestDir: "{app}"; Flags: ignoreversion

[Tasks]
Name: "addtopath"; Description: "Add Pran to your User PATH (recommended)"; Flags: checkedonce
Name: "assocpran"; Description: "Associate .pran source files with Pran"; Flags: unchecked

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin')); Tasks: addtopath
Root: HKCU; Subkey: "Software\Classes\.pran"; ValueType: string; ValueName: ""; ValueData: "PranSourceFile"; Flags: uninsdeletevalue; Tasks: assocpran
Root: HKCU; Subkey: "Software\Classes\PranSourceFile"; ValueType: string; ValueName: ""; ValueData: "Pran Source File"; Flags: uninsdeletekey; Tasks: assocpran
Root: HKCU; Subkey: "Software\Classes\PranSourceFile\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\pran.exe"" run ""%1"" --bundle=jit"; Tasks: assocpran

[Code]
function NeedsAddPath(Param: string): Boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  OldPath, Target, NewPath: string;
  P: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Target := ExpandConstant('{app}\bin');
    if RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OldPath) then
    begin
      NewPath := OldPath;
      P := Pos(';' + Target, NewPath);
      if P > 0 then
        Delete(NewPath, P, Length(Target) + 1)
      else if NewPath = Target then
        NewPath := '';
      if NewPath <> OldPath then
        RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath);
    end;
  end;
end;
