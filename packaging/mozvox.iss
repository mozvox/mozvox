; Builds the installer: iscc packaging\mozvox.iss /DAppVersion=1.1.1
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{8F3A5C1E-6B7D-4E2A-9C41-2D5E7A0B9F13}
AppName=mozvox
AppVersion={#AppVersion}
AppPublisher=mozvox
AppPublisherURL=https://github.com/mozvox
DefaultDirName={autopf}\mozvox
DefaultGroupName=mozvox
DisableProgramGroupPage=yes
; For the current user only: no administrator rights needed.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\assets\mozvox.ico
UninstallDisplayIcon={app}\mozvox.exe
OutputDir=..\dist
OutputBaseFilename=mozvox-windows-amd64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked

[Files]
Source: "..\target\release\mozvox.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The id ties the toasts (notifications) to this shortcut.
Name: "{autoprograms}\mozvox"; Filename: "{app}\mozvox.exe"; AppUserModelID: "mozvox"
Name: "{autodesktop}\mozvox"; Filename: "{app}\mozvox.exe"; AppUserModelID: "mozvox"; Tasks: desktopicon

[Registry]
; "Open with" lists mozvox for these files. It never becomes the default player by itself.
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "mozvox"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\shell\open\command"; ValueType: string; ValueData: """{app}\mozvox.exe"" ""%1"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mp3"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mp2"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mp1"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mpa"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".aac"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".adts"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".m4a"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".m4b"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".m4r"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mp4"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mov"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".flac"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".ogg"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".oga"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".ogx"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".wav"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".wave"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".aif"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".aiff"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".aifc"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".caf"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mka"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".mkv"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\mozvox.exe\SupportedTypes"; ValueType: string; ValueName: ".webm"; ValueData: ""

; "Play with mozvox" in the menu of a folder.
Root: HKCU; Subkey: "Software\Classes\Directory\shell\mozvox"; ValueType: string; ValueData: "Play with mozvox"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\mozvox"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\mozvox.exe"""
Root: HKCU; Subkey: "Software\Classes\Directory\shell\mozvox\command"; ValueType: string; ValueData: """{app}\mozvox.exe"" ""%1"""

[Run]
Filename: "{app}\mozvox.exe"; Description: "Start mozvox"; Flags: nowait postinstall skipifsilent
