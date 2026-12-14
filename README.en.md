<div align="center">

<img src="assets/icon.svg" alt="Agent Proxy Hub Logo" width="84" height="84" />

# Agent Proxy Hub

<p>
  <a href="README.md">简体中文</a> •
  <strong>English</strong> •
  <a href="README.ru.md">Русский</a>
</p>

**TUN-Free Cross-Platform Per-App AI Proxy Gateway · 1-Click 5D Proxy Risk Shield · 1-Click Multi-Account Switcher for 22 AI Apps**

*Rebuilt natively with **Rust + Tauri v2** (zero .NET runtime, ~5.6–7 MB installer). Give **22 AI apps** — Claude, ChatGPT / Codex, Antigravity, Cursor, Windsurf, Kiro, VS Code Copilot, Zed, Trae, CodeBuddy, and more — their own isolated clean residential exit IPs. Combines **TUN-free per-app proxying, 1-click 5-dimension proxy purity scoring & anti-leak check, 1-click multi-account switching across all platforms, dual-hop relay chaining, and smart bandwidth-saving traffic splitting** to stop account bans, throttling, Cloudflare 1020, and Clash IP cross-contamination.*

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
  <img src="https://img.shields.io/badge/Zero_MITM-TLS%201.3%20End--to--End-059669?style=flat-square" alt="Zero MITM" />
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/License-PolyForm%20Noncommercial%201.0.0-E11D48?style=flat-square" alt="PolyForm Noncommercial 1.0.0" />
  </a>
</p>

<p>
  <a href="#-official-downloads">Downloads</a> •
  <a href="#-important-launch-apps-via-agent-proxy-hub">Must-Read Launch Guide</a> •
  <a href="#-why-agent-proxy-hub">Key Advantages</a> •
  <a href="#-country-guard--5d-purity-scoring">5D Anti-Ban Shield</a> •
  <a href="#-tun-free-hardware-egress--smart-split-architecture">Architecture</a> •
  <a href="#-supported-ai-apps--isolated-ports-22-apps">22 AI Apps</a> •
  <a href="#-screenshots">Screenshots</a> •
  <a href="#-quick-start-in-3-steps">Quick Start</a> •
  <a href="#-build-from-source--local-api">Build &amp; API</a> •
  <a href="#-faq">FAQ</a> •
  <a href="CHANGELOG.md">Changelog</a>
</p>

</div>

---

## 📥 Official Downloads

Always download installers from the **official GitHub Releases** page — never use untrusted third-party mirrors:

- **Latest Release**: 👉 [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest)
- **All Releases Archive**: 👉 [**All Releases**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases)

| Platform | Official Installer Asset | Size / Runtime | Highlights |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11 (x64)** | `AgentProxyHub-Setup-v<version>-win-x64.exe` | **~6.3 MB** · Zero .NET | Per-user install without admin rights, bundles `aph.exe` CLI, supports `/PORTABLE=1` portable mode, silent tray autostart, and **in-app 1-click SHA-256 verified auto-upgrade** |
| **macOS (Apple Silicon)** | `AgentProxyHub-v<version>-macos-arm64.dmg` | **~8.3 MB** · Native arm64 | Native menu-bar tray & desktop host, bundles `aph` CLI, drag to `Applications` to run (if Gatekeeper blocks on first launch, run `xattr -cr /Applications/AgentProxyHub.app`) |
| **Integrity Checksums** | `SHA256SUMS.txt` | Published per release | Verify SHA-256 digests before installation |

> [!TIP]
> Existing users (`v0.8.x` and `v2.x`) can upgrade directly via the built-in **Auto-Update & 1-Click In-Place Upgrade** — all proxy nodes, multi-account vaults, encrypted credentials, and settings are preserved seamlessly.

---

## 🚨 Important: Launch Apps via Agent Proxy Hub

