<div align="center">

<img src="assets/icon.svg" alt="Agent Proxy Hub Logo" width="84" height="84" />

# Agent Proxy Hub

<p>
  <strong>简体中文</strong> •
  <a href="README.en.md">English</a> •
  <a href="README.ru.md">Русский</a>
</p>

**免 TUN 跨平台 AI 独立代理网关 · 一键 5 维线路风控护盾 · 全 22 款 AI 应用多号一键切换中心**

*基于 **Rust + Tauri v2** 原生重构（零 .NET 依赖，安装包仅 ~5.6–7 MB）。让 Claude、ChatGPT / Codex、Antigravity、Cursor、Windsurf、Kiro、VS Code Copilot、Zed、Trae、CodeBuddy 等 **22 款 AI 应用** 各自独占纯净静态住宅出口 IP，集 **免 TUN 独立代理、一键 5 维线路纯净度评分与防泄露体检、全平台多号一键切换、双跳线路中转、席位省流智能分流** 于一体，彻底告别账号封禁、降智、Cloudflare 1020 与 Clash 串线。*

<p>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest">
    <img src="https://img.shields.io/github/v/release/HeyoCode/Agent_Proxy_Hub?include_prereleases&style=for-the-badge&color=4A56E2&label=Latest%20Release" alt="Latest Release" />
  </a>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/stargazers">
    <img src="https://img.shields.io/github/stars/HeyoCode/Agent_Proxy_Hub?style=for-the-badge&color=F59E0B&label=Stars" alt="GitHub Stars" />
  </a>
  <a href="https://github.com/HeyoCode/Agent_Proxy_Hub/releases">
    <img src="https://img.shields.io/github/downloads/HeyoCode/Agent_Proxy_Hub/total?style=for-the-badge&color=10B981&label=Downloads" alt="Downloads" />
  </a>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-Edition%202024-EA580C?style=flat-square&logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/Tauri-v2-24C8DB?style=flat-square&logo=tauri&logoColor=white" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/React-19-149ECA?style=flat-square&logo=react&logoColor=white" alt="React 19" />
  <img src="https://img.shields.io/badge/TypeScript-5.7-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="TypeScript" />
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D6?style=flat-square&logo=windows&logoColor=white" alt="Windows" />
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon-18181B?style=flat-square&logo=apple&logoColor=white" alt="macOS" />
  <img src="https://img.shields.io/badge/Zero_MITM-TLS%201.3%20端到端加密-059669?style=flat-square" alt="Zero MITM" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-PolyForm%20Noncommercial%201.0.0-E11D48?style=flat-square" alt="PolyForm Noncommercial 1.0.0" />
  </a>
</p>

<p>
  <a href="#-官方下载地址">下载地址</a> •
  <a href="#-使用前必读必须经由本软件启动应用">必读启动须知</a> •
  <a href="#-核心优势为什么选择-agent-proxy-hub">核心优势</a> •
  <a href="#-国家门禁--五维线路评分防风控组合">5 维防风控</a> •
  <a href="#-免-tun-硬件直出与省流分流架构">架构原理</a> •
  <a href="#-支持应用与独立端口矩阵22-款">22 款应用</a> •
  <a href="#-界面预览">界面预览</a> •
  <a href="#-快速上手-3-步曲">快速上手</a> •
  <a href="#-源码构建与本地-api">源码与 API</a> •
  <a href="#-常见问题-faq">FAQ</a> •
  <a href="CHANGELOG.md">更新日志</a>
</p>

</div>

---

## 📥 官方下载地址

请始终从 **GitHub 官方 Releases** 下载安装包，切勿使用第三方不明搬运包：

- **最新版直达**：👉 [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest)
- **历史版本归档**：👉 [**All Releases**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases)

| 平台 | 官方安装包文件 | 体积 / 运行要求 | 特性说明 |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11 (x64)** | `AgentProxyHub-Setup-v<version>-win-x64.exe` | 约 **6.3 MB** · 零 .NET 依赖 | 免管理员用户级安装，内置 `aph.exe` CLI，支持 `/PORTABLE=1` 便携模式、开机静默最小化托盘与应用内 **SHA-256 校验一键自动覆盖升级** |
| **macOS (Apple Silicon)** | `AgentProxyHub-v<version>-macos-arm64.dmg` | 约 **8.3 MB** · 原生 arm64 | 原生菜单栏托盘与窗口宿主，内置 `aph` CLI，拖拽至 `Applications` 即可使用（首次如遇 Gatekeeper 拦截可执行 `xattr -cr /Applications/AgentProxyHub.app`） |
| **完整性校验** | `SHA256SUMS.txt` | 随每次 Release 同步发布 | 可核对安装包哈希确保零篡改 |

> [!TIP]
> 已安装旧版本（含 `v0.8.x` 及 `v2.x`）的用户，软件内自带 **「自动检测更新 + 一键覆盖升级」**，完整保留原有节点、账号池、密钥库与配置，无需卸载重装。

