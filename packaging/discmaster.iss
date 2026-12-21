; Windows installer, compiled by build_windows.sh. Installs for the current user, without administrator rights.
[Setup]
AppId={{6E0B4B0C-6C0F-4B7E-9D0E-6B1D3B1C52A7}
AppName=DiscMaster
AppVersion={#Version}
AppPublisherURL=https://github.com/punitr2007/Discmaster
DefaultDirName={autopf}\DiscMaster
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
UninstallDisplayIcon={app}\discmaster-gui.exe
SetupLogging=yes
OutputDir=..\target\dist
OutputBaseFilename=DiscMaster-windows-x64-setup
Compression=lzma2
SolidCompression=yes
; ffmpeg and ffprobe are nearly the same 160 MB; a dictionary this large stores the shared part once.
LZMADictionarySize=262144
LZMAUseSeparateProcess=yes

[Files]
Source: "..\target\dist\DiscMaster\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
; The same shortcut that "Add to app menu" makes.
Name: "{autoprograms}\DiscMaster"; Filename: "{app}\discmaster-gui.exe"

[Run]
Filename: "{app}\discmaster-gui.exe"; Description: "Open DiscMaster"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\install.log"
Type: files; Name: "{app}\discmaster-crash.log"

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssDone then
    CopyFile(ExpandConstant('{log}'), ExpandConstant('{app}\install.log'), False);
end;
