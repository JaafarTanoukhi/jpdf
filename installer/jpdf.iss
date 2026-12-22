; jpdf Windows installer (Inno Setup 6.3+).
;
; Per-user install only:
;   files      %LOCALAPPDATA%\Programs\jpdf
;   shortcuts  Start Menu (plus optional Desktop task, unchecked by default)
;   registry   HKCU only (no admin prompt / UAC)
;   uninstall  Settings > Apps > Installed apps (or the Start Menu's right-click
;              Uninstall), with a prompt to optionally remove reading data.
;
; Build with installer\build.ps1 (passes AppVersion / AppVersion4 from Cargo.toml).
; Windows does not allow installers to set the default PDF handler silently, so
; jpdf is registered as a PDF handler (ProgID + Open With + RegisteredApplications)
; and the Finish page offers a checked "Set jpdf as the default PDF app" entry
; which runs `jpdf.exe --default-apps` to open Settings > Default apps for jpdf.

#ifndef AppVersion
  #error AppVersion must be passed by installer\build.ps1
#endif
#ifndef AppVersion4
  #error AppVersion4 must be passed by installer\build.ps1
#endif
#ifndef TargetReleaseDir
  #error TargetReleaseDir must be passed by installer\build.ps1
#endif

#define AppName "jpdf"
#define AppExe "jpdf.exe"
#define AppPublisher "jpdf"

[Setup]
AppId={{B6F1D0E2-7A4C-4E39-9C58-3D2A6F8B1E47}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
VersionInfoVersion={#AppVersion4}
VersionInfoProductVersion={#AppVersion4}
VersionInfoTextVersion={#AppVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoProductName={#AppName}
VersionInfoCompany={#AppPublisher}
VersionInfoDescription=jpdf Setup
DefaultDirName={autopf}\jpdf
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=jpdf-setup-{#AppVersion}
SetupIconFile=..\assets\jpdf.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
ChangesAssociations=yes
AllowNoIcons=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#TargetReleaseDir}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\jpdf"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppExe}"; Comment: "jpdf - fast, lightweight PDF reader"
Name: "{userdesktop}\jpdf"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppExe}"; Comment: "jpdf - fast, lightweight PDF reader"; Tasks: desktopicon

[Registry]
; ---- PDF file type (ProgID) ----
Root: HKCU; Subkey: "Software\Classes\jpdf.pdf"; ValueType: string; ValueName: ""; ValueData: "PDF document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\jpdf.pdf\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExe},0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\jpdf.pdf\shell\open"; ValueType: string; ValueName: ""; ValueData: "Open with jpdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\jpdf.pdf\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Flags: uninsdeletekey

; ---- Windows Default apps registration (Settings > Default apps) ----
Root: HKCU; Subkey: "Software\jpdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\jpdf\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "jpdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\jpdf\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Fast, lightweight PDF reader for books and documents"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\jpdf\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\{#AppExe},0"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\jpdf\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "jpdf.pdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\jpdf\Capabilities\MIMEAssociations"; ValueType: string; ValueName: "application/pdf"; ValueData: "jpdf.pdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "jpdf"; ValueData: "Software\jpdf\Capabilities"; Flags: uninsdeletevalue

; ---- "Open with" candidates for .pdf (never touches the user's existing choice) ----
Root: HKCU; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: string; ValueName: "jpdf.pdf"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "jpdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe"; ValueType: string; ValueName: "ApplicationCompany"; ValueData: "jpdf"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExe},0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe\shell\open"; ValueType: string; ValueName: ""; ValueData: "Open with jpdf"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\jpdf.exe\SupportedTypes"; ValueType: string; ValueName: ".pdf"; ValueData: ""; Flags: uninsdeletekey

[Run]
; Checked by default on the Finish page. Opens Windows Default apps for jpdf so
; the user only has to confirm (Windows blocks silent default-app changes).
Filename: "{app}\{#AppExe}"; Parameters: "--default-apps"; Description: "Set jpdf as the default PDF app (opens Windows Default apps)"; Flags: postinstall nowait skipifsilent
Filename: "{app}\{#AppExe}"; Description: "Launch jpdf"; Flags: postinstall nowait skipifsilent unchecked

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  // Ask before removing the app data (settings, reading positions, highlights,
  // notes, AI credentials); keep it by default. The Documents\jpdf\Library
  // folder is never deleted by the uninstaller.
  // Silent uninstalls (`/VERYSILENT`) never prompt and always keep the data.
  if (CurUninstallStep = usUninstall) and (not UninstallSilent) then
  begin
    DataDir := ExpandConstant('{userappdata}\jpdf');
    if DirExists(DataDir) then
    begin
      if MsgBox('Also delete your jpdf app data (settings, reading positions, highlights, notes and AI credentials)?' + #13#10 +
                'Choose No to keep it for a later install. Your Documents\jpdf\Library folder is not removed.' + #13#10#13#10 + DataDir,
                mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(DataDir, True, True, True);
    end;
  end;
end;