---

## 🚨 使用前必读：必须经由本软件启动应用

> [!CAUTION]
> **重要提醒：请务必经由 Agent Proxy Hub 启动相关 AI 应用，才能正常使用独立代理与防风控保护！**
>
> 由于本软件坚持 **免 TUN 虚拟网卡、零修改系统全局代理、绝不劫持日常网络** 的设计原则：
> - ❌ **直接从桌面快捷方式 / 开始菜单 / 普通终端打开应用**：应用不会自动接入本软件的独立代理端口，流量仍会走系统默认网络或 Clash / Mihomo 公共节点，**独立代理将无法生效，且容易触发串 IP 封号风控**。
> - ✅ **正确用法（任选其一）**：
>   1. **在主控制台或托盘面板点击对应应用的「专线启动」（推荐）**，或使用内置命令 `aph launch <seatId>`；
>   2. **对于桌面 IDE / 客户端**：点击 **「一键接管」** 后，若该应用已在运行，**必须先彻底退出原进程（包括系统托盘常驻图标）**，再从本软件点击 **「专线启动 / 重启重连」**，确保所有主进程、子进程与 `language_server` 100% 切入独立出口；
>   3. **对于 CLI 终端工具（Claude Code / Codex / Gemini CLI 等）与多开隔离实例**：请务必通过本软件的 **「专线启动」** 或生成的 **专属隔离启动脚本** 打开受控终端，不要在普通未注入环境的命令行窗口中直接运行。

为什么一定要经由本软件启动？因为每次经由本软件拉起应用时，网关会自动串联完成 4 项关键动作：