> [!CAUTION]
> **CRITICAL REQUIREMENT: You MUST launch your AI apps through Agent Proxy Hub for per-app isolated proxying and anti-leak protections to take effect!**
>
> Because Agent Proxy Hub is intentionally **TUN-free**, **never modifies OS global proxy settings**, and **never hijacks unrelated system traffic**:
> - ❌ **Launching directly from desktop shortcuts / Start Menu / a normal terminal**: The app will NOT automatically attach to its isolated proxy port. Traffic will fall back to your default network or shared Clash / Mihomo node — **isolated proxying will not work and may expose you to IP cross-contamination risk**.
> - ✅ **How to launch properly (pick any)**:
>   1. **Click "Launch via Dedicated Line" (专线启动) inside Agent Proxy Hub** (dashboard or tray quick panel), or run `aph launch <seatId>`;
>   2. **For desktop IDEs & clients**: After clicking **"1-Click Takeover"**, if the app was already running, **fully quit all existing instances first (including system tray background processes)**, then launch/restart it from Agent Proxy Hub so every child process and `language_server` routes 100% through the dedicated port;
>   3. **For CLI agents (Claude Code / Codex / Gemini CLI, etc.) and multi-profile instances**: Always open the controlled terminal via **Agent Proxy Hub's launch button** or its generated **isolated launch script** instead of running commands in a plain terminal.

Why launching through Agent Proxy Hub matters — every managed launch automatically chains 4 safeguards:

| Launch Safeguard | Direct Desktop Launch | Launched via Agent Proxy Hub |
| :--- | :---: | :---: |
| **1. Pre-launch Country Hard Guard** | ❌ No verification; wrong region exposed on first packet | ✅ Real-traffic exit country verification before launch; hard-blocks on drift or offline node |
| **2. Per-App Isolated Mixed Port Injection** | ❌ Uses OS proxy / shared Clash IP across all tools | ✅ Binds dedicated `:17891–17912` (or `:17920+` multi-profile) port per app |
| **3. WebRTC Leak Blocking & Timezone Alignment** | ❌ Real IP may leak via UDP / timezone mismatches exit IP | ✅ Auto-injects `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` & matching `TZ` |
| **4. Physical NIC Direct Binding + Fail-Close** | ❌ May silently fall back to local ISP on disconnect | ✅ Bypasses Clash TUN completely; Fail-Close kill switch never leaks your real IP |

---

## ✨ Why Agent Proxy Hub

### Side-by-Side Comparison

| Pain Point | Traditional Clash / Mihomo / Global TUN | Agent Proxy Hub |
| :--- | :--- | :--- |
| **Daily browsing vs. AI isolation** | Global proxy or TUN affects browsers, games, and work apps | **TUN-free per-app proxy**: OS socket binds directly to physical NIC; zero conflict with Clash / Surge |
| **Multi-app & multi-account separation** | All AI tools share one exit IP; one flag risks linked bans | **22 dedicated app ports + `:17920+` multi-profile isolation + 1-click multi-account switcher** |
| **Proxy IP reputation & risk control** | Blind node picking hits datacenter/blacklisted IPs or CF 1020 | **1-click 5D purity scoring + 1-click 5D anti-leak risk check + Country Hard Guard** |
| **Slow residential IPs / unstable links** | Direct residential hops lag or drop without recovery | **Dual-hop high-speed relay + explicit fallback failover + 5-min silent health probe** |
| **Expensive residential bandwidth** | `npm / pip / git / docker` drain costly residential traffic | **Per-seat Smart Dev Traffic Split**: locks AI core on residential, offloads dev downloads to DC |
| **Footprint & setup overhead** | Complex rule sets or heavy background memory usage | **Native Rust + Tauri v2 engine**, ~5.6–7 MB installer, instant startup & low RAM/CPU |

---

