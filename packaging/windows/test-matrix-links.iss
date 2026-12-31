; Run the install check and uninstall callback against a private HKCU key.
#define MatrixKey "Software\DiddyMatrixLinksTest"
#define MyAppExeName "diddy.exe"

[Setup]
AppName=Diddy Matrix links test
AppVersion=1
DefaultDirName={tmp}\Diddy Test
PrivilegesRequired=lowest
Uninstallable=no
OutputBaseFilename=test-matrix-links

[Code]
#include "matrix-links.iss"

function GetCustomSetupExitCode: Integer;
var
  Exe, Ours, Other, Value: String;
begin
  Result := 1;
  if RegKeyExists(HKEY_AUTO, MatrixKeyPath) then Exit;
  Exe := ExpandConstant('{app}\{#MyAppExeName}');
  Ours := '"' + Uppercase(Exe) + '" "%1"';
  Other := '"C:\Other Client\client.exe" "' + Exe + '" "%1"';
  if not IsOurCommand(Ours) then Exit;
  if IsOurCommand('"' + Exe + '.bak" "%1"') then Exit;
  if IsOurCommand('"' + Exe + '"extra') then Exit;
  if IsOurCommand('"' + Exe) then Exit;
  try
    Result := 2;
    if not RegWriteStringValue(HKEY_AUTO, MatrixKeyPath, 'URL Protocol', '') then Exit;
    if not RegWriteStringValue(HKEY_AUTO, CommandKey, '', Ours) then Exit;
    if not MatrixLinksAreFree then Exit;

    Result := 3;
    if not RegWriteStringValue(HKEY_AUTO, CommandKey, '', Other) then Exit;
    if MatrixLinksAreFree then Exit;
    CurUninstallStepChanged(usUninstall);
    if MatrixLinksCommand <> Other then Exit;
    if not RegValueExists(HKEY_AUTO, MatrixKeyPath, 'URL Protocol') then Exit;

    Result := 4;
    if not RegWriteStringValue(HKEY_AUTO, CommandKey, '', Ours) then Exit;
    if not RegWriteStringValue(HKEY_AUTO, CommandKey, 'extra', 'keep') then Exit;
    if not RegWriteStringValue(HKEY_AUTO, MatrixKeyPath + '\other', '', 'keep') then Exit;
    CurUninstallStepChanged(usUninstall);
    if RegValueExists(HKEY_AUTO, CommandKey, '') then Exit;
    if RegValueExists(HKEY_AUTO, MatrixKeyPath, 'URL Protocol') then Exit;
    if not RegQueryStringValue(HKEY_AUTO, CommandKey, 'extra', Value) then Exit;
    if Value <> 'keep' then Exit;
    if not RegKeyExists(HKEY_AUTO, MatrixKeyPath + '\other') then Exit;
    Result := 0;
  finally
    RegDeleteKeyIncludingSubkeys(HKEY_AUTO, MatrixKeyPath);
  end;
end;
