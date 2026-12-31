const
  MatrixKeyPath = '{#MatrixKey}';
  CommandKey = '{#MatrixKey}\shell\open\command';

// The program that opens `matrix:` links as long as nobody has chosen one. Empty without any.
function MatrixLinksCommand: String;
var
  Command: String;
begin
  Result := '';
  if RegQueryStringValue(HKEY_AUTO, CommandKey, '', Command) then
    Result := Command;
end;

function IsOurCommand(Command: String): Boolean;
var
  Stop: Integer;
begin
  Result := False;
  // Only accept a complete executable token. Never search the arguments.
  if Copy(Command, 1, 1) = '"' then
  begin
    Delete(Command, 1, 1);
    Stop := Pos('"', Command);
    if Stop = 0 then Exit;
    if (Stop < Length(Command)) and (Command[Stop + 1] <> ' ') and
       (Command[Stop + 1] <> #9) then Exit;
  end
  else
  begin
    Stop := 1;
    while (Stop <= Length(Command)) and (Command[Stop] <> ' ') and
          (Command[Stop] <> #9) do
      Stop := Stop + 1;
  end;
  Result := CompareText(Copy(Command, 1, Stop - 1),
    ExpandConstant('{app}\{#MyAppExeName}')) = 0;
end;

function MatrixLinksAreFree: Boolean;
var
  Command: String;
begin
  Command := MatrixLinksCommand;
  Result := (Command = '') or IsOurCommand(Command);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Protocol: String;
begin
  // Another client may have taken the links since.
  if CurUninstallStep <> usUninstall then Exit;
  if not IsOurCommand(MatrixLinksCommand) then Exit;
  if not RegDeleteValue(HKEY_AUTO, CommandKey, '') then Exit;
  if RegQueryStringValue(HKEY_AUTO, MatrixKeyPath, 'URL Protocol', Protocol) and
     (Protocol = '') then
    RegDeleteValue(HKEY_AUTO, MatrixKeyPath, 'URL Protocol');
  RegDeleteKeyIfEmpty(HKEY_AUTO, CommandKey);
  RegDeleteKeyIfEmpty(HKEY_AUTO, MatrixKeyPath + '\shell\open');
  RegDeleteKeyIfEmpty(HKEY_AUTO, MatrixKeyPath + '\shell');
  RegDeleteKeyIfEmpty(HKEY_AUTO, MatrixKeyPath);
end;