| 启动步骤 | 直接桌面打开 | 经由 Agent Proxy Hub 启动 |
| :--- | :---: | :---: |
| **1. 启动前出口国家硬门禁核验** | ❌ 无检查，开软件瞬间即可能暴露异常地区 | ✅ 先实流校验真实出口国家，漂移或离线直接硬拦截 |
| **2. 独立混合代理端口精准注入** | ❌ 走系统代理 / Clash 全局，多应用混用同 IP | ✅ 精准绑定 `:17891~17912`（多开 `:17920+`）独占出口 |
| **3. WebRTC 防泄露与时区对齐** | ❌ 易泄露本机真实 IP / 时区与出口国家矛盾 | ✅ 自动注入 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` 与出口 `TZ` |
| **4. 物理网卡直出 + Fail-Close 熔断** | ❌ 断线可能静默回落本机直连 | ✅ 彻底绕过 Clash TUN，线路异常立即熔断绝不回落本机 IP |

---

## ✨ 核心优势：为什么选择 Agent Proxy Hub

### 与传统代理方案一眼对比

| 痛点场景 | 传统 Clash / Mihomo / 全局 TUN | Agent Proxy Hub |
| :--- | :--- | :--- |
| **日常上网与 AI 互不干扰** | 改全局或开 TUN，网页、游戏、办公软件全被牵连 | **免 TUN 独立代理**：Socket 直绑物理网卡，与 Clash / Surge 零冲突共存 |
| **多款 AI 与多号防关联** | 全部 AI 挤在同一个出口 IP，一号出事连坐封禁 | **22 席位独立端口 + 多开 `:17920+` 隔离 + 全平台多号一键切换** |
| **代理 IP 质量与防封风控** | 凭感觉盲选节点，踩中机房/黑名单 IP 直接封号或 1020 | **一键 5 维纯净度评分 + 一键 5 维防泄露体检 + 国家硬门禁** |
| **家宽太慢 / 节点不稳定** | 家宽直连丢包卡顿，掉线需手动换线 | **前置高速中转（双跳链式）+ 显式备用容灾 + 5 分钟静默巡检** |
| **住宅代理流量贵、拉包慢** | `npm / pip / git / docker` 全走昂贵家宽，流量瞬间见底 | **席位省流智能分流**：AI 核心死锁家宽，开发依赖自动分流至机房线 |
| **内存占用与配置复杂度** | 规则集难维护，或重型客户端常驻高占用 | **Rust + Tauri v2 原生内核**，约 5.6–7 MB 安装包，秒开低耗 |

---

### 六大核心亮点详解

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🛡️ 1. 免 TUN 独立代理 · 物理网卡直绑零冲突</h3>
      <p><strong>不装虚拟网卡、不改系统全局代理、不需管理员权限。</strong>通过底层 Socket 直绑物理以太网/Wi-Fi（Windows <code>IP_UNICAST_IF</code>，macOS <code>IP_BOUND_IF</code>），自动识别并绕过 <code>Wintun / Mihomo / Clash / utun / Tailscale / VMware</code>。内置 <strong>TLS SNI 域名还原</strong>、<strong>物理网卡直连加密 DoH</strong> 与 <strong>Fake-IP (<code>198.18.0.0/15</code>) 剥离</strong>，线路中断触发 <strong>Fail-Close 熔断</strong>，绝不漏本机真实 IP。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🎯 2. 一键 5 维线路评分 &amp; 5 维防泄露体检</h3>
      <p><strong>零 API Key 开箱即用。</strong>线路池聚合 <code>proxycheck.io</code> + <strong>Spamhaus ZEN DNSBL</strong> + 阿里 DoH PTR + <code>PeeringDB</code> + <code>RIPEstat</code>（可选接 <code>IPQS</code> / <code>ipapi.is</code>）给出 <strong>0–100 / S·A·B·C 五维纯净度评分</strong>，精准识别原生住宅 ISP、反造假、查跨国广播 IP 与同 IP 撞车，支持高危<strong>一键「换纯净线」</strong>；席位侧更支持<strong>一键 5 维防泄露风控体检</strong>。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🔄 3. 全平台多号一键切换 &amp; 独立多开隔离</h3>
      <p>内置覆盖 <strong>20 平台 / 22 款 AI 席位</strong> 的统一多应用账号池（Antigravity、Claude Code、Codex、Gemini CLI、Cursor、Copilot、Kiro、Windsurf、Zed、Trae、CodeBuddy 及 9 款 CLI），支持 OAuth 授权 / 本机捕获 / 批量导入与<strong>一键原子切号</strong>。内置 <strong>Refresh Token 防失效 4 重加固</strong>（互斥锁、懒刷新、轮换回写、7 天休眠保活 + 可调待命号低频配额刷新），并支持 <code>:17920+</code> 多开完全隔离。</p>
    </td>
    <td width="50%" valign="top">
      <h3>🔀 4. 双跳线路中转 &amp; 显式备用容灾</h3>
      <p>为每个 AI 席位独立编排 <strong>「前置高速中转」→「海外纯净静态住宅落地」</strong>（支持 CN2 / Trojan / VLESS Reality / Hysteria2 / TUIC / SS-2022 / WireGuard / SOCKS5 / HTTP），兼顾极速低延迟与住宅纯净度。支持配置<strong>显式备用容灾 (<code>FallbackNodeId</code>)</strong>，故障自动按「主线 → 显式备用 → 同组前 3 节点」切换，配合 10 次滑窗 <strong>P95 抖动/丢包监测</strong>、<strong>5 分钟静默巡检</strong>与<strong>订阅快照防漂移锁定</strong>。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>💸 5. 席位级省流智能分流 · 省家宽又提速</h3>
      <p>每个席位可单独指定 <strong>「省流分流节点」</strong>：硬编码将 OpenAI、ChatGPT、Anthropic、Claude、Google、Cursor、Windsurf、Grok、Auth0、Stripe、Cloudflare 挑战等 <strong>AI 核心与认证域名死锁在主纯净住宅线</strong>；同时自动将 <code>GitHub / npm / PyPI / crates.io / VS Code 插件市场 / Docker / HuggingFace / Homebrew</code> 等大流量开发下载分流至廉价高速机房线，<strong>大幅节省住宅代理流量且不降风控等级</strong>。</p>
    </td>
    <td width="50%" valign="top">
      <h3>⚡ 6. Rust 原生轻快 &amp; 免解密用量配额中心</h3>
      <p>全线迁移至 <strong>Rust + Tauri v2</strong>，安装包仅 5.6–7 MB，低内存低 CPU；支持无边框主窗、系统托盘快捷面板、置顶悬浮监控卡、一键隐私护盾打码、<code>aph</code> CLI、Remote-SSH 反向隧道与 <strong>WebDAV AES-256-GCM 跨机加密同步</strong>。零 MITM 拆包增量统计本地日志，呈现订阅纯用量舱、512K/1M 上下文微瓶、官方 5h/7d 配额与 365 天活跃热力图。</p>
    </td>
  </tr>
</table>

---

## 🛡️ 国家门禁 × 五维线路评分：防风控组合

<p align="center">
  <img src="docs/screenshots/purity-country-guard-promo.png" alt="Agent Proxy Hub 出口国家硬门禁与五维线路纯净度评分组合防护架构图" width="100%" />
</p>
<p align="center"><sub><strong>选线先体检 → 启动硬拦截 → 运行防泄露</strong> · 将五维线路纯净度评分、一键 5 维席位风控体检与启动前国家硬门禁合为一体</sub></p>

单一防护总有盲区：**只看出口国家**容易踩进高危机房或黑名单 IP；**只看静态评分**又挡不住订阅更新后的出口漂移或运行时 DNS / WebRTC 泄露。Agent Proxy Hub 构建三道完整防线：

| 防护阶段 | 核心能力 | 解决的真实风控痛点 |
| :--- | :--- | :--- |
| **1. 选线防雷（事前）** | **一键五维线路纯净度评分（0–100 / S·A·B·C）**<br/>零 Key 聚合 `proxycheck.io` + `Spamhaus ZEN DNSBL` + 阿里 DoH PTR + `PeeringDB` + `RIPEstat`（可选 `IPQS` / `ipapi.is`） | 一票否决机房/VPN 与 PeeringDB 自申报造假，精准区分**原生住宅 ISP**、**Tier-1 商宽**与**高危污染 IP**，识别跨国广播 IP 与同 IP 多席位撞车；高危或冲突时支持右侧栏**一键「换纯净线」**。 |
| **2. 启动硬拦（事中）** | **出口国家硬门禁 (`ExpectedCountryCode`)** + **经由本软件受控启动** | 即使订阅刷新或节点故障导致出口漂移至香港或不支持地区，**在 AI 应用发出首个请求前直接硬阻断启动**，彻底避免「打开即风控」。 |
| **3. 运行审计（事后）** | **席位一键 5 维防泄露体检** + **防 WebRTC / 时区对齐 / STUN 审计 / Fail-Close 熔断** | 一次实测全面核验：① IP 资产与 Spamhaus/FraudScore；② AI 端点与 CF 盾；③ 代理递归 DNS 出口防泄露；④ 时区 / WebRTC / `TZ` 一致性；⑤ 并发流、WebRTC STUN 探测（`3478` / `19302`）与同 IP 撞车审计。 |

---

## 🧭 免 TUN 硬件直出与省流分流架构

```mermaid
flowchart LR
    subgraph LAUNCH["第一步：经由 Agent Proxy Hub 受控启动（含国家硬门禁 + WebRTC/TZ 防泄露）"]
        A1["Claude Code (:17891)<br/>Claude Desktop (:17895)"]
        A2["Codex CLI (:17892)<br/>ChatGPT Desktop (:17912)"]
        A3["Antigravity (:17893)<br/>Cursor / Windsurf / Kiro (:17894~17911)"]
        A4["多账号一键切换池<br/>+ 隔离多开实例 (:17920+)"]
    end

    subgraph CORE["Agent Proxy Hub Core (Rust + Tauri v2 · 127.0.0.1:17880)"]
        IN["多端口混合入站引擎<br/>单端口兼容 HTTP / SOCKS5 / SOCKS4"]
        SNI["TLS SNI 还原 + 加密 DoH<br/>剥离 198.18.x.x Fake-IP + STUN 审计"]
        SPLIT["席位省流智能分流 + 容灾引擎<br/>AI 核心死锁家宽 · 开发下载分流机房<br/>主线 → 显式备用 → 同组容灾 · Fail-Close 熔断"]
        NIC["物理网卡 Socket 直绑<br/>Windows IP_UNICAST_IF / macOS IP_BOUND_IF"]
    end

    subgraph NET["物理硬件独立出口（自动绕过所有虚拟隧道）"]
        R1["⚡ 可选前置高速中转<br/>港 / 日 CN2 · Trojan / Reality / Hy2 / SS-2022"]
        N1["🏠 纯净静态住宅落地<br/>AI 核心 & 认证域名死锁此通道"]
        N2["🚀 高速廉价机房节点<br/>GitHub / npm / PyPI / Docker / 插件下载"]
    end

    TUN["🚫 Clash / Mihomo / Wintun / utun<br/>自动识别并彻底绕过 · 零冲突共存"] -. 零字节经过 .-x NIC

    A1 & A2 & A3 & A4 --> IN --> SNI --> SPLIT --> NIC
    NIC -->|AI 核心流量| R1 --> N1
    NIC -->|省流开发下载| N2

    style TUN fill:#fff1f0,stroke:#f27973,stroke-dasharray: 5 5,color:#b42318
    style NIC fill:#eef2ff,stroke:#4a56e2,color:#1e293b
    style N1 fill:#ecfdf5,stroke:#10b981,color:#065f46
    style N2 fill:#eff6ff,stroke:#3b82f6,color:#1e40af
