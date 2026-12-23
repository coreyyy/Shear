; Shear Windows 11 per-user installer (Inno Setup 6.6+)
; Installs non-elevated under %LocalAppData%\Shear to stay fully compatible with
; Windows 11 25H2/26H2 Administrator Protection and interactive Sparse Package registration.

#define MyAppName "Shear"
#define MyAppVersion "0.1.4"
#define MyAppPublisher "Shear Contributors"
#define MyAppExeName "shear.exe"
#ifndef StageDir
  #define StageDir "..\dist\Shear-x64"
#endif

[Setup]
AppId={{D4E8A72B-3F61-4C94-9A15-8C62E5F3B904}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
SetupIconFile=..\crates\app\assets\shear.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
OutputBaseFilename=Shear-Setup-x64

[Tasks]
Name: "explorer_verb"; Description: "Add 'Open with Shear' to Windows Explorer context menu"; GroupDescription: "Windows integration:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "{#StageDir}\shear.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\shear_shell_ext.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\bin\*.dll"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#StageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\CODE_SIGNING_POLICY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\sparse-pkg\AppxManifest.xml"; DestDir: "{app}\sparse-pkg"; Flags: ignoreversion
Source: "{#StageDir}\sparse-pkg\Assets\*.png"; DestDir: "{app}\sparse-pkg\Assets"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
; Open With registration (HKCU, zero UAC required)
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\shell\open\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".mp4"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".mkv"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".mov"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".ts"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".m2ts"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".webm"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".avi"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".m4v"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".mp3"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".flac"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".wav"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".m4a"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\Applications\shear.exe\SupportedTypes"; ValueType: string; ValueName: ".opus"; ValueData: ""

; Classic HKCU Explorer verbs for unsigned builds (top-level Win11 menu ships with signed Sparse Package)
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp4\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp4\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp4\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mkv\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mkv\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mkv\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mov\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mov\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mov\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ts\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ts\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ts\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m2ts\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m2ts\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m2ts\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.webm\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.webm\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.webm\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.avi\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.avi\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.avi\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4v\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4v\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4v\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp3\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp3\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.mp3\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.flac\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.flac\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.flac\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wav\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wav\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wav\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4a\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4a\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.m4a\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.opus\shell\Shear"; ValueType: string; ValueData: "Open with Shear"; Tasks: explorer_verb; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.opus\shell\Shear"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: explorer_verb
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.opus\shell\Shear\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: explorer_verb

[UninstallDelete]
Type: files; Name: "{app}\prefs.json"
Type: files; Name: "{app}\recent_files.json"
Type: files; Name: "{app}\session.log"
Type: files; Name: "{app}\last-crash.log"
Type: files; Name: "{app}\staging-journal.tsv"
Type: files; Name: "{app}\shear-diagnostics-*.txt"
Type: dirifempty; Name: "{app}"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent
