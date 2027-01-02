; installer.ps1から、PackageとVersionとOutputを渡して使う。
; 登録と解除は、setup.ps1が行う。ここでは、それを呼ぶだけにする。

[Setup]
AppId={#ProductId}
AppName={#ProductName}
AppVersion={#Version}
AppPublisher=numachang
AppPublisherURL=https://github.com/numachang/aun
DefaultDirName={commonpf64}\{#Product}\setup
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
PrivilegesRequired=admin
; 32ビットにすると、setup.ps1も32ビットのPowerShellで動く。
SetupArchitecture=x64
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
; どのアプリもIMEのDLLを使っているので、閉じてもらっても意味がない。
CloseApplications=no
RestartApplications=no
SetupIconFile=..\entry\src\aun.ico
UninstallDisplayIcon={app}\aun.ico
WizardStyle=modern dynamic
Compression=lzma2/max
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=4
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename={#Product}-{#Version}-setup

[Languages]
Name: "ja"; MessagesFile: "compiler:Languages\Japanese.isl"

[LangOptions]
; 何も指定しないと、日本語の字がないSegoe UIになり、代わりのフォントがないPCで読めない。
ja.DialogFontName=Yu Gothic UI
ja.WelcomeFontName=Yu Gothic UI

[Files]
Source: "{#Package}\setup.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Package}\edition.psd1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\entry\src\aun.ico"; DestDir: "{app}"; Flags: ignoreversion
; 一時フォルダーに置くと、登録する前にDLLを差し替えられるおそれがある。ここは、管理者だけが書ける。
Source: "{#Package}\aun\*"; DestDir: "{app}\aun"; Flags: recursesubdirs ignoreversion deleteafterinstall

[UninstallDelete]
Type: filesandordirs; Name: "{app}\aun"
Type: dirifempty; Name: "{app}"
Type: dirifempty; Name: "{commonpf64}\{#Product}"

[Code]
var
  IsFailed: Boolean;

{ -Fileでは、-Confirm:$falseを渡せない。
  PSModulePathを絞らないと、管理者でなくても書ける場所のモジュールを読む。 }
function RunSetup(Action: String; var Error: String): Boolean;
var
  Code, I: Integer;
  Output: TExecOutput;
begin
  Result := ExecAndCaptureOutput(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' +
    '$env:PSModulePath = Join-Path $PSHOME ''Modules''; ' +
    '[Console]::OutputEncoding = [Text.Encoding]::UTF8; ' +
    'try { & ''' + ExpandConstant('{app}\setup.ps1') + ''' ' + Action + ' -Confirm:$false } ' +
    'catch { [Console]::Error.WriteLine($_); exit 1 }"',
    '', SW_HIDE, ewWaitUntilTerminated, Code, Output);
  if not Result then
    Error := SysErrorMessage(Code);
  for I := 0 to GetArrayLength(Output.StdOut) - 1 do
    Log(Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr) - 1 do
  begin
    Log(Output.StdErr[I]);
    Error := Error + Output.StdErr[I] + #13#10;
  end;
  Result := Result and (Code = 0);
end;

{ 画面で選べなくても、/DIRや/LOADINFで変えられる。ほかの場所では、管理者の権限で動かすものを差し替えられる。 }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(ExpandConstant('{app}'), ExpandConstant('{commonpf64}\{#Product}\setup')) <> 0 then
    Result := '{#ProductName}を入れる場所は変えられません。';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Error: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  WizardForm.StatusLabel.Caption := 'Windowsに登録しています...';
  if not RunSetup('register', Error) then
  begin
    IsFailed := True;
    SuppressibleMsgBox('Windowsに登録できませんでした。' + #13#10#13#10 + Error, mbCriticalError, MB_OK, IDOK);
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID <> wpFinished then
    Exit;
  if IsFailed then
  begin
    WizardForm.FinishedHeadingLabel.Caption := '{#ProductName}は使えません';
    WizardForm.FinishedLabel.Caption := 'Windowsに登録できませんでした。設定の「インストールされているアプリ」から、{#ProductName}をアンインストールしてください。';
  end
  else
    WizardForm.FinishedLabel.Caption := 'Windowsキーを押しながらスペースキーを押すと、{#ProductName}に切り替わります。' + #13#10#13#10 +
      '開いていたアプリでは、開き直すと使えます。';
end;

function GetCustomSetupExitCode: Integer;
begin
  if IsFailed then
    Result := 1
  else
    Result := 0;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Error: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  if not RunSetup('unregister', Error) then
  begin
    SuppressibleMsgBox('登録を解除できませんでした。' + #13#10#13#10 + Error, mbCriticalError, MB_OK, IDOK);
    Abort;
  end;
end;