```

---

## 🎯 支持应用与独立端口矩阵（22 款）

> 所有席位原生监听 **单端口多协议混合入站**（同时兼容 `HTTP / SOCKS5 / SOCKS4`），接管写入配置前自动备份原文件并完整保留 JSONC 注释，随时可一键无损还原。支持按使用频率自动排序与原生拖拽手动排序。

### 核心桌面与 IDE 应用（12 款）

| 应用 | `seatId` | 默认端口 | 独立代理接管与启动说明 |
| :--- | :--- | :---: | :--- |
| **Claude (Code CLI)** | `claude` | `:17891` | 无损合并 `~/.claude/settings.json` 代理变量 + 受控终端专线启动 + 多账号一键切换 |
| **ChatGPT (Codex CLI)** | `chatgpt` | `:17892` | 生成专属隔离启动脚本一键拉起受控终端 + 多账号一键切换 + 官方 5h/7d 配额 |
| **Antigravity** | `agy` | `:17893` | 自愈启动器内置 **150ms 端口探活守卫**（严禁误杀会话）+ 多账号池一键切号 |
| **Cursor** | `cursor` | `:17894` | 保注释热写入 `User/settings.json` + 专线启动 + `state.vscdb` 原子多号切换 |
| **Claude Desktop** | `claude-desktop` | `:17895` | 注入 `--proxy-server` 与 WebRTC 防泄露参数受控启动桌面客户端 |
| **ChatGPT Desktop** | `chatgpt-desktop` | `:17912` | 与 Codex CLI 解耦，支持 MSIX 商店版与常规安装版桌面路由注入与多开 |
| **Windsurf** | `windsurf` | `:17906` | 保注释写入 `settings.json` + 专线启动 + OAuth 多账号一键切换 |
| **Kiro** | `kiro` | `:17907` | 保注释写入 `settings.json` + AWS OIDC 多号切换与防封锁保护 |
| **VS Code Copilot** | `vscode-copilot` | `:17908` | 保注释写入 `Code/User/settings.json` + GitHub Device Code 多账号切换 |
| **Zed** | `zed` | `:17909` | 无损读写 `zed/settings.json` 与进程环境变量注入 + RSA-OAEP 加密多号切换 |
| **Trae** | `trae` | `:17910` | 保注释写入 `settings.json` + 国际版/国内版多账号一键切换 |
| **CodeBuddy** | `codebuddy` | `:17911` | IDE `settings.json` 与 CLI 受控终端双适配 + 国际版/国内版多号切换 |

### 扩展 CLI / Agent 支持矩阵（10 款，一键隔离启动 + API-Key 多号池）

| 应用 | `seatId` | 默认端口 | 启动命令 | 应用 | `seatId` | 默认端口 | 启动命令 |
| :--- | :--- | :---: | :---: | :--- | :--- | :---: | :---: |
| **Gemini CLI** | `gemini-cli` | `:17896` | `gemini` | **Pi** | `pi` | `:17901` | `pi` |
| **Grok Build** | `grok-build` | `:17897` | `grok` | **MiniMax Code** | `minimax-code` | `:17902` | `minimax` |
| **OpenCode** | `opencode` | `:17898` | `opencode` | **Kimi Code** | `kimi-code` | `:17903` | `kimi` |
| **OpenClaw** | `openclaw` | `:17899` | `openclaw` | **DeepSeek Harness** | `deepseek-harness` | `:17904` | `deepseek` |
| **Hermes** | `hermes` | `:17900` | `hermes` | **Oh My Pi** | `oh-my-pi` | `:17905` | `omp` |

> [!IMPORTANT]
> **生效与启动提醒**：
> 1. **桌面客户端 / IDE**（Antigravity、Claude Desktop、ChatGPT Desktop、Cursor 等）：完成「一键接管」后，如应用原先已在后台运行，请务必从**系统托盘彻底退出原进程**，再在 Agent Proxy Hub 中点击 **「专线启动」** 使其 100% 接入独立端口；
> 2. **终端 CLI 工具**（Claude Code、Codex、Gemini CLI 等）：请通过本软件点击 **「专线启动」**（或运行生成的隔离脚本）打开终端，在普通终端直接敲命令不会加载独立代理与安全环境变量。

---

## 🖼️ 界面预览

### 1. 主控制台 · 22 款 AI 独立出口席位、路由编排与 5 维防泄露体检

<p align="center">
  <img src="docs/screenshots/dashboard-dark.png" alt="Agent Proxy Hub 深色主题主控制台" width="100%" />
</p>
<p align="center"><sub><strong>深色主控制台</strong> · 物理网卡直绑绕过虚拟隧道、22 款 AI 应用独立出口席位、右侧检视栏一站式完成账号、中转/备用/省流编排、5 维风控体检与实时吞吐监控</sub></p>

### 2. 独立线路池 · 一键五维纯净度评分、风险提示与订阅流量卡

<p align="center">
  <img src="docs/screenshots/nodes-pool.png" alt="Agent Proxy Hub 独立线路池与五维纯净度评分" width="100%" />
</p>
<p align="center"><sub><strong>独立线路池</strong> · 工具栏一键「纯净度体检」、内嵌 S/A/B/C 五维评分胶囊（点击展开五维诊断明细与置信度），联动国家门禁与高危一键「换纯净线」</sub></p>

### 3. 免解密用量统计 · 订阅纯用量舱、上下文微瓶与实时配额

<p align="center">
  <img src="docs/screenshots/usage-stats.png" alt="Agent Proxy Hub 免解密用量统计与实时配额大盘" width="100%" />
</p>
<p align="center"><sub><strong>免解密用量与配额舱</strong> · 零 MITM 拆包，支持订阅纯用量模式、512K/1M 上下文微瓶、官方 5h/7d 分组配额、工作区排行与 365 天活跃热力图</sub></p>

<details>
<summary>☀️ <strong>点击展开：浅色主题（Light Mode）与托盘快捷面板预览</strong></summary>
<br />
<p align="center">
  <img src="docs/screenshots/dashboard-light.png" alt="浅色主题主控制台" width="100%" />
</p>
<p align="center">
  <img src="docs/screenshots/tray-quick-panel.png" alt="系统托盘快捷面板" width="420" />
</p>
</details>

---

## 🚀 快速上手 3 步曲

### 第 1 步：下载并安装
前往 [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest) 下载安装：
- **Windows**：运行 `AgentProxyHub-Setup-v<version>-win-x64.exe`（默认免管理员安装，自动带入 `aph.exe`）
- **macOS**：打开 `AgentProxyHub-v<version>-macos-arm64.dmg` 并将 `AgentProxyHub.app` 拖入「应用程序（Applications）」文件夹；因开源版未绑定付费 Apple 公证，如首次打开提示“已损坏”或“无法验证开发者”，在终端执行 `xattr -cr /Applications/AgentProxyHub.app` 清除浏览器下载隔离属性后即可正常打开

### 第 2 步：导入线路并一键 5 维纯净度体检
1. 打开左侧 **「独立线路池」→「批量导入线路」**，可粘贴独立静态住宅代理（支持 `SOCKS5 / HTTP(S) / Trojan / SS / SS-2022 / VLESS / Hysteria2 / TUIC / WireGuard`）或直接托管 **机场订阅 URL**（自动识别 Clash YAML 与 Base64，并自动提取剩余流量进度卡）。
2. 点击工具栏 **「纯净度体检」**，一键筛出 **S / A 级纯净静态住宅节点**。
3. 在主控制台选中目标 AI 席位，在右侧检视栏配置：
   - **主出口落地**：绑定高分纯净住宅节点；
   - **前置中转（可选）**：叠加高速中转线路，兼顾速度与纯净度；
   - **备用容灾（可选）**：指定故障自动切换的备用节点；
   - **省流分流（可选）**：绑定廉价高速机房线分担 GitHub / npm / PyPI / Docker 下载；
   - **出口国家门禁（推荐）**：锁定目标国家（如 `US / JP / SG`）。

### 第 3 步：一键接管并经由本软件启动应用（关键！）
1. 若应用已提前打开，先将其**彻底退出**（含托盘图标）；
2. 在 Agent Proxy Hub 中点击 **「一键接管」**（可选点击 **「一键 5 维防泄露体检」** 实测确认通道干净）；
3. 点击 **「专线启动」** 拉起应用（或在 **「多应用账号池」** 一键切换账号后直接启动）—— 此时右侧检视栏与穿透连接审计即可看到实时独立流量。

<details>
<summary>⌨️ <strong>命令行工具 (<code>aph</code> CLI) 与 Remote-SSH 用法速查</strong></summary>

```powershell
# 查看网关状态、锁定物理网卡与活跃席位（支持 --json / --port / --url）
aph status --json