### Six Core Advantages

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>🛡️ 1. TUN-Free Isolated Proxy · Physical NIC Binding</h3>
      <p><strong>No virtual TUN driver, no OS proxy edits, no admin rights required.</strong> Binds upstream sockets directly to your physical Ethernet/Wi-Fi adapter (Windows <code>IP_UNICAST_IF</code>, macOS <code>IP_BOUND_IF</code>), automatically bypassing <code>Wintun / Mihomo / Clash / utun / Tailscale / VMware</code>. Includes <strong>TLS SNI recovery</strong>, <strong>physical-NIC encrypted DoH</strong>, <strong>Fake-IP (<code>198.18.0.0/15</code>) stripping</strong>, and a strict <strong>Fail-Close kill switch</strong>.</p>
    </td>
    <td width="50%" valign="top">
      <h3>🎯 2. 1-Click 5D Proxy Scoring &amp; Anti-Leak Audit</h3>
      <p><strong>Works out of the box with zero API keys.</strong> Aggregates <code>proxycheck.io</code> + <strong>Spamhaus ZEN DNSBL</strong> + AliDNS DoH PTR + <code>PeeringDB</code> + <code>RIPEstat</code> (optional <code>IPQS</code> / <code>ipapi.is</code>) into a <strong>0–100 (S/A/B/C) 5-dimension purity score</strong>. Detects spoofed ISP claims, datacenter/VPN exits, cross-border announced IPs, and same-IP multi-seat collisions with <strong>1-click "Switch to Clean Line"</strong>, plus a per-seat <strong>1-click 5D anti-leak risk check</strong>.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>🔄 3. 1-Click Multi-Account Switching &amp; Multi-Profile Isolation</h3>
      <p>Unified multi-account pool covering <strong>20 platforms / 22 AI seats</strong> (Antigravity, Claude Code, Codex, Gemini CLI, Cursor, Copilot, Kiro, Windsurf, Zed, Trae, CodeBuddy, and 9 CLIs) with OAuth, local capture, bulk import, and <strong>atomic 1-click account switching</strong>. Built-in <strong>4-layer Refresh Token anti-revocation protection</strong> (per-account mutex, lazy refresh, atomic disk write-back, 7-day dormant keep-alive + configurable inactive quota refresh cadence) plus <code>:17920+</code> concurrent multi-profile isolation.</p>
    </td>
    <td width="50%" valign="top">
      <h3>🔀 4. Dual-Hop Relay Chaining &amp; Explicit Failover</h3>
      <p>Chain any seat through a <strong>Front High-Speed Relay</strong> (CN2 / Trojan / VLESS Reality / Hysteria2 / TUIC / SS-2022 / WireGuard / SOCKS5 / HTTP) into a <strong>Clean Static Residential Exit</strong> — fast latency meets native residential reputation. Configure an <strong>Explicit Fallback (<code>FallbackNodeId</code>)</strong> for automatic failover (Primary → Fallback → Top 3 in group), backed by 10-sample <strong>P95 jitter &amp; packet loss tracking</strong>, <strong>5-minute silent probing</strong>, and <strong>subscription snapshot drift-locking</strong>.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>💸 5. Smart Dev Traffic Split · Save Residential Bandwidth</h3>
      <p>Assign an optional <strong>Dev Split Node</strong> per seat: AI core and authentication domains (OpenAI, ChatGPT, Anthropic, Claude, Google, Cursor, Windsurf, Grok, Auth0, Stripe, Cloudflare challenges) are <strong>hard-locked to your clean residential line</strong>, while heavy developer downloads (<code>GitHub / npm / PyPI / crates.io / VS Code Marketplace / Docker / HuggingFace / Homebrew</code>) are automatically offloaded to a fast, cheap datacenter node — <strong>saving residential quota and speeding up package installs without compromising risk control</strong>.</p>
    </td>
    <td width="50%" valign="top">
      <h3>⚡ 6. Lightweight Rust Native App &amp; Zero-MITM Usage Telemetry</h3>
      <p>Pure <strong>Rust + Tauri v2</strong> architecture (~5.6–7 MB installer, minimal standby RAM/CPU) with frameless window, tray quick panel, always-on-top mini monitor, 1-click Privacy Shield masking, <code>aph</code> CLI, Remote-SSH tunnel generator, and <strong>AES-256-GCM WebDAV cloud sync</strong>. Reads local logs with zero MITM decryption to display pure subscription usage, 512K/1M context gauges, official 5h/7d quota windows, workspace leaderboards, and a 365-day activity heatmap.</p>
    </td>
  </tr>
</table>

---

## 🛡️ Country Guard × 5D Purity Scoring

<p align="center">
  <img src="docs/screenshots/purity-country-guard-promo.png" alt="Agent Proxy Hub Country Hard Guard and 5-Dimension Proxy Purity Scoring Architecture" width="100%" />
</p>
<p align="center"><sub><strong>Audit Before Binding → Hard-Block Before Launch → Verify While Running</strong> · Three layers of defense against AI account bans and Cloudflare 1020</sub></p>

Relying on a single check leaves blind spots: **country alone** cannot stop polluted datacenter/VPN IPs, while **static IP scores alone** cannot prevent subscription drift or runtime DNS/WebRTC leaks. Agent Proxy Hub unifies three stages:

