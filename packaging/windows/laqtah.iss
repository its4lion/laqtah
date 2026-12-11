; Inno Setup 6 script for the Laqtah Windows package.
;
; Build the staged directory first:
;   pwsh -File scripts/windows/package.ps1 -FfmpegDir C:\deps\ffmpeg
; then compile this file with ISCC, or let package.ps1 do it.
;
; The package installs per-user (no admin), ships the pinned FFmpeg sidecars and the VC++
; runtime next to the binary, and creates the Start Menu shortcut that carries the
; "Laqtah" AppUserModelID. The library in Videos is never touched by install or uninstall.

#define AppName "Laqtah"
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#define AppPublisher "Laqtah"
#define AppExe "laqtah.exe"
#define StageDir "..\..\target\packaging\windows\stage"

[Setup]
AppId={{6E1B7F0A-6C1D-4A57-9B2E-2F5C8D3A7B41}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\Laqtah
DefaultGroupName=Laqtah
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\target\packaging\windows\output
OutputBaseFilename=Laqtah-{#AppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\{#AppExe}
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
CloseApplications=yes
RestartApplications=no
SetupLogging=yes

[Files]
Source: "{#StageDir}\laqtah.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\ffprobe.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#StageDir}\models\*"; DestDir: "{app}\models"; Flags: ignoreversion recursesubdirs skipifsourcedoesntexist
Source: "{#StageDir}\SHA256SUMS.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Icons]
Name: "{autoprograms}\Laqtah"; Filename: "{app}\{#AppExe}"; AppUserModelID: "Laqtah"; Comment: "Laqtah game clipper"
Name: "{autodesktop}\Laqtah"; Filename: "{app}\{#AppExe}"; AppUserModelID: "Laqtah"; Comment: "Laqtah game clipper"; Tasks: desktopicon

; Autostart is opt-in from the app. Uninstall removes the Run value (if present) and the Start
; Menu shortcut that carries the toast AUMID; the user's library is never touched.
[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Laqtah"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "Launch Laqtah"; Flags: nowait postinstall skipifsilent