# 列出全部 22 款席位与端口绑定 / 容灾配置
aph seats

# 绑定主线路，并同时配置显式备用容灾与前置中转
aph bind agy <primaryNodeId> --fallback <backupNodeId> --relay <relayNodeId>

# 节点连通验真与五维纯净度体检
aph verify --all
aph purity --all

# 一键接管并通过网关受控启动目标应用（推荐方式）
aph takeover cursor on
aph launch cursor

# 换号归零统计起点、检查/执行一键升级、清理失效备份
aph reset-since claude
aph update --upgrade
aph cleanup --json
```

```bash
# Remote-SSH 反向隧道示例（让远端服务器 CLI 复用本机独立专线）
ssh -N -R 127.0.0.1:17891:127.0.0.1:17891 dev@your-remote-server
```

</details>

<details>
<summary>📋 <strong>批量导入支持的全协议格式示例（自动识别 L1/L2、去重与 IPv6）</strong></summary>

```text
# L1 原生 Rust 内核直出协议（零外部依赖）
socks5://user1:pass1@38.154.227.14:1080#US-静态住宅-01
http://user2:pass2@104.221.88.19:8080#US-独享HTTP-02
https://user3:pass3@proxy.example.com:443#JP-TLS专线
trojan://your-password@hk.example.com:443?sni=hk.example.com#HK-CN2-Trojan中转
ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ=@jp.example.com:8388#JP-SS中转

