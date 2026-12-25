; Setup of Temp Monitor. Build the programs and the notices first, see .github/workflows/release.yml.

#define Programs "..\target\release"
#define Version GetStringFileInfo(Programs + "\temp-monitor.exe", "ProductVersion")
#define Page "https://github.com/timonkoerver-hub/temp-monitor"

[Setup]
AppId={{6B0E5B3C-0D0B-4C0C-9C57-5C1B2D4E8A31}
AppName=Temp Monitor
AppVersion={#Version}
AppVerName=Temp Monitor {#Version}
AppPublisher=timonkoerver-hub
AppPublisherURL={#Page}
AppSupportURL={#Page}/issues
AppUpdatesURL={#Page}/releases
VersionInfoVersion={#Version}
; The task for the start with Windows has administrator rights. It must only point to a file
; that nobody can replace without them, so the folder is fixed.
DefaultDirName={autopf}\TempMonitor
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; Whether the app starts with Windows can be changed in the app as well, so the choice of the
; last setup says nothing.
UsePreviousTasks=no
CloseApplications=force
RestartApplications=no
WizardStyle=modern dynamic
SetupIconFile=setup.ico
UninstallDisplayIcon={app}\temp-monitor.exe
UninstallDisplayName=Temp Monitor
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Programs}
OutputBaseFilename=TempMonitor-Setup-{#Version}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
en.Autostart=Start with Windows, without a prompt
de.Autostart=Mit Windows starten, ohne Abfrage
es.Autostart=Iniciar con Windows, sin preguntar
ja.Autostart=Windows と同時に起動 (確認なし)
en.GetDriver=Open pawnio.eu (free driver, needed for the sensors of CPU and mainboard)
de.GetDriver=pawnio.eu öffnen (kostenloser Treiber, nötig für CPU- und Mainboard-Sensoren)
es.GetDriver=Abrir pawnio.eu (controlador gratuito, necesario para los sensores de CPU y placa base)
ja.GetDriver=pawnio.eu を開く (無料ドライバー、CPU とマザーボードのセンサーに必要)

; Only offered as long as the app does not start with Windows. An update never turns it off.
[Tasks]
Name: "autostart"; Description: "{cm:Autostart}"; Flags: unchecked; Check: not HasAutostart

[Files]
Source: "{#Programs}\temp-monitor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\temp-monitor-stress.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Temp Monitor"; Filename: "{app}\temp-monitor.exe"

[Run]
Filename: "{app}\temp-monitor.exe"; Parameters: "--enable-autostart"; Tasks: autostart
Filename: "https://pawnio.eu"; Description: "{cm:GetDriver}"; Flags: postinstall shellexec skipifsilent; Check: not HasDriver
; Setup already has the rights, so no second prompt.
Filename: "{app}\temp-monitor.exe"; Description: "{cm:LaunchProgram,Temp Monitor}"; Flags: postinstall nowait skipifsilent runascurrentuser

[UninstallRun]
Filename: "{app}\temp-monitor.exe"; Parameters: "--quit"; RunOnceId: "Quit"
Filename: "{app}\temp-monitor.exe"; Parameters: "--disable-autostart"; RunOnceId: "Autostart"

[Code]
function HasDriver: Boolean;
begin
  Result := FileExists(ExpandConstant('{autopf}\PawnIO\PawnIOLib.dll'));
end;

function HasAutostart: Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{sys}\schtasks.exe'), '/Query /TN TempMonitor', '', SW_HIDE,
    ewWaitUntilTerminated, Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Installed, Version: String;
  Code: Integer;
begin
  Result := '';
  Installed := ExpandConstant('{autopf}\TempMonitor\temp-monitor.exe');
  { Lets the running app end by itself. The versions before 0.9.0 have no version number and
    do not know the parameter, Setup closes them later. }
  if GetVersionNumbersString(Installed, Version) then
    Exec(Installed, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
