; Built by GitHub: ISCC /DVersion=1.2.3 installer\mapsmith.iss
[Setup]
AppId={{7C0C2B0E-3F0B-4D0A-9C53-5B1C7A5E2D41}
AppName=Mapsmith
AppVersion={#Version}
AppPublisher=Mapsmith
AppPublisherURL=https://github.com/Just-Cole/mapsmith
; Per-user, so the app can update itself without administrator rights.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Mapsmith
DisableProgramGroupPage=yes
DisableDirPage=yes
ArchitecturesAllowed=x64compatible
SetupIconFile=mapsmith.ico
UninstallDisplayName=Mapsmith
UninstallDisplayIcon={app}\Mapsmith.exe
OutputDir=..\release
OutputBaseFilename=Mapsmith-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: desktop; Description: "Add a desktop shortcut"

[Files]
Source: ..\release\Mapsmith.exe; DestDir: {app}; Flags: ignoreversion

[Icons]
Name: {autoprograms}\Mapsmith; Filename: {app}\Mapsmith.exe
Name: {autodesktop}\Mapsmith; Filename: {app}\Mapsmith.exe; Tasks: desktop

[Run]
Filename: {app}\Mapsmith.exe; Description: "Open Mapsmith"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: {app}\Mapsmith.exe.old
Type: files; Name: {app}\Mapsmith.exe.new
