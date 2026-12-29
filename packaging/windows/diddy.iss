; Inno Setup script for the Diddy installer.
; Build with: ISCC.exe /DAppVersion=<version> [/DAppNumericVersion=<x.y.z>] packaging\windows\diddy.iss
; CI runs it in .github/workflows/release-windows.yml. It installs THIRD_PARTY_NOTICES.md from
; the repository root next to the license: write it first with `cargo xtask notices`.
;
; Per-user by default (no admin rights, installs under %LocalAppData%\Programs).
; The installer dialog offers "Install for all users", which asks for admin
; rights and installs under Program Files.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
; VersionInfoVersion needs four numbers; pre-release builds (nightlies) pass the
; version without its suffix here and keep the full one in AppVersion.
#ifndef AppNumericVersion
  #define AppNumericVersion AppVersion
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\diddy.exe"
#endif

#define MyAppName "Diddy"
#define MyAppExeName "diddy.exe"
; Must match app.diddy.Diddy (the Linux desktop ID and macOS bundle ID). Windows
; uses it to group notifications under the Start menu shortcut.
#define MyAppUserModelId "app.diddy.Diddy"
; What Windows calls the links that Diddy opens.
#define MyLinkId "app.diddy.Diddy.matrix"

[Setup]
; Fixed forever: Windows identifies an installed app by this GUID, so changing it
; would leave a second copy installed on upgrade.
AppId={{8FDF5D08-7F23-46DB-A185-5E9D9B5F667E}
AppName={#MyAppName}
AppVersion={#AppVersion}
AppVerName={#MyAppName} {#AppVersion}
AppPublisher=DiddyDevs
AppPublisherURL=https://github.com/DiddyDevs/diddy
AppSupportURL=https://github.com/DiddyDevs/diddy/issues
VersionInfoVersion={#AppNumericVersion}
VersionInfoProductName={#MyAppName}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
#ifndef AppArch
  #define AppArch "x64"
#endif
#if AppArch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
CloseApplications=yes
UninstallDisplayName={#MyAppName}
UninstallDisplayIcon={app}\{#MyAppExeName}
SetupIconFile=diddy.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=Diddy-{#AppVersion}-windows-{#AppArch}-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; As .txt: Windows has no application for .md or for files without an extension.
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; DestName: "THIRD_PARTY_NOTICES.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "{#MyAppUserModelId}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; AppUserModelID: "{#MyAppUserModelId}"; Tasks: desktopicon
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"

; `matrix:` links open in Diddy. The settings of Windows ("Default apps") offer it for them next to
; other clients through the capabilities.
[Registry]
Root: HKA; Subkey: "Software\Classes\{#MyLinkId}"; ValueType: string; ValueName: ""; ValueData: "{#MyAppName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\{#MyLinkId}"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\{#MyLinkId}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"
Root: HKA; Subkey: "Software\Classes\{#MyLinkId}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""
Root: HKA; Subkey: "Software\{#MyAppName}"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\{#MyAppName}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\{#MyAppName}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Chat, call and share your screen on Matrix"
Root: HKA; Subkey: "Software\{#MyAppName}\Capabilities\URLAssociations"; ValueType: string; ValueName: "matrix"; ValueData: "{#MyLinkId}"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#MyAppName}"; ValueData: "Software\{#MyAppName}\Capabilities"; Flags: uninsdeletevalue
; Who opens them as long as nobody has chosen. Another client that is there already keeps them.
Root: HKA; Subkey: "Software\Classes\matrix"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Check: MatrixLinksAreFree
Root: HKA; Subkey: "Software\Classes\matrix\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Check: MatrixLinksAreFree

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#MyAppName}}"; Flags: nowait postinstall skipifsilent

[Code]
// The program that opens `matrix:` links as long as nobody has chosen one. Empty without any.
function MatrixLinksCommand: String;
var
  Command: String;
begin
  Result := '';
  if RegQueryStringValue(HKEY_AUTO, 'Software\Classes\matrix\shell\open\command', '', Command) then
    Result := Command;
end;

function IsOurCommand(Command: String): Boolean;
begin
  Result := Pos(Lowercase(ExpandConstant('{app}\{#MyAppExeName}')), Lowercase(Command)) > 0;
end;

function MatrixLinksAreFree: Boolean;
begin
  Result := (MatrixLinksCommand = '') or IsOurCommand(MatrixLinksCommand);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // Another client may have taken the links since.
  if (CurUninstallStep = usUninstall) and IsOurCommand(MatrixLinksCommand) then
    RegDeleteKeyIncludingSubkeys(HKEY_AUTO, 'Software\Classes\matrix');
end;