# L2 现代扩展协议（按需懒加载 sing-box Sidecar，同样直绑物理网卡 + 加密 DoH）
vless://uuid@example.com:443?security=reality&sni=www.apple.com&pbk=xxx&sid=01#JP-Reality
hysteria2://auth@hy2.example.com:443/?sni=hy2.example.com#US-Hy2高速
tuic://uuid:pass@tuic.example.com:443?congestion_control=bbr#SG-TUIC
wireguard://privkey@wg.example.com:51820?publickey=pubkey&address=10.0.0.2/32#Home-WG

# 四段冒号简写格式 & 方括号 IPv6 地址格式
133.167.44.91:10808:agy:jp999#JP-NTT-03
socks5://u6:p6@[2001:db8::1]:1080#IPv6-双栈节点
```

</details>

---

## 🛠️ 源码构建与本地 API

### 工程目录结构（Rust + Tauri v2 Workspace）

```text
Agent_Proxy_Hub/
├── Cargo.toml                          # Rust 2024 Workspace 配置
├── CHANGELOG.md                        # 版本演进与 Release Notes
├── LICENSE                             # PolyForm Noncommercial 1.0.0 非商用开源协议
├── crates/
│   ├── aph-core/                       # 状态模型、DPAPI/AES-256-GCM 凭据库、日志、升级与 WebDAV 加密同步
│   ├── aph-net/                        # 免 TUN 物理网卡直绑、多端口混合代理、省流分流、5 维纯净度、sing-box 桥接
│   ├── aph-apps/                       # 22 款 AI 应用无损接管/受控启动、多开隔离与 20 平台多账号一键切换引擎
│   ├── aph-telemetry/                  # 免解密会话日志/原生 SQLite 遥测、定价与官方 5h/7d 分组配额引擎
│   ├── aph-host/                       # Axum 0.8 本地环回控制面 REST API + /ws/events 实时推送 (127.0.0.1:17880)
│   └── aph-cli/                        # 独立命令行控制器 aph（强制 no_proxy 直连本机网关）
├── src-tauri/                          # Tauri v2 跨平台原生桌面窗口、系统托盘与置顶悬浮监控卡宿主
├── web/                                # React 19 + TypeScript 5.7 + Vite 6 前端界面
├── installer/                          # Windows Inno Setup 6 与 macOS DMG 打包脚本
└── docs/screenshots/                   # README 界面与架构示意图资源
```

### 从源码编译、测试与运行

```powershell
# 1. 构建前端静态资源（输出至 web/dist）
pnpm --dir web install --frozen-lockfile
pnpm --dir web build

