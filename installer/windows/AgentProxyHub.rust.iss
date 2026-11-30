; Agent Proxy Hub v2 (Tauri v2 + Rust 原生引擎) — Windows 安装向导脚本 (Inno Setup 6)
; 保留与 v0.8.x 相同的 AppId，确保老用户可一键原地无痛覆盖升级，无需安装 .NET Runtime

#ifndef AppVersion
  #define AppVersion "2.0.0-alpha.1"
#endif
#ifndef PublishDir
  #define PublishDir "..\..\dist\publish-rust-win-x64"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
AppId={{7D91A3B2-4F8C-4E1B-9A2D-6C0E8A5B1F20}
AppName=Agent Proxy Hub
AppVersion={#AppVersion}
AppVerName=Agent Proxy Hub v{#AppVersion}
AppPublisher=Heyo (@HeyoCode)
AppPublisherURL=https://github.com/HeyoCode/Agent_Proxy_Hub
AppSupportURL=https://github.com/HeyoCode/Agent_Proxy_Hub/issues
AppUpdatesURL=https://github.com/HeyoCode/Agent_Proxy_Hub/releases
DefaultDirName={autopf}\AgentProxyHub
DefaultGroupName=Agent Proxy Hub
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
UsePreviousAppDir=yes
CreateUninstallRegKey=not IsPortableMode
UninstallDisplayIcon={app}\AgentProxyHub.exe
UninstallDisplayName=Agent Proxy Hub v{#AppVersion}
CloseApplications=yes
RestartApplications=no

WizardStyle=modern
WizardSizePercent=115
WizardImageFile=assets\wizard-banner.bmp
WizardSmallImageFile=assets\wizard-small.bmp
WizardImageStretch=yes
WizardImageBackColor=$0D0A0A
SetupIconFile=..\..\assets\app.ico

Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes
OutputDir={#OutputDir}
OutputBaseFilename=AgentProxyHub-Setup-v{#AppVersion}-win-x64

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl"

[Messages]
SetupWindowTitle=安装 — %1
UninstallAppTitle=卸载 — %1
ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=立即安装(&I)
ButtonFinish=完成(&F)
ButtonCancel=取消
ButtonYes=是(&Y)
ButtonNo=否(&N)
WelcomeLabel1=欢迎安装 [name]
WelcomeLabel2=即将在您的计算机上安装 [name/ver]（Tauri v2 + Rust 原生高性能引擎，无需 .NET 运行时）。%n%n• 零额外运行时依赖，极致轻量低内存常驻%n• 100% 向下兼容 v0.8.x 配置与 DPAPI 加密凭据保险库%n• 物理网卡硬件级直绑，彻底绕过 Clash / Wintun 隧道干扰%n%n点击“下一步”继续安装。

[Tasks]
Name: "desktopicon"; Description: "在桌面创建“Agent Proxy Hub”快捷方式"; GroupDescription: "桌面与快捷入口:"
Name: "autostart"; Description: "登录 Windows 时静默启动并驻留系统托盘 (--minimized)"; GroupDescription: "后台保活选项:"

[InstallDelete]
Type: filesandordirs; Name: "{app}\wwwroot"
; 覆盖升级自 v0.8.x 时清理旧版 .NET 宿主残留文件，保留用户数据 (~/.agent-proxy-hub 位于用户目录不受影响)
Type: files; Name: "{app}\AgentProxyHub.Desktop.Win.exe"
Type: files; Name: "{app}\AgentProxyHub.Desktop.Win.dll"
Type: files; Name: "{app}\AgentProxyHub.Host.exe"
Type: files; Name: "{app}\AgentProxyHub.Host.dll"
Type: files; Name: "{app}\AgentProxyHub.Core.dll"
Type: files; Name: "{app}\*.deps.json"
Type: files; Name: "{app}\*.runtimeconfig.json"

[Files]
Source: "{#PublishDir}\*"; DestDir: "{app}"; Excludes: "*.pdb"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Agent Proxy Hub"; Filename: "{app}\AgentProxyHub.exe"; IconFilename: "{app}\AgentProxyHub.exe"; Comment: "AI 专用独立出口代理与双源用量统计网关"; Check: not IsPortableMode
Name: "{autodesktop}\Agent Proxy Hub"; Filename: "{app}\AgentProxyHub.exe"; IconFilename: "{app}\AgentProxyHub.exe"; Tasks: desktopicon; Comment: "AI 专用独立出口代理与双源用量统计网关"; Check: not IsPortableMode

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AgentProxyHub"; ValueData: """{app}\AgentProxyHub.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart; Check: not IsPortableMode

[Run]
Filename: "{app}\AgentProxyHub.exe"; Description: "立即启动 Agent Proxy Hub 控制台"; Flags: nowait postinstall skipifsilent; Check: not IsPortableMode
Filename: "{app}\AgentProxyHub.exe"; Flags: nowait postinstall skipifnotsilent; Check: ShouldRelaunchAfterSilentUpgrade

[Code]
function IsPortableMode: Boolean;
begin
  Result := ExpandConstant('{param:PORTABLE|0}') = '1';
end;

function ShouldRelaunchAfterSilentUpgrade: Boolean;
begin
  Result := (not IsPortableMode) and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;

function HasWebView2Runtime(): Boolean;
var
  Ver: string;
begin
  Result :=
    RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) or
    RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Ver) or
    DirExists('C:\Program Files (x86)\Microsoft\EdgeWebView\Application');
end;

procedure StopRunningInstances();
var
  ErrCode: Integer;
begin
  // 严禁对 taskkill 使用 /T，避免静默升级时误杀安装程序自身进程树
  Exec('taskkill.exe', '/F /IM AgentProxyHub.exe', '', SW_HIDE, ewWaitUntilTerminated, ErrCode);
  Exec('taskkill.exe', '/F /IM AgentProxyHub.Desktop.Win.exe', '', SW_HIDE, ewWaitUntilTerminated, ErrCode);
  Exec('taskkill.exe', '/F /IM AgentProxyHub.Host.exe', '', SW_HIDE, ewWaitUntilTerminated, ErrCode);
  Exec('taskkill.exe', '/F /IM sing-box.exe', '', SW_HIDE, ewWaitUntilTerminated, ErrCode);
  Sleep(350);
end;

function InitializeSetup(): Boolean;
var
  ErrCode: Integer;
begin
  Result := True;
  if not IsPortableMode then
    StopRunningInstances();

  if IsPortableMode or WizardSilent then
    Exit;

  if not HasWebView2Runtime() then
  begin
    if MsgBox('未检测到 Microsoft Edge WebView2 运行时（Windows 11 通常已自带）。' + #13#10 +
              '是否先打开微软官方 WebView2 下载页面？（选择“否”仍可继续完成安装）',
              mbConfirmation, MB_YESNO) = IDYES then
    begin
      ShellExec('open', 'https://developer.microsoft.com/en-us/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, ErrCode);
    end;
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := True;
  StopRunningInstances();
end;
