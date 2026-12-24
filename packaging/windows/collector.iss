[Setup]
AppId=dev.raventrace.collector
AppName=RavenTrace Collector
AppVersion={#CollectorVersion}
DefaultDirName={localappdata}\RavenTrace\bin
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
UninstallDisplayIcon={app}\raventrace-collector.exe
OutputDir=..\..\target\dist
OutputBaseFilename=RavenTrace-Collector-{#CollectorVersion}-Windows-x64-Setup
Compression=lzma2
SolidCompression=yes

[Files]
Source: "..\..\target\release\raventrace-collector.exe"; DestDir: "{app}"; Flags: ignoreversion

[UninstallRun]
Filename: "{app}\raventrace-collector.exe"; Parameters: "uninstall --quiet"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveRavenTraceTask"

[UninstallDelete]
Type: files; Name: "{app}\.raventrace-update.lock"

[Code]
const
  Marker = 'Software\RavenTrace\Collector';

procedure CurStepChanged(CurStep: TSetupStep);
var
  Bin, PathValue: String;
  ResultCode: Integer;
begin
  if CurStep <> ssPostInstall then Exit;
  Bin := ExpandConstant('{app}');
  if not Exec(Bin + '\raventrace-collector.exe', 'install --quiet', Bin,
      SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    RaiseException('Could not register the RavenTrace scheduled task.');
  RegQueryStringValue(HKCU, 'Environment', 'Path', PathValue);
  if Pos(';' + Lowercase(Bin) + ';', ';' + Lowercase(PathValue) + ';') = 0 then begin
    if PathValue <> '' then PathValue := PathValue + ';';
    if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', PathValue + Bin) then
      RaiseException('Could not update the user PATH.');
    RegWriteStringValue(HKCU, Marker, 'AddedPath', Bin);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Bin, PathValue: String;
begin
  if CurUninstallStep <> usPostUninstall then Exit;
  if RegQueryStringValue(HKCU, Marker, 'AddedPath', Bin) and
      (Bin = ExpandConstant('{app}')) and
      RegQueryStringValue(HKCU, 'Environment', 'Path', PathValue) then begin
    PathValue := ';' + PathValue + ';';
    if StringChangeEx(PathValue, ';' + Bin + ';', ';', True) > 0 then
      RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Copy(PathValue, 2, Length(PathValue) - 2));
    RegDeleteValue(HKCU, Marker, 'AddedPath');
    RegDeleteKeyIfEmpty(HKCU, Marker);
  end;
end;
