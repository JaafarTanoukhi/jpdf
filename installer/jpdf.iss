; jpdf Windows installer (Inno Setup 6.3+).
;
; Per-user install only:
;   files      %LOCALAPPDATA%\Programs\jpdf
;   shortcuts  Start Menu (plus optional Desktop task, unchecked by default)
;   registry   HKCU only (no admin prompt / UAC)
;   uninstall  Settings > Apps > Installed apps (or the Start Menu's right-click
;              Uninstall); a dialog offers two checkboxes: delete app data is
;              checked by default and delete Library folder is unchecked by
;              default (silent uninstalls delete neither).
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
var
  RemoveAppData: Boolean;
  RemoveLibraryFolder: Boolean;
  LibraryFolderToDelete: String;

function ReadLibraryFolder(const MarkerPath, DefaultPath: String): String;
var
  Lines: TArrayOfString;
  Value: String;
begin
  Result := DefaultPath;
  if LoadStringsFromFile(MarkerPath, Lines) and (GetArrayLength(Lines) > 0) then
  begin
    Value := Trim(Lines[0]);
    if Length(Value) >= 2 then
      if (Copy(Value, 1, 1) = '"') and (Copy(Value, Length(Value), 1) = '"') then
        Value := Copy(Value, 2, Length(Value) - 2);
    if Length(Value) > 3 then
      Result := Value;
  end;
end;

function NormalizePath(const Value: String): String;
begin
  Result := Lowercase(RemoveQuotes(Trim(Value)));
  while (Length(Result) > 3) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

function IsProtectedLibraryLocation(const P: String): Boolean;
var
  Paths: TArrayOfString;
  I: Integer;
  F: String;
