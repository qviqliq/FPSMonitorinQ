; Установщик для Inno Setup 6. Сборка:
;   ISCC.exe /DExe="путь\к\fps-monitor.exe" /O"куда\положить" installer.iss

#ifndef Exe
  #define Exe "target\release\fps-monitor.exe"
#endif
#define Version "0.4.1"
#define AppExe "FPS Monitor.exe"
#define Page "https://github.com/qviqliq/fps-monitor"

[Setup]
AppId={{7C0D5B1E-52E3-4B0C-9B1F-2F6A7E0C94D3}
AppName=FPS Монитор
AppVersion={#Version}
AppVerName=FPS Монитор {#Version}
AppPublisher=qviqliq
AppPublisherURL={#Page}
AppUpdatesURL={#Page}/releases
VersionInfoVersion={#Version}
DefaultDirName={autopf}\FPS Monitor
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
OutputBaseFilename=FPS-Monitor-Setup
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName=FPS Монитор
WizardStyle=modern dynamic
; Программу закрываем сами, см. CloseMonitor.
CloseApplications=no

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktop"; Description: "На рабочем столе"; GroupDescription: "Создать ярлыки:"
Name: "startmenu"; Description: "В меню «Пуск»"; GroupDescription: "Создать ярлыки:"
Name: "autostart"; Description: "Запускать вместе с Windows (без запроса прав администратора)"; GroupDescription: "Дополнительно:"; Flags: unchecked

[InstallDelete]
; При обновлении могли снять галочку: старый ярлык остаться не должен.
Type: files; Name: "{autodesktop}\FPS Монитор.lnk"
Type: files; Name: "{autoprograms}\FPS Монитор.lnk"

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion

[Icons]
Name: "{autodesktop}\FPS Монитор"; Filename: "{app}\{#AppExe}"; Tasks: desktop
Name: "{autoprograms}\FPS Монитор"; Filename: "{app}\{#AppExe}"; Tasks: startmenu

[Run]
Filename: "{app}\{#AppExe}"; Description: "Запустить FPS Монитор"; Flags: nowait postinstall skipifsilent runascurrentuser
Filename: "https://pawnio.eu"; Description: "Открыть сайт PawnIO: этот бесплатный драйвер нужен для температуры процессора"; Flags: shellexec nowait postinstall skipifsilent unchecked; Check: NoPawnIO

[Code]
const
  WM_CLOSE = $0010;
  AUTOSTART = 'FPS Monitor';

function NoPawnIO: Boolean;
begin
  Result := not RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\PawnIO');
end;

{ Просит открытую программу выйти: занятый файл не заменить и не удалить. }
function CloseMonitor: Boolean;
var
  Window: HWND;
  Tries: Integer;
begin
  Window := FindWindowByClassName('FpsMonitorOverlay');
  if Window <> 0 then
    PostMessage(Window, WM_CLOSE, 0, 0);
  for Tries := 1 to 50 do
  begin
    if not CheckForMutexes('FpsMonitorRust') then
      Break;
    Sleep(100);
  end;
  Result := not CheckForMutexes('FpsMonitorRust');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not CloseMonitor then
    Result := 'FPS Монитор открыт и не закрывается сам. Закройте его через значок у часов и нажмите «Назад», затем «Установить».';
end;

function InitializeUninstall: Boolean;
begin
  Result := CloseMonitor;
  if not Result then
    SuppressibleMsgBox('FPS Монитор открыт. Закройте его через значок у часов и повторите удаление.', mbError, MB_OK, IDOK);
end;

function Schedule(Command: String): Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{sys}\schtasks.exe'), Command, '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

procedure RemoveAutostart;
begin
  Schedule('/Delete /F /TN "' + AUTOSTART + '"');
end;

function Xml(Text: String): String;
begin
  StringChangeEx(Text, '&', '&amp;', True);
  StringChangeEx(Text, '<', '&lt;', True);
  StringChangeEx(Text, '>', '&gt;', True);
  Result := Text;
end;

{ Программе нужны права администратора, а обычная автозагрузка таких не пускает.
  Планировщик пускает, причём без вопроса при каждом входе. }
function AddAutostart: Boolean;
var
  User, Path: String;
  Lines: TArrayOfString;
begin
  User := Xml(GetEnv('USERDOMAIN') + '\' + GetUserNameString);
  Path := ExpandConstant('{tmp}\autostart.xml');
  SetArrayLength(Lines, 14);
  Lines[0] := '<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">';
  Lines[1] := '<Triggers><LogonTrigger><UserId>' + User + '</UserId></LogonTrigger></Triggers>';
  Lines[2] := '<Principals><Principal id="Author"><UserId>' + User + '</UserId>';
  Lines[3] := '<LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>';
  Lines[4] := '<Settings>';
  Lines[5] := '<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>';
  { Иначе на батарее не запустится, а через три дня закроется. }
  Lines[6] := '<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>';
  Lines[7] := '<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>';
  Lines[8] := '<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>';
  Lines[9] := '<Priority>5</Priority>';
  Lines[10] := '</Settings>';
  Lines[11] := '<Actions Context="Author"><Exec>';
  Lines[12] := '<Command>' + Xml(ExpandConstant('{app}\{#AppExe}')) + '</Command>';
  Lines[13] := '</Exec></Actions></Task>';
  { С меткой BOM в начале планировщик файл не принимает. }
  Result := SaveStringsToUTF8FileWithoutBOM(Path, Lines, False) and Schedule('/Create /F /TN "' + AUTOSTART + '" /XML "' + Path + '"');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep <> ssPostInstall then
    Exit;
  if not WizardIsTaskSelected('autostart') then
    RemoveAutostart
  else if not AddAutostart then
    SuppressibleMsgBox('Программа установлена, но включить запуск вместе с Windows не получилось.', mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Settings: String;
begin
  if CurUninstallStep = usUninstall then
    RemoveAutostart;
  if CurUninstallStep <> usPostUninstall then
    Exit;
  Settings := ExpandConstant('{app}\FPS Monitor.ini');
  if FileExists(Settings) and
    (SuppressibleMsgBox('Удалить и ваши настройки программы?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
  begin
    DeleteFile(Settings);
    RemoveDir(ExpandConstant('{app}'));
  end;
end;