| Stage | Mechanism | Risk Prevented |
| :--- | :--- | :--- |
| **1. Pre-Binding Selection** | **1-Click 5D Purity Scoring (0–100 / S·A·B·C)**<br/>Zero-key `proxycheck.io` + `Spamhaus ZEN DNSBL` + DoH PTR + `PeeringDB` + `RIPEstat` (optional `IPQS` / `ipapi.is`) | Vetoes datacenter/VPN exits and spoofed PeeringDB records; separates **native residential ISPs** from high-risk IPs; flags cross-border announced IPs & same-IP collisions with **1-click "Switch to Clean Line"**. |
| **2. Pre-Launch Hard Gate** | **Exit Country Hard Guard (`ExpectedCountryCode`)** + **Managed Launch** | Even if subscription refreshes or failover drift your exit to an unsupported region, **app launch is blocked before the very first API request is sent**. |
| **3. Runtime Anti-Leak Audit** | **Per-Seat 1-Click 5D Risk Check** + **WebRTC / TZ / STUN Audit / Fail-Close** | Verifies in one shot: ① IP reputation & Spamhaus/FraudScore; ② AI endpoint reachability & CF challenge; ③ Proxy recursive DNS exit leak check; ④ Timezone / WebRTC / `TZ` consistency; ⑤ Concurrent streams, STUN (`3478`/`19302`) detection & same-IP seat collision. |

---

## 🧭 TUN-Free Hardware Egress & Smart Split Architecture

```mermaid
flowchart LR
    subgraph LAUNCH["Step 1: Launch via Agent Proxy Hub (Country Guard + WebRTC/TZ Protection)"]
        A1["Claude Code (:17891)<br/>Claude Desktop (:17895)"]
        A2["Codex CLI (:17892)<br/>ChatGPT Desktop (:17912)"]
        A3["Antigravity (:17893)<br/>Cursor / Windsurf / Kiro (:17894~17911)"]
        A4["1-Click Multi-Account Pool<br/>+ Multi-Profile Instances (:17920+)"]
    end

    subgraph CORE["Agent Proxy Hub Core (Rust + Tauri v2 · 127.0.0.1:17880)"]
        IN["Multi-Port Mixed Inbound Engine<br/>HTTP / SOCKS5 / SOCKS4 on One Port"]
        SNI["TLS SNI Recovery + Encrypted DoH<br/>Strips 198.18.x.x Fake-IP + STUN Audit"]
        SPLIT["Smart Dev Split + Failover Engine<br/>AI Core Locked to Residential · Dev Downloads to DC<br/>Primary -> Fallback -> Group · Fail-Close Kill Switch"]
        NIC["Physical NIC Socket Direct Binding<br/>Windows IP_UNICAST_IF / macOS IP_BOUND_IF"]
    end

    subgraph NET["Physical Hardware Egress (All Virtual Tunnels Bypassed)"]
        R1["Optional High-Speed Front Relay<br/>CN2 / Trojan / Reality / Hy2 / SS-2022"]
        N1["Clean Static Residential Exit<br/>AI Core & Auth Hard-Locked Here"]
        N2["Fast Datacenter Split Node<br/>GitHub / npm / PyPI / Docker / Extensions"]
    end

    TUN["Clash / Mihomo / Wintun / utun<br/>Automatically Bypassed · Zero Conflict"] -. 0 bytes routed .-x NIC

    A1 & A2 & A3 & A4 --> IN --> SNI --> SPLIT --> NIC
    NIC -->|AI Core Traffic| R1 --> N1
    NIC -->|Dev Downloads| N2

    style TUN fill:#fff1f0,stroke:#f27973,stroke-dasharray: 5 5,color:#b42318
    style NIC fill:#eef2ff,stroke:#4a56e2,color:#1e293b
    style N1 fill:#ecfdf5,stroke:#10b981,color:#065f46
    style N2 fill:#eff6ff,stroke:#3b82f6,color:#1e40af
```

---

## 🎯 Supported AI Apps & Isolated Ports (22 Apps)

> Every seat listens on a **single-port mixed inbound** (`HTTP / SOCKS5 / SOCKS4`), backs up config files automatically before patching (preserving JSONC comments), and supports 1-click lossless restore, frequency-based auto-sorting, and drag-and-drop manual ordering.

### Core Desktop & IDE Apps (12 Apps)

