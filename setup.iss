[Setup]
AppName=Instad
AppVersion=1.3.0
AppPublisher=Debojit Santra
AppPublisherURL=https://github.com/deb0x7/instad
AppSupportURL=https://github.com/deb0x7/instad/issues
AppCopyright=Copyright (c) 2026 Debojit Santra
VersionInfoVersion=1.3.0.0
VersionInfoProductVersion=1.3.0.0
VersionInfoCompany=Debojit Santra
VersionInfoProductName=Instad
VersionInfoDescription=Instad Setup - a fast yt-dlp downloader
VersionInfoCopyright=Copyright (c) 2026 Debojit Santra
VersionInfoOriginalFileName=Instad-Setup-x64.exe
LicenseFile=LICENSE
DefaultDirName={autopf}\Instad
DefaultGroupName=Instad
UninstallDisplayIcon={app}\instad.exe
Compression=lzma2
SolidCompression=yes
OutputDir=dist
OutputBaseFilename=Instad-Setup-x64
SetupIconFile=images\icon.ico
WizardStyle=modern
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "src-tauri\target\release\instad.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\Instad"; Filename: "{app}\instad.exe"
Name: "{autodesktop}\Instad"; Filename: "{app}\instad.exe"; Tasks: desktopicon

[UninstallDelete]
; the downloaded yt-dlp / ffmpeg / Deno (settings and cookies are kept)
Type: filesandordirs; Name: "{userappdata}\Instad\bin"

[Run]
; ffmpeg, Deno and yt-dlp are downloaded by the app itself the first time it starts.
Filename: "{app}\instad.exe"; Description: "{cm:LaunchProgram,Instad}"; Flags: nowait postinstall skipifsilent

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
end;