# 2. 运行全套 Rust Workspace 自动化测试
cargo test --workspace

# 3. 启动桌面客户端（Tauri v2 + Rust 原生内核）
cargo run --release -p agent-proxy-hub

# 4. 或运行独立 aph CLI 控制器
cargo run --release -p aph-cli -- status --json
```

<details>
<summary>📦 <strong>打包 Windows 安装向导 / macOS Apple Silicon DMG</strong></summary>

```powershell
# Windows 单文件安装向导（需安装 Inno Setup 6）
powershell -ExecutionPolicy Bypass -File .\installer\windows\build-installer-rust.ps1 -Version 2.6.3
```

```bash
# macOS Apple Silicon DMG 镜像（亦支持在 Intel Mac 交叉编译 arm64）
chmod +x installer/macos/build-dmg-rust.sh
./installer/macos/build-dmg-rust.sh aarch64-apple-darwin 2.6.3
```

</details>

<details>
<summary>🔌 <strong>本地 REST API 概览（默认监听 <code>127.0.0.1:17880</code>，受环回 Host / Origin 安全守卫保护）</strong></summary>

| 分类 | 核心端点示例 | 说明 |
| :--- | :--- | :--- |
| **健康与推送** | `GET /api/health`、`WS /ws/events`、`GET /api/overview` | 零开销探活、实时吞吐与状态推送、全局快照 |
| **线路与体检** | `POST /api/nodes/{batch-import,verify-all,purity-all}`、`POST /api/nodes/{id}/{verify,purity}` | 全协议导入、物理直连验真与 5 维纯净度评分 |
| **订阅与容灾** | `GET/POST /api/subscriptions`、`POST /api/subscriptions/{id}/refresh` | 托管订阅同步、流量卡提取与快照防漂移锁定 |
| **席位与风控** | `PUT /api/seats/{id}`、`POST /api/seats/{id}/{takeover,launch,restart,check-country,verify-tunnel,risk-check}` | 独立代理/中转/备用/省流配置、一键接管、受控启动与 **一键 5 维防泄露体检** |
| **多应用账号池** | `GET /api/accounts/platforms`、`GET /api/accounts/{platform}`、`POST /api/accounts/{platform}/{id}/{refresh,switch}` | 全 20 平台 OAuth / 本机捕获 / 导入、配额刷新与一键原子切号 |
| **多开与隔离** | `GET/POST /api/instances`、`POST /api/instances/{id}/launch`、`GET/PUT /api/isolation` | 独立配置目录多开隔离、物理网卡锁定、防 WebRTC 与时区设置 |
| **用量与同步** | `GET /api/stats/dashboard`、`POST /api/stats/quota-refresh`、`POST /api/webdav/{test,push,pull}` | 免解密用量统计、官方实时配额刷新与 WebDAV AES-256-GCM 加密同步 |
| **升级与维护** | `GET /api/system/update-check`、`POST /api/system/upgrade`、`POST /api/maintenance/cleanup` | 官方白名单更新检测、SHA-256 校验覆盖升级与失效备份清理 |

</details>

---

## ❓ 常见问题 FAQ

<details>
<summary><strong>1. 为什么我已经配好线路了，但直接从桌面打开 AI 软件却没有走独立代理？</strong></summary>

因为 Agent Proxy Hub **不修改系统全局代理、也不安装 TUN 虚拟网卡**，不会劫持未经本软件启动的普通进程。请确保：
1. 在本软件中点击 **「一键接管」**（如需），并彻底关闭此前已在后台运行的该应用（含系统托盘图标）；
2. **始终从 Agent Proxy Hub 点击「专线启动」**（或使用本软件生成的隔离终端脚本 / `aph launch <seatId>`）启动对应 AI 应用；
3. 启动后可在右侧检视栏查看「实时吞吐」与「近期穿透连接审计」，确认流量已走独立专线。

</details>

<details>
<summary><strong>2. 和 Clash / Clash Verge / Mihomo / Surge 同时开会冲突吗？</strong></summary>

**完全不会冲突。** Agent Proxy Hub 永远不会改写系统全局代理或你的 Clash 规则，而是通过操作系统底层 Socket 接口直绑物理网卡，自动绕过 `Wintun / Mihomo / utun` 等虚拟隧道网卡。你可以继续用 Clash 刷网页、看视频，同时让各款 AI 工具各自走纯净独立住宅出口。

</details>

<details>
<summary><strong>3. 开启「席位省流智能分流」会不会把 Claude / ChatGPT 的登录或对话流量误分到机房节点？</strong></summary>

**绝对不会。** 省流分流引擎内置严格的白名单与硬锁定规则：`openai.com`、`chatgpt.com`、`anthropic.com`、`claude.ai`、`googleapis.com`、`cursor.com`、`windsurf.com`、`auth0.com`、`stripe.com`、`challenges.cloudflare.com` 等所有 AI 核心推理、账号认证与风控挑战域名**永远强制死锁在主纯净住宅线路**；仅 GitHub、npm、PyPI、crates.io、插件市场、Docker、HuggingFace 等明确的高带宽开发下载域名会被分流至你指定的机房节点。

</details>

<details>
<summary><strong>4. 多账号一键切换会不会导致 Refresh Token 被上游吊销失效？</strong></summary>

软件针对多号切换做了 **4 重 Refresh Token 防失效工程加固**：① 单账号刷新互斥锁防止并发撞车；② Access Token 距过期大于 5 分钟时直接懒复用不消耗 RT；③ 刷新前自动吸收本机刚轮换的新 RT，刷新后原子回写本机凭据防旧 RT 重放；④ 休眠账号支持 7 天低频经绑定出口保活，待命号配额刷新周期可在设置中按需调整（默认仅走 7 天保活，也可设为 30m / 1h / 3h / 6h / 12h / 24h）。

</details>

<details>
<summary><strong>5. 如何组合使用「5 维线路评分」与「出口国家硬门禁」最大化防封号？</strong></summary>

1. 先在 **「独立线路池」** 点击 **「纯净度体检」**，挑选 **S 级（原生住宅 ISP）** 或高分 **A 级** 节点绑定主力 AI 席位，并确保不同高敏账号不共用同一个公网出口 IP；
2. 如果静态住宅直连慢，为该席位叠加一个高速 **「前置中转」**（如港/日 CN2），再为下载依赖配置 **「省流分流」** 机房节点；
3. 在右侧检视栏锁定 **「出口国家门禁」**（如 `US / JP`）并点击 **「一键 5 维防泄露体检」**，全部通过后经由本软件 **「专线启动」** 使用。

</details>

---

## 📈 Star History

<div align="center">
  <a href="https://star-history.com/#HeyoCode/Agent_Proxy_Hub&Date">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date&theme=dark" />
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date" />
      <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=HeyoCode/Agent_Proxy_Hub&type=Date" width="760" />
    </picture>
  </a>
</div>

---

## 📜 开源许可协议（非商用）

本项目采用 [**PolyForm Noncommercial License 1.0.0**](LICENSE) 非商业用途开源协议发布：

- ✅ **允许**：个人学习、研究、测试、日常非商业自用，以及在保留本协议声明前提下的非商业开源二次修改与分享；
- ❌ **禁止**：未经作者（[@HeyoCode](https://github.com/HeyoCode)）书面授权，禁止用于任何形式的商业售卖、付费套壳分发、商业 SaaS 托管、打包进商业软件或企业内部商业用途。

---

<div align="center">
  <sub>Crafted with precision by <a href="https://github.com/HeyoCode">@HeyoCode</a> · 基于 PolyForm Noncommercial 1.0.0 协议开放 · 欢迎点一颗 ⭐ Star</sub>
</div>