| Application | `seatId` | Default Port | Proxy Takeover & Managed Launch |
| :--- | :--- | :---: | :--- |
| **Claude (Code CLI)** | `claude` | `:17891` | Lossless `~/.claude/settings.json` patch + managed CLI launch + 1-click multi-account switching |
| **ChatGPT (Codex CLI)** | `chatgpt` | `:17892` | Isolated launch script & managed terminal + 1-click multi-account switching + official 5h/7d quotas |
| **Antigravity** | `agy` | `:17893` | Self-healing launcher with **150ms port probe guard** (never kills active sessions) + 1-click account switcher |
| **Cursor** | `cursor` | `:17894` | Comment-preserving `User/settings.json` patch + managed launch + atomic `state.vscdb` account switching |
| **Claude Desktop** | `claude-desktop` | `:17895` | Injects `--proxy-server` & WebRTC anti-leak flags on managed desktop launch |
| **ChatGPT Desktop** | `chatgpt-desktop` | `:17912` | Decoupled from Codex CLI; supports MSIX Store & standard installs + multi-profile isolation |
| **Windsurf** | `windsurf` | `:17906` | Comment-preserving `settings.json` patch + managed launch + OAuth 1-click account switching |
| **Kiro** | `kiro` | `:17907` | Comment-preserving `settings.json` patch + AWS OIDC multi-account switching with ban lock guard |
| **VS Code Copilot** | `vscode-copilot` | `:17908` | Comment-preserving `Code/User/settings.json` patch + GitHub Device Code multi-account switching |
| **Zed** | `zed` | `:17909` | Lossless `zed/settings.json` + env injection + RSA-OAEP encrypted multi-account switching |
| **Trae** | `trae` | `:17910` | Comment-preserving `settings.json` patch + Global/CN edition multi-account switching |
| **CodeBuddy** | `codebuddy` | `:17911` | Dual IDE `settings.json` & CLI managed launch + Global/CN multi-account switching |

### Extended CLI / Agent Matrix (10 Apps — Isolated Launch + API-Key Account Pool)

| Application | `seatId` | Default Port | Command | Application | `seatId` | Default Port | Command |
| :--- | :--- | :---: | :---: | :--- | :--- | :---: | :---: |
| **Gemini CLI** | `gemini-cli` | `:17896` | `gemini` | **Pi** | `pi` | `:17901` | `pi` |
| **Grok Build** | `grok-build` | `:17897` | `grok` | **MiniMax Code** | `minimax-code` | `:17902` | `minimax` |
| **OpenCode** | `opencode` | `:17898` | `opencode` | **Kimi Code** | `kimi-code` | `:17903` | `kimi` |
| **OpenClaw** | `openclaw` | `:17899` | `openclaw` | **DeepSeek Harness** | `deepseek-harness` | `:17904` | `deepseek` |
| **Hermes** | `hermes` | `:17900` | `hermes` | **Oh My Pi** | `oh-my-pi` | `:17905` | `omp` |

> [!IMPORTANT]
> **Remember**:
> 1. **Desktop clients & IDEs** (Antigravity, Claude Desktop, ChatGPT Desktop, Cursor, etc.): After enabling takeover, **completely exit any running instance (including the tray icon)**, then launch from Agent Proxy Hub so all processes route through the dedicated port.
> 2. **CLI tools** (Claude Code, Codex, Gemini CLI, etc.): Always launch via Agent Proxy Hub's **Launch** button or generated isolated terminal script — plain shell sessions will not inherit the isolated proxy or anti-leak variables.

---

## 🖼️ Screenshots

### 1. Main Dashboard · 22 Isolated AI Seats, Routing Orchestration & 5D Risk Check

<p align="center">
  <img src="docs/screenshots/dashboard-dark.png" alt="Agent Proxy Hub Dark Dashboard" width="100%" />
</p>
<p align="center"><sub><strong>Dark Dashboard</strong> · Physical NIC direct binding bypassing virtual tunnels, 22 isolated AI seats, and right inspector for accounts, relay/fallback/split routing, 5D risk audit, and live throughput</sub></p>

### 2. Proxy Pool · 1-Click 5D Purity Scoring, Risk Alerts & Subscription Quota Cards

<p align="center">
  <img src="docs/screenshots/nodes-pool.png" alt="Agent Proxy Hub Proxy Pool and 5D Purity Scoring" width="100%" />
</p>
<p align="center"><sub><strong>Proxy Pool</strong> · 1-click "Purity Check", inline S/A/B/C score badges with detailed 5-dimension diagnostics, Country Guard integration, and 1-click "Switch to Clean Line"</sub></p>

### 3. Zero-MITM Usage Telemetry · Pure Subscription Usage, Context Gauges & Live Quotas

<p align="center">
  <img src="docs/screenshots/usage-stats.png" alt="Agent Proxy Hub Zero-MITM Usage Stats and Quotas" width="100%" />
</p>
<p align="center"><sub><strong>Usage &amp; Quota Center</strong> · Zero MITM decryption, pure subscription mode, 512K/1M context gauges, official 5h/7d quota windows, workspace leaderboards, and 365-day activity heatmap</sub></p>