begin
  SetArrayLength(Paths, 15);
  Paths[0] := '{userprofile}';
  Paths[1] := '{userdocs}';
  Paths[2] := '{commondocs}';
  Paths[3] := '{userdesktop}';
  Paths[4] := '{userdownloads}';
  Paths[5] := '{userpictures}';
  Paths[6] := '{uservideos}';
  Paths[7] := '{usermusic}';
  Paths[8] := '{userappdata}';
  Paths[9] := '{localappdata}';
  Paths[10] := '{commonappdata}';
  Paths[11] := '{autopf}';
  Paths[12] := '{windir}';
  Paths[13] := '{system}';
  Paths[14] := '{userprograms}';
  for I := 0 to GetArrayLength(Paths) - 1 do
  begin
    F := NormalizePath(ExpandConstant(Paths[I]));
    if (Length(F) > 0) and ((P = F) or (Pos(P + '\', F) = 1)) then
    begin
      Result := True;
      Exit;
    end;
  end;
  Result := False;
end;

function DefaultLibraryFolder(): String;
begin
  Result := NormalizePath(ExpandConstant('{userdocs}\jpdf\Library'));
end;

function PathAttributes(const Path: String): Integer;
var
  FindRec: TFindRec;
begin
  Result := -1;
  if FindFirst(Path, FindRec) then
  begin
    Result := FindRec.Attributes;
    FindClose(FindRec);
  end;
end;

function CanSafelyDeleteLibrary(const Dir: String): Boolean;
var
  P: String;
  Attr: Integer;
begin
  Result := False;
  P := NormalizePath(Dir);
  if Length(P) <= 3 then
    exit;
  if not DirExists(Dir) then
  begin
    Result := True;
    exit;
  end;
  Attr := PathAttributes(Dir);
  if Attr < 0 then
    exit;
  if (Attr and FILE_ATTRIBUTE_REPARSE_POINT) <> 0 then
    exit;
  if IsProtectedLibraryLocation(P) then
    exit;
  Result := True;
end;

function ConfirmLibraryDeletion(const Dir: String): Boolean;
var
  Prompt: String;
begin
  Result := False;
  if not DirExists(Dir) then
  begin
    Result := True;
    exit;
  end;
  if not CanSafelyDeleteLibrary(Dir) then
  begin
    MsgBox('jpdf will not delete this folder automatically because it is a protected location or a junction:' + #13#10 +
      Dir + #13#10#13#10 +
      'Delete the Library folder manually if you no longer need it.',
      mbError, MB_OK);
    exit;
  end;
  if NormalizePath(Dir) <> DefaultLibraryFolder() then
  begin
    if FileExists(AddBackslash(Dir) + '.jpdf-library') then
      Prompt := 'Delete this custom Library folder and everything inside it?'
    else
      Prompt := 'This folder is not marked as a jpdf Library. Delete it and everything inside it?';
    if MsgBox(Prompt + #13#10 + Dir, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) <> IDYES then
      exit;
  end;
  Result := True;
end;

function InitializeUninstall(): Boolean;
var
  DataDir, MarkerPath: String;
  Form: TSetupForm;
  HeadingLabel, DataPathLabel, LibraryPathLabel, NoteLabel: TNewStaticText;
  DataCheck, LibraryCheck: TNewCheckBox;
  UninstallButton, CancelButton: TNewButton;
  W: Integer;
begin
  RemoveAppData := False;
  RemoveLibraryFolder := False;
  LibraryFolderToDelete := '';
  Result := True;
  // Silent uninstalls never prompt and always keep app data and the Library.
  if UninstallSilent then
    exit;

  DataDir := ExpandConstant('{userappdata}\jpdf');
  MarkerPath := AddBackslash(DataDir) + 'library-path.txt';
  LibraryFolderToDelete := ReadLibraryFolder(
    MarkerPath, ExpandConstant('{userdocs}\jpdf\Library'));

  #if VER >= EncodeVer(6, 6, 0)
    Form := CreateCustomForm(500, 232, False, False);
  #else
    Form := CreateCustomForm;
    Form.ClientWidth := ScaleX(500);
    Form.ClientHeight := ScaleY(232);
    Form.KeepSizeX := True;
    Form.KeepSizeY := True;
  #endif
  try
    Form.Caption := 'Uninstall jpdf';

    HeadingLabel := TNewStaticText.Create(Form);
    HeadingLabel.Parent := Form;
    HeadingLabel.Left := ScaleX(16);
    HeadingLabel.Top := ScaleY(16);
    HeadingLabel.Width := ScaleX(460);
    HeadingLabel.Caption := 'Choose what to remove along with jpdf.';

    DataCheck := TNewCheckBox.Create(Form);
    DataCheck.Parent := Form;
    DataCheck.Left := ScaleX(16);
    DataCheck.Top := ScaleY(50);
    DataCheck.Width := ScaleX(460);
    DataCheck.Height := ScaleY(20);
    DataCheck.Caption :=
      'Delete app data (settings, reading positions, highlights, notes and AI credentials)';
    DataCheck.Checked := True;

    DataPathLabel := TNewStaticText.Create(Form);
    DataPathLabel.Parent := Form;
    DataPathLabel.Left := ScaleX(34);
    DataPathLabel.Top := ScaleY(72);
    DataPathLabel.Width := ScaleX(440);
    DataPathLabel.Caption := DataDir;

    LibraryCheck := TNewCheckBox.Create(Form);
    LibraryCheck.Parent := Form;
    LibraryCheck.Left := ScaleX(16);
    LibraryCheck.Top := ScaleY(104);
    LibraryCheck.Width := ScaleX(460);
    LibraryCheck.Height := ScaleY(20);
    LibraryCheck.Caption := 'Delete Library folder';
    LibraryCheck.Checked := False;

    LibraryPathLabel := TNewStaticText.Create(Form);
    LibraryPathLabel.Parent := Form;
    LibraryPathLabel.Left := ScaleX(34);
    LibraryPathLabel.Top := ScaleY(126);
    LibraryPathLabel.Width := ScaleX(440);
    LibraryPathLabel.Caption := LibraryFolderToDelete;

    NoteLabel := TNewStaticText.Create(Form);
    NoteLabel.Parent := Form;
    NoteLabel.Left := ScaleX(16);
    NoteLabel.Top := ScaleY(156);
    NoteLabel.Width := ScaleX(460);
    NoteLabel.Caption := 'PDF files outside these folders are not touched.';

    UninstallButton := TNewButton.Create(Form);
    UninstallButton.Parent := Form;
    UninstallButton.Caption := 'Uninstall';
    UninstallButton.Top := Form.ClientHeight - ScaleY(23 + 12);
    UninstallButton.Height := ScaleY(23);
    UninstallButton.ModalResult := mrOk;
    UninstallButton.Default := True;

    CancelButton := TNewButton.Create(Form);
    CancelButton.Parent := Form;
    CancelButton.Caption := 'Cancel';
    CancelButton.Top := UninstallButton.Top;
    CancelButton.Height := ScaleY(23);
    CancelButton.ModalResult := mrCancel;
    CancelButton.Cancel := True;

    W := Form.CalculateButtonWidth([UninstallButton.Caption, CancelButton.Caption]);
    UninstallButton.Width := W;
    UninstallButton.Left := Form.ClientWidth - W * 2 - ScaleX(16) - ScaleX(8);
    CancelButton.Width := W;
    CancelButton.Left := Form.ClientWidth - W - ScaleX(16);

    if Form.ShowModal() = mrOk then
    begin
      RemoveAppData := DataCheck.Checked;
      RemoveLibraryFolder := LibraryCheck.Checked;
      if RemoveLibraryFolder and (not ConfirmLibraryDeletion(LibraryFolderToDelete)) then
        RemoveLibraryFolder := False;
    end
    else
      Result := False;
  finally
    Form.Free();
  end;
end;

// Delete a tree without following junctions or directory symlinks. A link is
// removed as a link and its target is left untouched. Keep (when non-empty) is
// preserved together with everything inside it.
procedure DeleteTreeExcept(const Dir, Keep: String);
var
  FindRec: TFindRec;
  Full, NormFull: String;
  Attr: Integer;
begin
  if FindFirst(AddBackslash(Dir) + '*', FindRec) then
  begin
    try
      repeat
        if (FindRec.Name <> '.') and (FindRec.Name <> '..') then
        begin
          Full := AddBackslash(Dir) + FindRec.Name;
          NormFull := NormalizePath(Full);
          Attr := FindRec.Attributes;
          if (Keep = '') or ((NormFull <> Keep) and (Pos(Keep + '\', NormFull) <> 1)) then
          begin
            if (Attr and FILE_ATTRIBUTE_DIRECTORY) <> 0 then
            begin
              if (Attr and FILE_ATTRIBUTE_REPARSE_POINT) <> 0 then
                RemoveDir(Full)
              else
              begin
                DeleteTreeExcept(Full, Keep);
                RemoveDir(Full);
              end;
            end
            else if (Attr and FILE_ATTRIBUTE_REPARSE_POINT) <> 0 then
              DeleteFile(Full)
            else
              DeleteFile(Full);
          end;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

procedure DeleteAppDataSafely(const DataDir, KeepLibrary: String);
var
  Parent, Keep: String;
begin
  Parent := NormalizePath(DataDir);
  Keep := NormalizePath(KeepLibrary);
  // A Library equal to app data wins over app-data deletion. Otherwise the
  // entire Library subtree is preserved, even when nested inside app data.
  if Parent <> Keep then
  begin
    DeleteTreeExcept(DataDir, Keep);
    RemoveDir(DataDir);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // Silent uninstalls skip InitializeUninstall's dialog, leaving both flags
  // false, so they never delete app data or the Library folder.
  if CurUninstallStep = usUninstall then
  begin
    if RemoveAppData then
      DeleteAppDataSafely(ExpandConstant('{userappdata}\jpdf'), LibraryFolderToDelete);
    if RemoveLibraryFolder and (Length(LibraryFolderToDelete) > 3) then
    begin
      DeleteTreeExcept(LibraryFolderToDelete, '');
      RemoveDir(LibraryFolderToDelete);
    end;
  end;
end;
