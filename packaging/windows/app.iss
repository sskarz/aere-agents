; Changed for Aere Agents.
; Per-user Windows installer (Inno Setup 6), built by
; packaging/windows/package.ps1:
;   iscc /DAppName=... /DAppVersion=... /DSourceDir=... /DOutputDir=...
;        /DOutputBaseFilename=... /DExeName=... /DDaemonName=... /DDataDir=...
;        /DIconFile=... /DHomepage=... /DSupportURL=... app.iss
; No administrator rights, nothing outside the user's profile. Chats, settings
; and projects are left alone on uninstall; downloaded browser and agent
; programs (private\chrome and agents) are removed.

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
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\{#ExeName}.exe
LicenseFile=..\..\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#ExeName}.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#ExeName}.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\{#ExeName}.exe"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{userprofile}\{#DataDir}\private\chrome"
Type: filesandordirs; Name: "{userprofile}\{#DataDir}\agents"

[Code]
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