<details>
<summary>☀️ <strong>Expand: Light Mode Dashboard &amp; System Tray Quick Panel</strong></summary>
<br />
<p align="center">
  <img src="docs/screenshots/dashboard-light.png" alt="Light Mode Dashboard" width="100%" />
</p>
<p align="center">
  <img src="docs/screenshots/tray-quick-panel.png" alt="System Tray Quick Panel" width="420" />
</p>
</details>

---

## 🚀 Quick Start in 3 Steps

### Step 1: Download & Install
Download from [**GitHub Releases Latest**](https://github.com/HeyoCode/Agent_Proxy_Hub/releases/latest):
- **Windows**: Run `AgentProxyHub-Setup-v<version>-win-x64.exe` (no admin required, bundles `aph.exe`)
- **macOS**: Open `AgentProxyHub-v<version>-macos-arm64.dmg` and drag `AgentProxyHub.app` into `Applications`. Because this open-source build is ad-hoc signed without paid Apple Notarization, if macOS reports `"AgentProxyHub" is damaged` on first launch, run `xattr -cr /Applications/AgentProxyHub.app` in Terminal to clear the browser quarantine attribute.

### Step 2: Import Proxies & Run 1-Click 5D Purity Check
1. Open **Proxy Pool → Batch Import** to paste standalone residential proxies (`SOCKS5 / HTTP(S) / Trojan / SS / SS-2022 / VLESS / Hysteria2 / TUIC / WireGuard`) or managed **subscription URLs** (auto-parses Clash YAML / Base64 & traffic quota headers).
2. Click **Purity Check** in the toolbar to quickly identify **S / A grade clean residential nodes**.
3. Select your AI app on the dashboard and configure in the right inspector:
   - **Primary Exit**: Bind a clean residential node;
   - **Front Relay (Optional)**: Add a low-latency relay hop for speed + purity;
   - **Explicit Fallback (Optional)**: Set an automatic backup node;
   - **Smart Dev Split (Optional)**: Assign a cheap fast datacenter node for GitHub / npm / PyPI / Docker downloads;
   - **Country Hard Guard (Recommended)**: Lock target country (e.g., `US / JP / SG`).

### Step 3: Enable Takeover & Launch Through Agent Proxy Hub (Crucial!)
1. If the target AI app is already open, **fully quit it first** (including system tray icons);
2. Click **1-Click Takeover** (and optionally run **1-Click 5D Risk Check** to verify zero leaks);
3. Click **Launch** inside Agent Proxy Hub (or switch accounts in **Multi-Account Pool** and launch) — live throughput and SNI connection audits will appear immediately in the right inspector.

<details>
<summary>⌨️ <strong><code>aph</code> CLI &amp; Remote-SSH Quick Reference</strong></summary>

```powershell
# Inspect gateway status, locked physical NIC, and active seats
aph status --json

# List all 22 seats and port / failover bindings
aph seats

# Bind primary node with explicit fallback and front relay
aph bind agy <primaryNodeId> --fallback <backupNodeId> --relay <relayNodeId>

# Verify connectivity and run 5D purity scoring
aph verify --all
aph purity --all

# Enable takeover and launch the app via Agent Proxy Hub (recommended)
aph takeover cursor on
aph launch cursor

# Reset per-seat usage checkpoint, check/apply auto-upgrade, clean stale backups
aph reset-since claude
aph update --upgrade
aph cleanup --json
```

```bash
# Remote-SSH reverse tunnel (let remote server CLI reuse your local isolated exit)
ssh -N -R 127.0.0.1:17891:127.0.0.1:17891 dev@your-remote-server
```

</details>

<details>
<summary>📋 <strong>Supported Proxy Import Formats (Auto-Detects L1/L2, Deduplication &amp; IPv6)</strong></summary>

```text
# L1 Native Rust Engine (Zero external dependencies)
socks5://user1:pass1@38.154.227.14:1080#US-Residential-01
http://user2:pass2@104.221.88.19:8080#US-Dedicated-HTTP
https://user3:pass3@proxy.example.com:443#JP-TLS-Line
trojan://your-password@hk.example.com:443?sni=hk.example.com#HK-CN2-Trojan-Relay
ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ=@jp.example.com:8388#JP-SS-Relay

# L2 Modern Protocols (On-demand sing-box sidecar, physical-NIC bound + encrypted DoH)
vless://uuid@example.com:443?security=reality&sni=www.apple.com&pbk=xxx&sid=01#JP-Reality
hysteria2://auth@hy2.example.com:443/?sni=hy2.example.com#US-Hy2-Fast
tuic://uuid:pass@tuic.example.com:443?congestion_control=bbr#SG-TUIC
wireguard://privkey@wg.example.com:51820?publickey=pubkey&address=10.0.0.2/32#Home-WG

# Colon shorthand & bracketed IPv6
133.167.44.91:10808:agy:jp999#JP-NTT-03
socks5://u6:p6@[2001:db8::1]:1080#IPv6-DualStack
```

</details>

---

## 🛠️ Build from Source & Local API

### Workspace Layout (Rust + Tauri v2)

```text
Agent_Proxy_Hub/
├── Cargo.toml                          # Rust 2024 workspace manifest
├── CHANGELOG.md                        # Release history & notes
├── LICENSE                             # PolyForm Noncommercial 1.0.0
├── crates/
│   ├── aph-core/                       # State models, DPAPI/AES-256-GCM vault, logs, updater & WebDAV sync
│   ├── aph-net/                        # Physical NIC binding, mixed proxy, dev split, 5D purity & sing-box sidecar
│   ├── aph-apps/                       # 22-app takeover/launcher, multi-profile isolation & 20-platform account switcher
│   ├── aph-telemetry/                  # Zero-MITM log/SQLite telemetry, pricing & official 5h/7d quota engine
│   ├── aph-host/                       # Axum 0.8 loopback REST API + /ws/events real-time push (127.0.0.1:17880)
│   └── aph-cli/                        # Standalone aph CLI (no_proxy loopback client)
├── src-tauri/                          # Tauri v2 native window, system tray & floating monitor host
├── web/                                # React 19 + TypeScript 5.7 + Vite 6 frontend
├── installer/                          # Windows Inno Setup 6 & macOS DMG packaging scripts
└── docs/screenshots/                   # README visual assets
```

### Build, Test & Run

```powershell
# 1. Build frontend assets (outputs to web/dist)
pnpm --dir web install --frozen-lockfile
pnpm --dir web build

# 2. Run the full Rust workspace test suite
cargo test --workspace

# 3. Launch the native desktop app (Tauri v2 + Rust)
cargo run --release -p agent-proxy-hub

# 4. Or run the standalone aph CLI
cargo run --release -p aph-cli -- status --json
```

<details>
<summary>📦 <strong>Package Windows Installer / macOS Apple Silicon DMG</strong></summary>

```powershell
# Windows single-file installer (requires Inno Setup 6)
powershell -ExecutionPolicy Bypass -File .\installer\windows\build-installer-rust.ps1 -Version 2.6.3
```

```bash
# macOS Apple Silicon DMG (also supports cross-compilation from Intel Mac)
chmod +x installer/macos/build-dmg-rust.sh
./installer/macos/build-dmg-rust.sh aarch64-apple-darwin 2.6.3
```

</details>

<details>
<summary>🔌 <strong>Local REST API Overview (<code>127.0.0.1:17880</code>, protected by loopback Host / Origin guard)</strong></summary>

| Group | Example Endpoints | Description |
| :--- | :--- | :--- |
| **Health & Push** | `GET /api/health`, `WS /ws/events`, `GET /api/overview` | Zero-overhead health probe, live WebSocket push & full snapshot |
| **Nodes & Purity** | `POST /api/nodes/{batch-import,verify-all,purity-all}`, `POST /api/nodes/{id}/{verify,purity}` | Multi-protocol import, direct verification & 5D purity scoring |
| **Subscriptions** | `GET/POST /api/subscriptions`, `POST /api/subscriptions/{id}/refresh` | Managed subscription sync, quota parsing & snapshot drift-lock |
| **Seats & Risk** | `PUT /api/seats/{id}`, `POST /api/seats/{id}/{takeover,launch,restart,check-country,verify-tunnel,risk-check}` | Proxy/relay/fallback/split routing, takeover, managed launch & **1-click 5D anti-leak risk check** |
| **Accounts Pool** | `GET /api/accounts/platforms`, `GET /api/accounts/{platform}`, `POST /api/accounts/{platform}/{id}/{refresh,switch}` | 20-platform OAuth/capture/import, quota refresh & atomic 1-click switching |
| **Isolation** | `GET/POST /api/instances`, `POST /api/instances/{id}/launch`, `GET/PUT /api/isolation` | Multi-profile isolation, physical NIC lock, WebRTC & timezone controls |
| **Stats & Sync** | `GET /api/stats/dashboard`, `POST /api/stats/quota-refresh`, `POST /api/webdav/{test,push,pull}` | Zero-MITM usage stats, live quotas & AES-256-GCM WebDAV sync |
| **Updates** | `GET /api/system/update-check`, `POST /api/system/upgrade`, `POST /api/maintenance/cleanup` | Whitelisted GitHub update check, SHA-256 upgrade & backup cleanup |

</details>

---

## ❓ FAQ

<details>
<summary><strong>1. I configured a proxy node, so why isn't my AI app using the isolated proxy when I open it from the desktop?</strong></summary>

Because Agent Proxy Hub **never edits system-wide proxy settings or installs a TUN adapter**, apps launched normally from the desktop or a plain terminal will not automatically attach to its isolated ports. Always:
1. Enable **1-Click Takeover** (where applicable) and **fully exit any running background/tray instance** of the app;
2. **Launch the app from Agent Proxy Hub** (via the Launch button, generated isolated script, or `aph launch <seatId>`);
3. Check the right inspector's live throughput and recent SNI connections to confirm traffic is flowing through your dedicated line.

</details>

<details>
<summary><strong>2. Will this conflict with Clash / Clash Verge / Mihomo / Surge?</strong></summary>

**Never.** Agent Proxy Hub does not touch Windows/macOS global proxy settings or your Clash configuration. It binds upstream sockets directly to your physical NIC, completely bypassing `Wintun / Mihomo / utun` virtual adapters so daily browsing and isolated AI tools coexist peacefully.

</details>

<details>
<summary><strong>3. Could Smart Dev Traffic Split accidentally send Claude / ChatGPT login or chat requests to a datacenter node?</strong></summary>

**No.** Core AI inference, auth, and anti-bot domains (`openai.com`, `chatgpt.com`, `anthropic.com`, `claude.ai`, `googleapis.com`, `cursor.com`, `windsurf.com`, `auth0.com`, `stripe.com`, `challenges.cloudflare.com`, etc.) are **hard-locked to your primary clean residential line**. Only explicitly allowlisted high-bandwidth developer domains (GitHub, npm, PyPI, crates.io, extension marketplaces, Docker, HuggingFace, etc.) are split to your datacenter node.

</details>

<details>
<summary><strong>4. Will 1-click multi-account switching cause Refresh Tokens to get revoked?</strong></summary>

Agent Proxy Hub applies **4-layer Refresh Token protection**: ① per-account refresh mutex prevents concurrent token rotation races; ② lazy refresh reuses valid access tokens (>5 min remaining) without burning RTs; ③ absorbs newly rotated local CLI RTs before refreshing and atomically writes back rotated RTs to disk; ④ 7-day dormant keep-alive heartbeats via bound exits plus configurable low-frequency quota refresh for inactive accounts (`7-day keep-alive only` / `30m` / `1h` / `3h` / `6h` / `12h` / `24h`).

</details>

<details>
<summary><strong>5. What is the best setup to minimize Claude / ChatGPT bans and Cloudflare 1020 blocks?</strong></summary>

1. Run **Purity Check** in Proxy Pool and bind **Grade S (native residential ISP)** or clean **Grade A** nodes to high-sensitivity AI seats without sharing the same exit IP across accounts;
2. If your residential exit is slow, pair it with a fast **Front Relay** (e.g., HK/JP CN2) and assign a **Smart Dev Split** node for package downloads;
3. Lock the **Country Hard Guard** (e.g., `US` / `JP`), run **1-Click 5D Risk Check**, and always launch the app through Agent Proxy Hub.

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

## 📜 License (Noncommercial)

Released under the [**PolyForm Noncommercial License 1.0.0**](LICENSE):

- ✅ **Permitted**: Personal learning, research, testing, daily noncommercial use, and noncommercial open-source modification/sharing while retaining this license notice.
- ❌ **Prohibited**: Any commercial sale, paid repackaging/redistribution, commercial SaaS hosting, bundling into commercial software, or internal enterprise commercial use without prior written permission from the author ([@HeyoCode](https://github.com/HeyoCode)).

---

<div align="center">
  <sub>Crafted with precision by <a href="https://github.com/HeyoCode">@HeyoCode</a> · Open-sourced under PolyForm Noncommercial 1.0.0 · Leave a ⭐ Star if it helps!</sub>
</div>
