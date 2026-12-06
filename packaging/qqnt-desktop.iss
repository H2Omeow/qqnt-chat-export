; Inno Setup script for the QQNT Chat Exporter desktop GUI.
; Values are supplied by CI:
;   ISCC /DMyAppVersion=0.6.1 /DArch=x86_64 packaging/qqnt-desktop.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.0.0"
#endif
#ifndef Arch
  #define Arch "x86_64"
#endif

#define MyAppName "QQNT Chat Exporter"
#define MyAppExe "qqnt-desktop.exe"
#define MyAppSrc "..\desktop\target\release\qqnt-desktop.exe"

[Setup]
AppId={{8C5D2D6D-3B6D-4B9E-9A2B-5E0B1F7B3C10}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=H2Omeow
AppPublisherURL=https://github.com/H2Omeow/qqnt-chat-export
DefaultDirName={localappdata}\Programs\QQNT Chat Exporter
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\artifacts_win
OutputBaseFilename=qqnt-desktop-{#MyAppVersion}-windows-{#Arch}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Files]
Source: "{#MyAppSrc}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务:"
