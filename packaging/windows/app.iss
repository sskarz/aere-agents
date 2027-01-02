; Changed for Aere Agents.
; Per-user 1-click Windows installer (Inno Setup 6, A · Cue Installer), built
; by packaging/windows/package.ps1:
;   iscc /DAppName=... /DAppVersion=... /DSourceDir=... /DOutputDir=...
;        /DOutputBaseFilename=... /DExeName=... /DDaemonName=... /DDataDir=...
;        /DIconFile=... /DHomepage=... /DSupportURL=... app.iss
; No administrator rights, nothing outside the user's profile. Licences ship
; inside {app} (LICENSE, LICENSE-APACHE, THIRD_PARTY_NOTICES.md). Chats,
; settings and projects are left alone on uninstall; downloaded browser and
; agent programs (private\chrome and agents) are removed.

#ifndef AppName
  #error Pass /DAppName=... (use packaging\windows\package.ps1)
#endif
#ifndef AppVersion
  #error Pass /DAppVersion=... (use packaging\windows\package.ps1)
#endif
#ifndef SourceDir
  #error Pass /DSourceDir=... (use packaging\windows\package.ps1)
#endif
#ifndef OutputDir
  #error Pass /DOutputDir=... (use packaging\windows\package.ps1)
#endif
#ifndef OutputBaseFilename
  #error Pass /DOutputBaseFilename=... (use packaging\windows\package.ps1)
#endif
#ifndef ExeName
  #error Pass /DExeName=... (use packaging\windows\package.ps1)
#endif
#ifndef DaemonName
  #error Pass /DDaemonName=... (use packaging\windows\package.ps1)
#endif
#ifndef DataDir
  #error Pass /DDataDir=... (use packaging\windows\package.ps1)
#endif
#ifndef IconFile
  #error Pass /DIconFile=... (use packaging\windows\package.ps1)
#endif
#ifndef Homepage
  #error Pass /DHomepage=... (use packaging\windows\package.ps1)
#endif
#ifndef SupportURL
  #error Pass /DSupportURL=... (use packaging\windows\package.ps1)
#endif

[Setup]
AppId={{FF99D825-B65F-469A-92D3-941F8A683BC5}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
AppPublisherURL={#Homepage}
AppSupportURL={#SupportURL}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableWelcomePage=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
ShowLanguageDialog=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\{#ExeName}.exe
WizardStyle=modern
WizardImageFile=assets\wizard-cue-100.bmp,assets\wizard-cue-150.bmp,assets\wizard-cue-200.bmp
WizardSmallImageFile=assets\wizard-small-100.bmp,assets\wizard-small-150.bmp,assets\wizard-small-200.bmp
WizardImageStretch=no
Compression=lzma2/max
SolidCompression=yes
CloseApplications=force
RestartApplications=no

[Messages]
WelcomeLabel1=Install [name]
WelcomeLabel2=Installs for your account — no admin prompt.
FinishedHeadingLabel=[name] is ready
FinishedLabelNoIcons=Everything is in place.
FinishedLabel=Everything is in place.

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#ExeName}.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#ExeName}.exe"; Check: ShouldCreateDesktopIcon

[Run]
Filename: "{app}\{#ExeName}.exe"; Description: "Open {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{userprofile}\{#DataDir}\private\chrome"
Type: filesandordirs; Name: "{userprofile}\{#DataDir}\agents"

[Code]
var
  DesktopCheck: TNewCheckBox;

procedure InitializeWizard();
begin
  DesktopCheck := TNewCheckBox.Create(WizardForm);
  DesktopCheck.Parent := WizardForm.WelcomePage;
  DesktopCheck.Caption := 'Desktop shortcut';
  DesktopCheck.Left := WizardForm.WelcomeLabel2.Left;
  DesktopCheck.Top := WizardForm.WelcomeLabel2.Top + ScaleY(44);
  DesktopCheck.Width := WizardForm.WelcomeLabel2.Width;
  DesktopCheck.Height := ScaleY(20);
  DesktopCheck.Checked := False;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpWelcome then
    WizardForm.NextButton.Caption := 'Install'
  else if CurPageID = wpFinished then
    WizardForm.NextButton.Caption := 'Finish';
end;

function ShouldCreateDesktopIcon(): Boolean;
begin
  if Assigned(DesktopCheck) then
    Result := DesktopCheck.Checked
  else
    Result := False;
end;

// The daemon keeps running after the app's windows close, and holds its
// files open: stop it (and the agents it runs) before files are replaced
// or removed.
procedure StopDaemon();
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#DaemonName}.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopDaemon();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopDaemon();
end;
