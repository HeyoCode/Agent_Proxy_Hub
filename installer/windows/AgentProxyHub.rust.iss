; Agent Proxy Hub v2 (Tauri v2 + Rust 原生引擎) — Windows 安装向导脚本 (Inno Setup 6)
; 保留与 v0.8.x 相同的 AppId，确保老用户可一键原地无痛覆盖升级，无需安装 .NET Runtime

#ifndef AppVersion
  #define AppVersion "2.1.0"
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
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Messages]
chinesesimplified.SetupWindowTitle=安装 — %1
chinesesimplified.UninstallAppTitle=卸载 — %1
chinesesimplified.ButtonBack=< 上一步(&B)
chinesesimplified.ButtonNext=下一步(&N) >
chinesesimplified.ButtonInstall=立即安装(&I)
chinesesimplified.ButtonFinish=完成(&F)
chinesesimplified.ButtonCancel=取消
chinesesimplified.ButtonYes=是(&Y)
chinesesimplified.ButtonNo=否(&N)
chinesesimplified.WelcomeLabel1=欢迎安装 [name]
chinesesimplified.WelcomeLabel2=即将在您的计算机上安装 [name/ver]（Tauri v2 + Rust 原生高性能引擎，无需 .NET 运行时）。%n%n• 零额外运行时依赖，极致轻量低内存常驻%n• 100% 向下兼容 v0.8.x 配置与 DPAPI 加密凭据保险库%n• 物理网卡硬件级直绑，彻底绕过 Clash / Wintun 隧道干扰%n%n点击“下一步”继续安装。
english.WelcomeLabel1=Welcome to the [name] Setup Wizard
english.WelcomeLabel2=This will install [name/ver] (native Tauri v2 + Rust engine, no .NET Runtime required) on your computer.%n%n• Zero extra runtime dependencies with an ultra-lightweight footprint%n• 100% backward compatible with v0.8.x state and DPAPI encrypted vault%n• Hardware-level physical NIC binding that bypasses Clash / Wintun interference%n%nClick Next to continue.
russian.WelcomeLabel1=Добро пожаловать в мастер установки [name]
russian.WelcomeLabel2=Будет установлена программа [name/ver] (нативный движок Tauri v2 + Rust, без .NET Runtime).%n%n• Без лишних зависимостей и с минимальным потреблением памяти%n• 100% обратная совместимость с настройками v0.8.x и хранилищем DPAPI%n• Аппаратная привязка к физической сетевой карте в обход Clash / Wintun%n%nНажмите «Далее» для продолжения.

[CustomMessages]
chinesesimplified.TaskDesktopIcon=在桌面创建“Agent Proxy Hub”快捷方式
chinesesimplified.TaskDesktopGroup=桌面与快捷入口:
chinesesimplified.TaskAutostart=登录 Windows 时静默启动并驻留系统托盘 (--minimized)
chinesesimplified.TaskAutostartGroup=后台保活选项:
chinesesimplified.IconComment=AI 专用独立出口代理与双源用量统计网关
chinesesimplified.RunLaunchNow=立即启动 Agent Proxy Hub 控制台
chinesesimplified.WebView2MissingLine1=未检测到 Microsoft Edge WebView2 运行时（Windows 11 通常已自带）。
chinesesimplified.WebView2MissingLine2=是否先打开微软官方 WebView2 下载页面？（选择“否”仍可继续完成安装）

english.TaskDesktopIcon=Create a desktop shortcut for "Agent Proxy Hub"
english.TaskDesktopGroup=Desktop & Shortcuts:
english.TaskAutostart=Launch silently to system tray at Windows sign-in (--minimized)
english.TaskAutostartGroup=Background Startup:
english.IconComment=Dedicated AI Exit Proxy & Dual-Source Usage Telemetry Gateway
english.RunLaunchNow=Launch Agent Proxy Hub Console now
english.WebView2MissingLine1=Microsoft Edge WebView2 Runtime was not detected (usually preinstalled on Windows 11).
english.WebView2MissingLine2=Open the official Microsoft WebView2 download page now? (Choose "No" to continue installing anyway.)

russian.TaskDesktopIcon=Создать ярлык «Agent Proxy Hub» на рабочем столе
russian.TaskDesktopGroup=Ярлыки и рабочий стол:
russian.TaskAutostart=Тихий автозапуск в системный трей при входе в Windows (--minimized)
russian.TaskAutostartGroup=Фоновый автозапуск:
russian.IconComment=Выделенный прокси-шлюз для ИИ и учёт расхода токенов
russian.RunLaunchNow=Запустить консоль Agent Proxy Hub сейчас
russian.WebView2MissingLine1=Не обнаружена среда выполнения Microsoft Edge WebView2 (обычно предустановлена в Windows 11).
russian.WebView2MissingLine2=Открыть официальную страницу загрузки Microsoft WebView2? (Нажмите «Нет», чтобы продолжить установку.)

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktopIcon}"; GroupDescription: "{cm:TaskDesktopGroup}"
Name: "autostart"; Description: "{cm:TaskAutostart}"; GroupDescription: "{cm:TaskAutostartGroup}"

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
Name: "{autoprograms}\Agent Proxy Hub"; Filename: "{app}\AgentProxyHub.exe"; IconFilename: "{app}\AgentProxyHub.exe"; Comment: "{cm:IconComment}"; Check: not IsPortableMode
Name: "{autodesktop}\Agent Proxy Hub"; Filename: "{app}\AgentProxyHub.exe"; IconFilename: "{app}\AgentProxyHub.exe"; Tasks: desktopicon; Comment: "{cm:IconComment}"; Check: not IsPortableMode

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AgentProxyHub"; ValueData: """{app}\AgentProxyHub.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart; Check: not IsPortableMode

[Run]
Filename: "{app}\AgentProxyHub.exe"; Description: "{cm:RunLaunchNow}"; Flags: nowait postinstall skipifsilent; Check: not IsPortableMode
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
    if MsgBox(CustomMessage('WebView2MissingLine1') + #13#10 +
              CustomMessage('WebView2MissingLine2'),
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
