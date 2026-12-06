param(
  [string]$Version = "2.6.4",
  [switch]$SkipWebBuild,
  [switch]$SkipInstaller
)

$ErrorActionPreference = "Stop"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$WebDir = Join-Path $RepoRoot "web"
$HostWwwRoot = Join-Path $RepoRoot "src\AgentProxyHub.Host\wwwroot"
$DistDir = Join-Path $RepoRoot "dist"
$PublishDir = Join-Path $DistDir "publish-rust-win-x64"
$IssPath = Join-Path $PSScriptRoot "AgentProxyHub.rust.iss"

if ($SkipWebBuild) {
  Write-Host "[1/5] 已指定 -SkipWebBuild，复用已编译前端产物 $HostWwwRoot" -ForegroundColor Yellow
  if (-not (Test-Path (Join-Path $HostWwwRoot "index.html"))) {
    throw "未找到已编译前端产物: $HostWwwRoot\index.html"
  }
} else {
  Write-Host "[1/5] 编译 React 前端静态资源..." -ForegroundColor Cyan
  pnpm --dir $WebDir build
  if ($LASTEXITCODE -ne 0) {
    throw "前端编译 (pnpm build) 失败，退出码: $LASTEXITCODE"
  }
}

Write-Host "[2/5] 编译 Rust Release 桌面主程序 (AgentProxyHub.exe) 与 CLI (aph.exe)..." -ForegroundColor Cyan
cargo build --release -p agent-proxy-hub -p aph-cli
if ($LASTEXITCODE -ne 0) {
  throw "cargo build --release 失败，退出码: $LASTEXITCODE"
}

Write-Host "[3/5] 组装发布目录 $PublishDir..." -ForegroundColor Cyan
if (Test-Path $PublishDir) { Remove-Item $PublishDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $PublishDir | Out-Null

$ReleaseDir = Join-Path $RepoRoot "target\release"
Copy-Item -Path (Join-Path $ReleaseDir "AgentProxyHub.exe") -Destination $PublishDir -Force
Copy-Item -Path (Join-Path $ReleaseDir "aph.exe") -Destination $PublishDir -Force
Copy-Item -Path $HostWwwRoot -Destination (Join-Path $PublishDir "wwwroot") -Recurse -Force

$AppMb = [Math]::Round((Get-Item (Join-Path $PublishDir "AgentProxyHub.exe")).Length / 1MB, 2)
$CliMb = [Math]::Round((Get-Item (Join-Path $PublishDir "aph.exe")).Length / 1MB, 2)
Write-Host "  AgentProxyHub.exe : $AppMb MB" -ForegroundColor Green
Write-Host "  aph.exe           : $CliMb MB" -ForegroundColor Green

if ($SkipInstaller) {
  Write-Host "已指定 -SkipInstaller，跳过 Inno Setup 打包。" -ForegroundColor Yellow
  exit 0
}

$IsccCandidates = @(
  "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
  "C:\Program Files\Inno Setup 6\ISCC.exe"
)
$Iscc = $IsccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Iscc) {
  throw "未找到 Inno Setup 6 编译器 (ISCC.exe)。"
}

Write-Host "[4/5] 使用 Inno Setup 6 编译单文件安装向导..." -ForegroundColor Cyan
$SetupExeName = "AgentProxyHub-Setup-v$Version-win-x64.exe"
$SetupExePath = Join-Path $DistDir $SetupExeName
$IsccTempOut = Join-Path ([System.IO.Path]::GetTempPath()) ("aph_rust_iscc_" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $IsccTempOut | Out-Null
try {
  & $Iscc `
    "/DAppVersion=$Version" `
    "/DPublishDir=$PublishDir" `
    "/DOutputDir=$IsccTempOut" `
    $IssPath
  if ($LASTEXITCODE -ne 0) {
    throw "ISCC 编译失败，退出码: $LASTEXITCODE"
  }
  Move-Item -Path (Join-Path $IsccTempOut $SetupExeName) -Destination $SetupExePath -Force
} finally {
  if (Test-Path $IsccTempOut) { Remove-Item $IsccTempOut -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Host "[5/5] 生成 SHA256SUMS.txt..." -ForegroundColor Cyan
$Hash = (Get-FileHash $SetupExePath -Algorithm SHA256).Hash.ToLowerInvariant()
$SumFile = Join-Path $DistDir "SHA256SUMS.rust.txt"
"$Hash  $SetupExeName" | Set-Content -Path $SumFile -Encoding utf8

$SizeMb = [Math]::Round((Get-Item $SetupExePath).Length / 1MB, 2)
Write-Host "`nRust v2 打包成功: $SetupExePath ($SizeMb MB)" -ForegroundColor Green
Write-Host "SHA-256         : $Hash" -ForegroundColor Green
