[Setup]
AppId={{8E7C4B2A-3D91-4F62-9A51-7B2C8D4E6F10}
AppName=KiCad LCSC Picker
AppVersion={#MyAppVersion}
AppPublisher=Tiluma0112
AppPublisherURL=https://github.com/Tiluma0112/kicad-LCSC-picker
DefaultDirName={localappdata}\Programs\KiCad LCSC Picker
DefaultGroupName=KiCad LCSC Picker
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=dist
OutputBaseFilename=kicad-lcsc-picker-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "..\..\release-pkg\bin\lcsc-picker.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\release-pkg\bin\lcsc-picker-ui.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\release-pkg\kicad\*"; DestDir: "{app}\kicad"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\release-pkg\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\KiCad LCSC Picker"; Filename: "{app}\bin\lcsc-picker-ui.exe"
Name: "{group}\Open KiCad Plugin Scripts"; Filename: "{app}\kicad"
Name: "{group}\Uninstall KiCad LCSC Picker"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\bin\lcsc-picker-ui.exe"; Description: "Launch KiCad LCSC Picker"; Flags: nowait postinstall skipifsilent unchecked
