; throbac for Windows: the setup wizard (Inno Setup 6). .github/workflows/windows.yml builds it:
;   ISCC /DAppVersion=<shown> /DNumVersion=<a.b.c.d> /DFilesDir=<folder with throbac.exe,
;        conpty.dll, OpenConsole.exe, README.txt> /DNodeVersion=<vX.Y.Z> /DNodeUrl=<its x64 MSI>
;        /DNodeSha256=<its SHA-256> /O<output folder> launcher\throbac.iss
; Per user, no admin rights: %LOCALAPPDATA%\Programs\throbac, a folder throbac's own updates
; can write to. It looks for Claude Code (needed: it can run Anthropic's installer) and Node.js
; (optional, for ccstatusline in Native tabs: it can install the LTS release CI picked, its
; SHA-256 checked before it runs). Your data (%APPDATA%\throbac) is never touched.

#ifndef AppVersion
  #define AppVersion "dev"
#endif
#ifndef NumVersion
  #define NumVersion "0.0.0.0"
#endif
#ifndef FilesDir
  #define FilesDir "..\dist\throbac"
#endif
#ifndef NodeVersion
  #define NodeVersion ""
#endif
#ifndef NodeUrl
  #define NodeUrl ""
#endif
#ifndef NodeSha256
  #define NodeSha256 ""
#endif
#define Releases "https://github.com/alirabbani97/throbac-releases"

[Setup]
; termcode's AppId (the app before 2.0), so this replaces it in Apps.
AppId={{61480B99-B7CB-4101-81A2-09676F8DC044}
AppName=throbac
AppVersion={#AppVersion}
AppVerName=throbac {#AppVersion}
VersionInfoVersion={#NumVersion}
AppPublisher=alirabbani97
AppPublisherURL={#Releases}
AppSupportURL=https://github.com/alirabbani97/throbac/issues
AppUpdatesURL={#Releases}/releases
DefaultDirName={localappdata}\Programs\throbac
; termcode's folder isn't reused.
UsePreviousAppDir=no
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=throbac.ico
UninstallDisplayIcon={app}\throbac.exe
UninstallDisplayName=throbac
LicenseFile=LICENSE.txt
OutputBaseFilename=throbac-setup
Compression=lzma2/max
SolidCompression=yes
; A running throbac is closed first (its tabs end; workspaces reopen on the next start).
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "claude"; Description: "Install Claude Code (Anthropic's official installer; needs internet)"; Check: NeedsClaude
Name: "node"; Description: "Install Node.js {#NodeVersion} (LTS), for ccstatusline in Native tabs"; Check: NeedsNode
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#FilesDir}\throbac.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#FilesDir}\conpty.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#FilesDir}\OpenConsole.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#FilesDir}\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#FilesDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; termcode (the app before 2.0): its folder and shortcuts. Its data moves to %APPDATA%\throbac
; when throbac first starts.
Type: filesandordirs; Name: "{localappdata}\Programs\termcode"
Type: files; Name: "{autoprograms}\termcode.lnk"
Type: files; Name: "{autodesktop}\termcode.lnk"
; A copy built from the source folder (launcher\install.ps1) is marked by these, and updates
; from that folder; without them it updates from the public releases, as this one should.
Type: files; Name: "{app}\VERSION"
Type: files; Name: "{app}\SOURCE"

[UninstallDelete]
; What throbac's own updates leave beside it.
Type: files; Name: "{app}\throbac.old.exe"
Type: filesandordirs; Name: "{app}\.update"

[Icons]
; The id Windows groups throbac's notifications under (alert.rs).
Name: "{autoprograms}\throbac"; Filename: "{app}\throbac.exe"; AppUserModelID: "throbac"
Name: "{autodesktop}\throbac"; Filename: "{app}\throbac.exe"; AppUserModelID: "throbac"; Tasks: desktopicon

[Run]
; Through Explorer, so throbac starts with Windows' current PATH (Node.js or Claude Code may
; have just been added to it) and not as a child of setup.
Filename: "{win}\explorer.exe"; Parameters: """{app}\throbac.exe"""; Description: "Start throbac"; Flags: nowait postinstall skipifsilent

[Code]
var
  ClaudePath: String;
  NodeFound: String;
  NodeMsi: String;
  DownloadPage: TDownloadWizardPage;

{ Runs a command line through cmd.exe; True when it exits 0. Output: its first line. }
function RunCapture(const Cmd: String; var Output: String): Boolean;
var
  Tmp: String;
  Code: Integer;
  Lines: TArrayOfString;
begin
  Tmp := ExpandConstant('{tmp}\tc-check.txt');
  DeleteFile(Tmp);
  Output := '';
  Result := Exec(ExpandConstant('{cmd}'), '/d /s /c "' + Cmd + ' > "' + Tmp + '" 2>nul"', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
  if Result and LoadStringsFromFile(Tmp, Lines) and (GetArrayLength(Lines) > 0) then
    Output := Trim(Lines[0]);
end;

{ Claude Code: on PATH, else where Anthropic's installer puts it. '' when missing. }
function FindClaude: String;
var
  Found, Native: String;
begin
  Result := '';
  Native := ExpandConstant('{%USERPROFILE}\.local\bin\claude.exe');
  if RunCapture('where claude', Found) and (Found <> '') then
    Result := Found
  else if FileExists(Native) then
    Result := Native;
end;

{ Node.js: its version ("v24.11.1"), on PATH or in its usual folder. '' when missing. }
function FindNode: String;
var
  Found, Exe: String;
begin
  Result := '';
  Exe := ExpandConstant('{commonpf64}\nodejs\node.exe');
  if RunCapture('node --version', Found) and (Found <> '') then
    Result := Found
  else if FileExists(Exe) and RunCapture('"' + Exe + '" --version', Found) then
    Result := Found;
end;

function NeedsClaude: Boolean;
begin
  Result := ClaudePath = '';
end;

{ Only when this setup carries a Node.js download (CI builds do). }
function NeedsNode: Boolean;
begin
  Result := (NodeFound = '') and ('{#NodeUrl}' <> '');
end;

function InitializeSetup: Boolean;
begin
  ClaudePath := FindClaude;
  NodeFound := FindNode;
  Result := True;
end;

{ A wrapped paragraph on Page at Top; returns where the next one goes. }
function Paragraph(Page: TWizardPage; const Text: String; Top: Integer; Bold: Boolean): Integer;
var
  L: TNewStaticText;
begin
  L := TNewStaticText.Create(Page);
  L.Parent := Page.Surface;
  L.AutoSize := False;
  L.WordWrap := True;
  L.Left := 0;
  L.Top := Top;
  L.Width := Page.SurfaceWidth;
  if Bold then
    L.Font.Style := [fsBold];
  L.Caption := Text;
  L.AutoSize := True;
  Result := L.Top + L.Height + ScaleY(6);
end;

function OnDownloadProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  Result := True;
end;

{ After the licence: what throbac works with, what this PC has, and what ccstatusline is. }
procedure InitializeWizard;
var
  Page: TWizardPage;
  Y: Integer;
  Preview: TNewMemo;
begin
  Page := CreateCustomPage(wpLicense, 'Claude Code and Node.js', 'What throbac works with, and what Setup found on this PC.');
  Y := 0;
  if ClaudePath <> '' then begin
    Y := Paragraph(Page, 'Claude Code: found', Y, True);
    Y := Paragraph(Page, 'throbac runs it in your tabs. If you haven''t signed in to Claude yet, the first Claude tab asks you to.', Y, False);
  end else begin
    Y := Paragraph(Page, 'Claude Code: not found (needed)', Y, True);
    Y := Paragraph(Page, 'throbac is an app for Claude Code, so it needs it. Setup can install it on the next page with Anthropic''s official installer; you sign in to Claude the first time you open a Claude tab.', Y, False);
  end;
  Y := Y + ScaleY(8);
  if NodeFound <> '' then begin
    Y := Paragraph(Page, 'Node.js: found (' + NodeFound + ')', Y, True);
    Y := Paragraph(Page, 'ccstatusline, the status line Claude shows at the bottom of Native tabs, will work. It looks like this:', Y, False);
  end else begin
    Y := Paragraph(Page, 'Node.js: not found (optional)', Y, True);
    if '{#NodeUrl}' <> '' then
      Y := Paragraph(Page, 'It runs ccstatusline, the status line Claude shows at the bottom of Native tabs. Setup can install Node.js on the next page. ccstatusline looks like this:', Y, False)
    else
      Y := Paragraph(Page, 'It runs ccstatusline, the status line Claude shows at the bottom of Native tabs (get Node.js from nodejs.org). ccstatusline looks like this:', Y, False);
  end;
  Preview := TNewMemo.Create(Page);
  Preview.Parent := Page.Surface;
  Preview.Left := 0;
  Preview.Top := Y;
  Preview.Width := Page.SurfaceWidth;
  Preview.Height := ScaleY(70);
  Preview.ReadOnly := True;
  Preview.WordWrap := False;
  Preview.ScrollBars := ssNone;
  Preview.Color := clBlack;
  Preview.Font.Name := 'Consolas';
  Preview.Font.Size := 9;
  Preview.Font.Color := clWhite;
  Preview.Lines.Add('Model: Opus 5.5 - Thinking: high | 5h: 11.0% | Reset: 4hr 23m');
  Preview.Lines.Add('Context: [███░░░░░░░] 120k/1.0M (12%) | Weekly: 34.0%');
  Preview.Lines.Add('cwd: C:\code\my-app | main | (+314,-61)');
  Y := Preview.Top + Preview.Height + ScaleY(6);
  if NodeFound <> '' then
    Y := Paragraph(Page, 'Change it any time in Settings > Status line in Native tabs.', Y, False)
  else
    Y := Paragraph(Page, 'Without it that line is empty, and everything else works: throbac''s own footer shows the same figures. Change the line any time in Settings > Status line in Native tabs.', Y, False);

  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), SetupMessage(msgPreparingDesc), @OnDownloadProgress);
end;

{ Ready > Install: Node.js is downloaded first (and checked against its SHA-256). }
function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (CurPageID = wpReady) and WizardIsTaskSelected('node') then begin
    DownloadPage.Clear;
    DownloadPage.Add('{#NodeUrl}', 'node.msi', '{#NodeSha256}');
    DownloadPage.Show;
    try
      try
        DownloadPage.Download;
        NodeMsi := ExpandConstant('{tmp}\node.msi');
      except
        if SuppressibleMsgBox('Node.js couldn''t be downloaded: ' + AddPeriod(GetExceptionMessage) + #13#10#13#10 + 'Install throbac without it? You can install Node.js later from nodejs.org.', mbConfirmation, MB_YESNO, IDYES) = IDNO then
          Result := False;
      end;
    finally
      DownloadPage.Hide;
    end;
  end;
end;

{ After throbac's files: Node.js (its own installer asks Windows for permission), then
  Claude Code (Anthropic's installer, in a PowerShell window). }
procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    Exit;
  if NodeMsi <> '' then begin
    WizardForm.StatusLabel.Caption := 'Installing Node.js {#NodeVersion}. Windows may ask for permission.';
    if not Exec(ExpandConstant('{sys}\msiexec.exe'), '/i "' + NodeMsi + '" /passive /norestart', '', SW_SHOW, ewWaitUntilTerminated, Code) or ((Code <> 0) and (Code <> 3010)) then
      SuppressibleMsgBox('Node.js didn''t install (code ' + IntToStr(Code) + '). throbac works without it; for ccstatusline, install it later from nodejs.org.', mbInformation, MB_OK, IDOK);
  end;
  if WizardIsTaskSelected('claude') then begin
    WizardForm.StatusLabel.Caption := 'Installing Claude Code (in the PowerShell window).';
    Exec('powershell.exe', '-NoProfile -ExecutionPolicy Bypass -Command "$host.UI.RawUI.WindowTitle = ''Installing Claude Code''; irm https://claude.ai/install.ps1 | iex; Start-Sleep -Seconds 3"', '', SW_SHOW, ewWaitUntilTerminated, Code);
    ClaudePath := FindClaude;
    if ClaudePath = '' then
      SuppressibleMsgBox('Claude Code didn''t install. Install it from code.claude.com/docs/en/setup, then start throbac.', mbError, MB_OK, IDOK);
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (ClaudePath <> '') then
    WizardForm.FinishedLabel.Caption := WizardForm.FinishedLabel.Caption + #13#10#13#10 + 'Open a Claude tab to begin. The first time, Claude asks you to sign in.';
end;
