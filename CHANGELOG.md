# Changelog

All notable changes to **Agent Proxy Hub** are documented in this file.

## [v2.9.4] - 2026-12-28

### ✨ 账号卡片新增会员到期时间、行内快捷设置与跨端同步/导出支持
- **账号卡片与编辑弹窗全面支持会员到期时间管理**：
  - 在 Antigravity 及多应用账号池卡片中新增紧凑统一的「会员到期时间」信息行，自动按剩余天数切换充足（绿）、正常（靛）、7 天临期预警（琥珀）与今日到期 / 已过期（珊瑚红）四档视觉状态；支持卡片原地点击直接设置日期、`+1月` / `+1年` 快捷顺延、回车保存与一键清空，并在保存失败时保留编辑草稿不丢输入。
  - 在账号编辑弹窗同步开放会员到期时间字段，仅在日期实际变更时提交覆盖（避免误固化上游自动同步值），同步完善中 / 英 / 俄三语词条与深浅色主题适配，并支持按到期日期检索筛选。
- **全链路持久化校验、防复活清空与 WebDAV / 备份包无损流转**：
  - 后端新增标准 `YYYY-MM-DD` 会员到期字段与严格日历格式校验（拒绝非法日期、带符号数字与畸形后缀，统一 RFC3339 与时间戳 UTC 口径）；显式清空后写入防复活屏蔽标记，后续自动刷新不再覆回旧自动日期。
  - 补齐 Codex JWT `chatgpt_subscription_active_until` 在捕获、导入、OAuth、刷新及跨平台包回导全路径自动提取，WebDAV 同步合并无损保留本机到期时间（含 API Key 账号），JSON / `.aphbak` 加密备份支持对称导回，CSV 台账同步新增「会员到期」列。

---

## [v2.9.3] - 2026-12-24

### ✨ 多平台外部导出包兼容、Claude 导入增强与 Gemini CLI 独立 OAuth 刷新加固
- **兼容外部多平台凭据导出包与 Codex 标准 `auth.json`**：
  - 新增外部 `accounts[].credentials` 多平台导出包自动识别与跨平台分发导入，保留原始平台校验、严格在线验活与 `api_base_url` 安全门禁，并消除非 RT 刷新平台（Cursor / Copilot / Windsurf / Zed / Trae）校验失败时的假阳性 `valid` 标记。
  - 优化 Codex `~/.codex/auth.json` 读写（补齐 `auth_mode` 与 JWT 过期时间/订阅等级解析），同步完善前端单平台/跨平台导入提示与三语说明。
- **扩展 Claude Code 导入与本地识别兼容**：
  - 新增兼容 `~/.claude.json`（`primaryApiKey`）与 `~/.claude/settings.json`（`env` 内 `ANTHROPIC_API_KEY` / `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_BASE_URL` / `ANTHROPIC_MODEL`）直接导入及本地兜底扫描，切换写盘时仍遵循新版 `~/.claude/settings.json` 规范。
- **Gemini CLI 独立 OAuth 客户端探测与防串号刷新闭环**：
  - 遵循零第三方 `client_secret` 硬编码原则，支持按环境变量、`~/.agent-proxy-hub/gemini_cli_oauth_client.json` / `~/.gemini/oauth_client.json` 及本机 `@google/gemini-cli`（含 Windows 含空格 shim、pnpm 符号链接及进程级缓存）自动发现专属客户端，并补齐标准 `expiry_date` 解析与 `refresh_token` 轮换回写。
  - 全面隔离 Gemini CLI 与 Antigravity 的 OAuth 凭据与授权 Scope（`cloud-platform / userinfo / openid`），新增 `id_token.aud` 精确匹配门禁：缺少匹配客户端时直接明确提示而不拿 Antigravity 客户端盲刷，彻底杜绝健康账号误标 `revoked` 及跨客户端重复试探。

---

## [v2.9.2] - 2026-12-19

### ✨ 独立线路池排序与验真增强、Antigravity Unified 切号修复、出口离线主动预警及全链路安全加固
- **独立线路池智能排序、导入验真优化与订阅联动清理**：
  - 新增「综合推荐」默认排序与表头点击排序（名称、协议、真实出口纯净度、AI 可达性、延迟）双向联动，排序期间自动保持物理网卡直出通道固定置顶。
  - 优化线路导入后的自动验真、真实出口 IP 探测与纯净度评分流程，显著提升节点可用性与评分数据准确性；删除订阅链接时支持联动批量删除其归属节点。
- **修复 Antigravity Unified Session 切号失败与出口线路离线四层主动预警**：
  - 兼容新版 Antigravity Unified Session 凭据格式（`gemini:antigravity-unified` 与 `jetski-standalone-oauth-token-unified` 双写与优先读取），补全 `agy-desktop-helper`/`rtc` 进程清理与退出确认，并支持离线席位自动容灾及专属离线节点 `502` 明确报错。
  - 构建出口线路离线四层主动预警体系（顶部横幅、账号池与右侧检视器高亮提示、应用接管页节点异常状态及切号容灾 Toast），多平台账号池同步接入离线席位容灾并在过期 OAuth 令牌离线续期失败时显式返回错误，不再静默吞错。
- **全项目安全加固与遥测性能优化**：
  - 为本地控制面 API 全面引入 `X-APH-Token` 会话鉴权、严格 CSP 与 `withGlobalTauri: false` 桌面隔离，收紧 Tauri 桥接窗口标签/Origin 校验及外部链接协议白名单。
  - 强化 WebDAV 同步安全（强制 12 位新口令且向下兼容解密、公网强制 HTTPS、32MB 流式上限、Pull 剥离宿主机本地路径/命令与并发互斥锁）；补齐上游环回/私网 SSRF 防护、端口独占绑定与流式增量日志扫描。

---

## [v2.9.1] - 2026-12-14

### 🔧 修复 macOS Apple Silicon 安装包「已损坏，无法打开」并完善标准 DMG 体验
- **修复 `.app` Bundle 密封规范与由内向外 Ad-hoc 代码签名**：
  - 将前端静态资源从违规的 `Contents/MacOS/wwwroot` 迁至 Apple 官方标准的 `Contents/Resources/wwwroot`，并在 Rust 宿主 `resolve_wwwroot` 中原生优先兼容探测，彻底消除 Gatekeeper 对非代码资源混入 `Contents/MacOS/` 的损坏判定。
  - 在构建期自动清理扩展属性并按由内向外顺序对 `aph` CLI、`AgentProxyHub` 主程序及整个 `AgentProxyHub.app` 执行 `codesign --force --sign -`，加入 `codesign --verify --deep --strict --verbose=2` 强制校验门禁。
- **补全原生高清应用图标与标准拖拽式 DMG 布局**：
  - 构建期使用 `sips` + `iconutil` 自动生成多分辨率 `AppIcon.icns` 并补齐 `Info.plist` 元数据（`CFBundleIconFile`、`CFBundlePackageType`、`LSMinimumSystemVersion` 与三语本地化声明）。
  - 通过独立 `dmg-staging` 目录（`ditto` 保签名复制复检）生成 DMG，内置 `Applications` 快捷方式与中/英/俄三语《首次安装必读》，并在 Release 说明与三语 README 中补充首次去隔离命令指引。

---

## [v2.9.0] - 2026-12-12

### 🌍 全面适配英语（English）与俄语（Русский）全链路多语言体验
- **全量 16 个界面视图与双桌面子窗 100% 三语化**：
  - 构建零重依赖 TypeScript 编译期强类型 i18n 引擎（7 组模块化词典、1,895 个逻辑键 / 三语 5,685 项词条），覆盖控制台、右侧检视器、独立线路池、20 款多平台账号池、账号导出、应用接管、网卡隔离、用量审计、系统设置、系统托盘快捷面板（`?tray=1`）与置顶迷你悬浮窗（`?mini=1`）。
  - 左侧导航栏底部新增快捷语言切换按钮（`中 / EN / RU`）与悬浮选择层，系统设置页同步提供四态语言选择器（跟随系统 / 简体中文 / English / Русский），切换即实时跨三窗同步并持久化至后端偏好；存量老用户升级自动平滑保留简体中文，新安装默认跟随系统语言。
- **俄语专业排版与复数语法精细打磨**：
  - 按需引入 `@fontsource-variable/inter` 西里尔字体子集（仅增 2 个西里尔 `.woff2`，零冗余字集污染），升级右侧检视器 `.spec-row` 弹性网格适配俄语长词；内置 `Intl.PluralRules` 引擎完整支持俄语 4 形态（`one / few / many / other`）复数变格、本地化日期时间/配额倒计时与后端动态状态文案实时转译。
- **后端 OAuth 回调页、系统托盘与 Windows 安装向导三语联动**：
  - Antigravity 及多平台本地环回 OAuth 浏览器回调 HTML 页、`/api/system/version-jump` 升级亮点弹窗与 Tauri 原生系统托盘提示全面支持中/英/俄动态联动；Windows Inno Setup 6 安装向导同步升级为简中 / 英语 / 俄语三语向导。

---

## [v2.8.4] - 2026-12-11

### ✨ 防 7d 周配额降级丢失、动态升级亮点弹窗与高显眼接管 / 通知体验
- **双保险根治 Antigravity 账号 7d 周配额偶发丢失**：
  - `retrieveUserQuotaSummary` 遇代理瞬时超时、TLS 抖动或 `5xx` 时不再降级拉取仅含 5h 窗口的残缺 `fetchAvailableModels` 接口；同时在落盘层增设反降级覆盖守卫，已有完整 4 槽位（含 7d）的 `cloudcode_summary` 快照绝不再被残缺 2 槽位覆盖。
- **升级成功弹窗实时同步当前版本真实亮点**：
  - 编译期直接嵌入 `CHANGELOG.md` 作为单一事实源，告别写死历史旧文案；单版本升级精准展示本版更新要点，跨多版本升级自动聚合区间内全部核心更新并标注版本号。
- **显著提升「一键接管」与全局提示弹窗（Toast）可见度**：
  - 右侧栏「一键接管」从参数表中的 `24px` 灰按钮提拔至第一屏主按钮正下方的 `36px` 通栏高对比操作条（同步加大应用接管列表页按钮）。
  - 全局提示弹窗由底部暗色小胶囊升级为**顶部居中高对比语义通知卡片栈**：自动区分成功/警告/报错/提示配色与状态图标，停留时间延长至 `5s`–`8.5s`，附底部倒计时进度条、鼠标悬停暂停、右上角 `×` 手动关闭及最多 3 条堆叠。

---

## [v2.8.3] - 2026-12-09

### 🔧 修复 Antigravity 配额失真（假 100% 覆写）与多项边界同步缺陷
- **锁定 Antigravity 唯一权威配额端点，根治全 `100%` 假满额污染**：
  - 移除对独立空消费池 `cloudcode-pa.googleapis.com` 的静默配额回退，严格锁定与官方客户端一致的 `daily-cloudcode-pa.googleapis.com`；当主端点遇双跳波动或超时不可用时坚持 Fail-Close，原样保留既有真实配额快照与 `fetchedAt`，绝不覆写成全 `100%` 假满额。
  - 将瞬态网络/TLS 错误（含 `cannot decrypt peer's message`、连接重置、超时）重试次数提升至 `3` 次（退避 `250ms → 600ms`），并将 `loadCodeAssist / retrieveUserQuotaSummary / fetchAvailableModels` 单次超时放宽至 `10s / 10s / 8s`、外层总超时提至 `28s`，适配双跳与住宅代理延迟。
- **修复切号预检配额未落盘、空桶擦空与 Proto3 归零丢失**：
  - 修复一键切号 `api_switch_agy_account` 写回遗漏，切号预检拉回的最新 `quota / plan_tier / provider_meta` 立即持久化展示，不再滞留旧缓存；若 `loadCodeAssist` 成功但配额接口瞬时返回空桶，自动保留已有有效槽位与同步时间。
  - 兼容 Google Proto3 JSON 序列化在配额归零（`0%`）时省略 `remainingFraction` 的协议行为，确保准确展示 `0%` 并联动阻断同族 5h 槽位；升级 `fetchAvailableModels` 兜底模型匹配覆盖 Gemini 4（`neon / carbon / hydrogen`）主力模型。
- **对齐同步时间口径与日志真实性**：
  - 后台日志严格区分「已更新配额」与「仅续期 Token（配额暂不可用已保留旧缓存）」；前端账号卡片同步时间严格锚定 `quota.fetchedAt`，并为活跃卡片今日累计用量补充席位口径悬停提示。

---

## [v2.8.2] - 2026-12-09

### ✨ 网络前置中转全链路修复与 `sing-box detour` 原生双跳
- **升级完整双跳协议矩阵（原生 `sing-box detour` 支持 L2 → L2）**：
  - 彻底打破原「落地为 L2（VLESS / VMess / Hysteria2 / TUIC / WireGuard 等）时第一跳只能选 L1 节点」的限制：当第一跳与第二跳任意一方需要 `sing-box` 引擎时，统一编译为单实例原生 `detour` 双跳拓扑（仅在第一跳为 `WireGuard` 时保留明确协议约束），并支持多个席位共享同一第一跳节点且互不冲突。
  - 修复双跳全链路状态与防漏边界：移除第一跳或第二跳为禁用节点时的静默直连/单跳降级（严格 Fail-Close）；节点删除、订阅清理与节点禁用时自动解除/保护中转绑定并精准防漂移锁保活；实时探活、纯净度检测、国家锁定、省流分流及多开副席位全面按完整双跳链路执行。
  - 修复省流分流（`devSplit`）在 Copilot 等共享主域场景下的分流死锁，以及右侧检视器与多开实例面板的前置中转配置回显、禁用告警与快捷清理交互。
- **自定义 API 中转（Codex / Gemini / Claude / Phase 4 CLI）落盘闭环与实时检活**：
  - 补齐多平台 API Key / 自定义中转站点的配置文件原子落盘与切换回写、URL 规范化与环回安全校验，并接入真实中转连通性/鉴权实时探测，彻底消除“仅存不生效”或“假在线”盲区。

### 🧹 构建产物切换 `web/dist` 与下线旧 `.NET 10` 遗留目录
- **前端构建路径统一至 `web/dist`**：
  - 将 `web/vite.config.ts`、`src-tauri/tauri.conf.json`、`crates/aph-host` 静态资源祖先目录探测及 Windows / macOS Rust 打包脚本的构建源统一迁至 `web/dist`（安装包内运行目录仍保持 `wwwroot` 兼容覆盖升级）。
- **彻底移除已退役的旧 `.NET 10 (v0.8.9)` 源码与工作流**：
  - 删除根目录 `src/`、`tests/`、`AgentProxyHub.sln`、`macos/` 旧 Swift 宿主、旧打包脚本及 `.github/workflows/release.yml`（防止未来版本标签误触发旧 `.NET` CI），保留 `AgentProxyHub.rust.iss` 对旧版安装目录覆盖升级的清理兼容与全套跨版本密文兼容测试。

---

## [v2.8.1] - 2026-12-09

### ✨ 优化账号配额满额状态展示与本地实时倒计时
- **消除满额 100% 时一直停在 `5h00m 重置` 的视觉误导**：
  - 精准识别 Google Cloud Code 满额未消耗（`100%`）返回的满窗口惰性占位 `resetTime`（`now + 5h` / `now + 7d`）及空重置时间，前后端统一收敛为清晰的 **`满额待用`**（悬停提示「首次对话消耗后才开始启动倒计时」），并直接兼容存量旧缓存。
- **已启动消耗的倒计时按本机时钟实时推进**：
  - Antigravity 及多平台账号卡片新增每 `30 秒` 零网络开销本地时钟驱动，已开始消耗的配额倒计时（`44m 重置 → 43m 重置`）、`Token 有效` 剩余时间及「X 分钟前同步」标签均按真实时间顺滑更新，无需等待下一次后台轮询。

---

## [v2.8.0] - 2026-12-09

### ✨ Antigravity 账号验证全自动识别、多级主动提示与专线隔离沙箱一键过验
- **Cloud Code 协议层精细诊断与新号静默开通**：
  - 彻底消除 OAuth Token 刷新成功但 Cloud Code 返回 `HTTP 403` 时的「假绿灯」盲区：精准解析 `google.rpc.ErrorInfo` / `Help` 及 `loadCodeAssist` `ineligibleTiers`，自动区分为 `verify_required`（安全/手机号/年龄/条款验证）、`region_blocked`（当前出口地区受限）与 `banned`（账号停用），并对提取到的验证链接施加严格 `https://*.google.com` 白名单与命令注入清洗。
  - 新账号首次返回 `200 OK` 未分配项目但含 `allowedTiers` 时，自动经同一专属节点静默调用 `v1internal:onboardUser` 激活项目并立即拉回规范四槽位配额。
- **全自动发现 + 分级主动提示 + 切号前无损预检**：
  - 当前使用中激活号依托智能准实时流量监控秒级捕获中途触发的验证；非使用中待命号默认每 `24 小时` 错峰低频自检（存量无配额号启动即洗出，待验证号降频为每 `6 小时` 退避自愈复检防高频撞 `403`）。
  - 激活号触发验证时，主界面跨页面顶部自动弹出琥珀预警横幅（带一键 `🛡 立即专线隔离验证`），最小化时温和点亮桌面任务栏（不抢焦点）；待命号在左侧导航亮起琥珀数字角标；迷你悬浮窗与托盘面板同步预警。
  - 切号时在关闭当前 IDE 窗口**之前**自动预检目标号，命中待验证或地区受限时无损中止保护当前工作现场（二次确认仍支持强制切入）；导出 `onlyValid` 与「仅选有效号」同步排除待验证/受限账号。
- **专线隔离沙箱浏览器一键过验与同屏密码 / 2FA 联动**：
  - 新增 `POST /api/accounts/antigravity/{id}/verify-browser`：为目标账号在 `127.0.0.1:0` 启动一次性 Fail-Close 专属节点代理隧道（不改动席位配置、不占 `:17893`、离线严格返回 `502` 绝不直连、拦截环回 SSRF），以独立目录 `<hub_dir>/profiles/agy-verify/<id>` 拉起带地址栏的 Chrome / Edge / Brave 隔离窗口（不串本机 IP 与日常 Cookie）。
  - 点击卡片 `🛡 专线隔离验证` 自动展开该账号加密凭据抽屉（密码 / 辅邮 / 6 位实时 2FA 动态码，延长至 `180s` 护航隐藏）；窗口打开期间每 `8 秒` 伴随静默探测 + 关窗瞬间兜底复检，过验即自动切回绿灯与最新配额并弹出报喜提示；同步支持 `revoked` 失效号 `🛡 隔离重授权` 原位复活与 `region_blocked` 换节点自动复检。

---

## [v2.7.1] - 2026-12-08

### 🔧 修复账号导出弹窗抖动与多项导出/回导边界细节
- **彻底消除导出弹窗反复跳动与状态重置**：
  - 将 `AccountExportModal` 的范围/勾选初始化收敛为仅在弹窗从关闭变为打开的瞬间执行一次，使用稳定标量依赖键与 `useMemo` 隔离后台 WebSocket 实时状态推送，彻底消除预览区反复清空重载与 `.aphbak` 口令被重置的问题。
  - 将内容预览容器与空态/提示容器锁定为固定 `190px` 高度，切换格式、凭据级别或等待输入口令时窗口尺寸始终稳固不跳动；弹窗标题随实际导出范围动态更新。
- **完善多平台 TXT 复合列回导与系统集成**：
  - 修复 `Cursor`、`GitHub Copilot`、`Windsurf`、`Trae` 在 TXT 复合列格式（`email----token`）导回时 `access_token` / `windsurf_api_key` 识别映射问题。
  - 修复 Windows 用户名或路径含空格时「打开所在文件夹」调用 `explorer.exe /select,` 被前导引号截断导致无法精准定位文件的问题。
  - 区分弹窗实时预览与正式复制/保存落盘，避免切换导出选项向运行日志刷屏；统一收口导入弹窗关闭动作，关闭时即时清空 `.aphbak` 解密口令残留，并让卡片复选框完整支持鼠标、`Shift` 连选与键盘 `Space` 勾选。

---

## [v2.7.0] - 2026-12-08

### ✨ 多平台账号信息导出、卡片复选框多选与 `.aphbak` 加密备份闭环
- **全平台卡片常驻复选框与多选批量交互（覆盖全部 20 款账号池平台）**：
  - 所有账号卡片左上角新增常驻复选框（支持单选、`Shift + 点击` 区间连选、跨平台按账号 ID 累加勾选）；列表头部新增「全选当前列表（三态半选）/ 仅选有效号 / 导出已选 (N) / 清空选择」控制条。
  - 顶部工具栏按钮随勾选数动态切换为 `⇡ 导出账号` / `⇡ 导出已选 (N)`，单张账号卡片底部新增快捷「导出」按钮，不破坏主列表多选集。
- **四种导出格式与 100% 无损回导闭环**：
  - **标准无损 JSON (`aph-accounts-bundle-v1`)**：支持单平台或全平台完整迁移（保留 `refresh_token`、`id_token`、密码/辅邮/2FA、`provider_meta`、`extra_secrets` 及配额快照；对 `Cursor / Copilot / Zed / Trae / Windsurf` 自动保留长效 `access_token`）。
  - **单行分隔文本 (`TXT`)**：支持 `----` / `|` 复合列（`email----password----recovery_email----totp----token`）及纯令牌/Key 列表，与逐行导入解析器 100% 对称兼容。
  - **Excel 资产盘点表格 (`CSV`)**：自动写入 `UTF-8 BOM`（Windows Excel 直开中文无乱码）并内置 `= + - @ \t \r` 公式注入转义防护。
  - **口令加密备份包 (`.aphbak`)**：基于 PBKDF2-SHA256（100,000 次迭代）+ AES-256-GCM 封装 `aph-accounts-encrypted-v1` 信封；导入弹窗同步支持 `📂 读取文件`、自动检测加密包弹出解密口令框及跨平台备份包一键分发还原。
- **精细凭据分级与安全红线**：
  - 支持「完整迁移 / 仅认证令牌 / 安全脱敏台账（零凭据泄露，可选打码邮箱）」三档，导出弹窗内置防窥默认遮罩预览（隐私模式下强制锁定遮罩）。
  - `POST /api/accounts/export` 与 `POST /api/accounts/export/reveal` 强制 `Sec-Fetch-Site` 同源校验、`Cache-Control: no-store`、`is_verify_only` 只读拦截与受控下载目录原子落盘（Unix `0600` 权限，支持一键打开所在文件夹）。

---

## [v2.6.9] - 2026-12-07

### 🔧 修复 Clash Verge Service 模式下 Mihomo `SAFE_PATHS` 热重载失败问题
- **兼容 Mihomo v1.19.6+ `SAFE_PATHS` 沙箱热重载**：
  - 当 Clash Verge 以系统服务模式运行（Mihomo 工作目录被沙箱锁定在 `C:\ProgramData\clash-verge-service\users\...\runtime`）导致 `PUT /configs?force=true` 的 `path` 参数返回 `HTTP 400: path is not subpath of home directory or SAFE_PATHS` 时，自动无缝切换为官方标准 `{"path": "", "payload": "<YAML>"}` 内存热加载，同时支持「一键接管」与「还原默认」双方向毫秒级热生效。
  - 内存 `payload` 副本自动将 `external-controller-pipe` / `external-controller-unix` 对齐为当前活跃控制通道（不改磁盘原文件），防止 Clash Verge GUI 断连，并将大规则集重载超时放宽至 `8s`。
- **真事务原子回滚保护**：
  - 若热重载最终返回异常，`apply_clash_gemini_bridge` 立即将 `profiles/Script.js`、`clash-verge.yaml` 与本次新建备份文件完整回滚到写入前原状，确保零残留。

---

## [v2.6.8] - 2026-12-07

### ✨ Gemini Desktop 智能双模代理 & 使用中账号配额流量感知智能准实时刷新
- **Gemini Desktop 智能双模代理（零系统代理篡改、零官方二进制修改）**：
  - 新增 Clash Verge Rev / Mihomo / Clash Party 进程级无损热桥接器（`clash_bridge.rs`）：双条件实时感知控制面（Windows 命名管道 / Unix Socket / TCP）与数据面（系统代理指向 Clash 或 TUN 虚拟网卡在线），杜绝 Clash 后台挂起未引流时的假阳性。
  - **模式 A（Clash 活跃引流态）**：首次备份后幂等写入全局 `profiles/Script.js` 与运行时 `clash-verge.yaml`，注入 `APH-Gemini-Desktop`（`:17913`）节点、置顶防环路直连规则（`AgentProxyHub` / `sing-box` -> `DIRECT`）与 `Gemini` 进程分流规则，并经控制通道发送 `PUT /configs?force=true` 毫秒级热重载后拉起原版官方 `Gemini`；「还原默认」时精准剥离受控块并热还原。
  - **模式 B（系统纯直连态 / 多开隔离实例 / 自动降级）**：按 `Chrome > Edge > Brave` 优先级以 `--app=https://gemini.google.com` + 专属隔离 `--user-data-dir` + `--proxy-server=http://127.0.0.1:17913` + WebRTC 防泄露启动无框独立桌面容器；运行态检测、窗口唤起与优雅重启严格隔离在容器主进程 PID 上，绝不误伤日常浏览器。
  - 同步加固 `api_seat_restart` 重启自动启端口与 `sync_if_taken_over` 改端口后自动热同步。
- **使用中账号配额「流量感知智能准实时刷新」**：
  - 新增确定性流量感知状态机与 2 秒轻量内存采样守护协程：监听激活席位（含桌面端与 `:inst:*` 多开实例）下行推理流量，过滤 `< 1.5 KB` 心跳噪音，流式结束静默 `4 秒` 后自动刷新（连续长任务满 `45 秒` 兜底同步一次中间进度），空闲无对话时自动退回常规 `5 分钟` 巡检零额外心跳。
  - 严格分平台分级冷却护栏：官方高频耐受接口（Antigravity / Codex / Gemini CLI / Zed / Trae / CodeBuddy）最小间隔 `30 秒`，Usage 限流敏感接口（Claude / Cursor / Copilot / Kiro / Windsurf）最小间隔 `60 秒`，优先复用缓存 `access_token`、`try_lock_owned` 防并发撞车并服从 `429` 指数退避；待命账号绝不参与对话实时触发。
  - 设置页新增「智能准实时（推荐）」及 `1 分钟` / `2 分钟` 档位（向后兼容历史配置与 WebDAV 同步），右栏配额卡与账号池状态栏同步展示实时模式徽标。

---

## [v2.6.7] - 2026-12-07

### 🔧 修复 Gemini Desktop 无法拉起问题
- **兼容 Google Gemini 客户端命令行安全策略**：
  - 修复 `v2.6.6` 为 `Gemini Desktop` 传入 `--proxy-server` 参数触发官方客户端 `refusing to start (switch: --proxy-server)` 拦截导致无法拉起的问题。
  - 改为注入 `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` 环境变量 + `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`（及多开隔离 `--user-data-dir`），启动与一键接管脚本均移除 `--proxy-server` / `--proxy-bypass-list`，并在升级加载配置时自动迁移 `v2.6.6` 遗留启动命令。

---

## [v2.6.6] - 2026-12-07

### ✨ 新增 Gemini Desktop 独立席位 & 右侧检视栏体验打磨
- **内置 Google Gemini 桌面客户端（`Gemini Desktop` · 独立端口 `:17913`）**：
  - 全部内置 AI 应用席位扩展至 23 款，老版本升级自动无损补齐 `Gemini Desktop` 席位并纳入高敏出口纯净度守护。
  - Windows 端按语义版本自动探测最新 Electron 实进程 `%LOCALAPPDATA%\Google\Gemini\app-x.y.z\Gemini.exe`（回退根目录 `Gemini.exe` / `Programs\Gemini`），macOS 端自动适配 `/Applications/Gemini.app`，支持专线参数启动、一键接管脚本、防 WebRTC 泄露、独立配置目录多开与一键唤起主窗口。
  - 与 `Gemini CLI`（`:17896`）按可执行文件路径双向隔离进程检测与重启操作，避免误判运行态或互相误杀。
  - 新增四色星芒 + 桌面显示器角标专属品牌图标。
- **右侧检视栏交互细节优化**：
  - 程序重启后自动记忆并恢复右侧检视栏上次停驻的应用席位（`aph_last_selected_seat_id`）。
  - 移除「唤起窗口」主按钮上的 `↗` 箭头符号并将未接管态副按钮替换为极简窗口图标，界面更克制干净。

---

## [v2.6.5] - 2026-12-07

### 🖥️ 全站宽屏与最大化窗口自适应排版优化
- **控制台动态宽度 SVG 曲线与拓扑连线**：
  - `Token 消耗趋势` 曲线图改由 `ResizeObserver` 实时同步容器宽度重算 `viewBox`、数据点坐标、热区与悬浮气泡位置，宽屏/最大化下 100% 铺满卡片且圆点与字体不拉伸变形。
  - `独立分流总控` 中央拓扑 SVG 按实际容器宽度动态绘制左右 6 条折线直达两列边缘，中心六边形保持完美正圆，彻底消除最大化时的留白断层。
  - 底部 AI 席位网格在宽屏下自适应扩展为 5 列（≥1680px）/ 6 列（≥2120px）。
- **用量统计 365 天热力图与柱状图自适应**：
  - `365 天 AI 编码活跃热力图` 升级为弹性 `1fr` 周列网格 + `1:1` 等比方格，大屏下 100% 铺满卡片宽度，小屏保留 10px 最小方格与横向滚动。
  - 分时段柱状图宽度改用 `clamp(24px, 2.2vw, 38px)`，额度卡 ≥1800px 自动适配 4 列。
- **多账号池与全站明细表宽屏利用优化**：
  - 多应用账号池卡片网格 ≥1860px 自动切换为 3 列，专属出口下拉框上限放宽至 `340px`。
  - 节点池与用量统计各明细表写死的小像素 `maxWidth` 统一替换为响应式 `clamp(...)`，宽屏下完整展示长节点名、模型名、工作区路径与 ASN 信息。

---

## [v2.6.4] - 2026-12-06

### 🛡️ 修复 Antigravity 账号切号自发分裂与双号冲突不可用
- **彻底阻断切号前自动备份制造同名分裂副本**：
  - 修复 `api_switch_agy_account` 切号前备份仅比对 `refresh_token` 的缺陷：改为联合校验 RT、真实邮箱、AT 及目标账号身份；同邮箱账号已在池中时绝不重复创建「切号前自动备份原号」残缺副本，真正未收录的新本地号亦走统一 `upsert` 并继承当前席位专属出口线路。
- **启动自动合并历史分裂账号 + 刷新邮箱自愈自动去重**：
  - 新增 `deduplicate_accounts_locked`，在软件启动加载、手动/后台刷新解析出真实邮箱时自动合并同平台重复账号；优先保留健康的 `OAuth/RT` 主号、配额与节点绑定，并吸收副本独有凭据字段，严格保留多区服（Trae/CodeBuddy）、多工作区（Codex）与 API Key 独立档案。
- **强制单平台唯一「当前使用中」账号**：
  - `build_account_pool_summary`、`build_platform_pool_summary` 与后台定时刷新统一按「精确 RT > 精确 API Key > 最健康同邮箱主号」唯一匹配，根除分裂双卡同时亮起「当前使用中」与互抢刷新冲突。
- **代理瞬时 TLS 抖动重试与切号有效 AT 降级兜底**：
  - Google OAuth 经代理遇到 `cannot decrypt peer's message` / `unexpected eof` / `connection reset` 等瞬时网络异常时自动重试 1 次；切号前刷新遇非吊销类网络波动且本地 AT 剩余有效期 > 60s 时自动降级复用有效 AT 完成切号。

---

## [v2.6.3] - 2026-12-06

### ⏱️ 非使用中（待命）账号独立低频配额自动刷新
- **新增待命账号独立刷新周期配置（Antigravity + 全部多平台账号池生效）**：
  - 在 `HubUiPreferences` 新增 `inactiveAccountQuotaRefreshMinutes`（范围 `0~10080` 分钟，默认 `0` 仅走 7 天休眠保活，完全向后兼容）。
  - 系统设置中的「刷新全部账号」勾选框升级为 **「非使用中（待命）账号自动刷新周期」** 策略选择器，支持 `仅 7 天休眠保活` / `每 30 分钟` / `每 1 小时（推荐）` / `每 3 小时` / `每 6 小时` / `每 12 小时` / `每 24 小时` / `与当前使用中账号同频`。
- **低风控节流与失败退避加固**：
  - 待命账号后台同步沿用 800ms 串行节流与 AT 有效期 5 分钟懒刷新复用，避免重复消耗 Refresh Token；同步失败或上游无配额返回时自动应用最长 30 分钟退避冷却，防止 60 秒轮询空转重试。
  - 多应用账号池与 Antigravity 账号池工具栏的 `⚙ 自动刷新` 按钮同步显示当前激活号与待命号刷新周期（如 `5m / 待命1h`）。

---

## [v2.6.2] - 2026-12-06

### ✨ 多账号与应用接管交互重构 & 右侧检视栏空间释放
- **右侧检视栏移除 260px 装饰雷达图，释放核心垂直视口**：
  - 移除常驻占底的「独立出口线路池」装饰坐标雷达，收敛为极简 44px 底部出口状态微条（保留当前出口名称、实时延迟与 `+ 导入线路` 快捷入口），上方官方配额、账号、路由编排、5 维风控体检与近期穿透审计得以完整展开，大幅减少滚动。
- **「多应用账号池」前置默认展示与双页视觉打磨**：
  - 将「多应用账号池」前置为首位默认视图，与「应用接管与 CLI」互换位置并同步对齐导航标题与镜像快捷跳转。
  - 打磨「应用接管与 CLI」单行头部排版、静默降噪微操作按钮、结构化专线/吞吐栏及带集成复制栏的深色终端命令壳（支持横向滚动防参数折断）。
  - 为多平台账号切换栏增加异常琥珀色提醒点，补齐非 Antigravity 平台账号卡片的多行 `lastError` 刷新/吊销告警条，并统一同行账号卡片等高对齐。

---

## [v2.6.1] - 2026-12-05

### 🛡️ 后台 Refresh Token 刷新可观测性增强与双端 CI 发布防拥堵解耦
- **消除后台 RT 刷新与休眠保活静默吞错**：
  - 修复 Antigravity 与多平台后台定时刷新在 `refresh_*` 失败时静默丢弃错误的缺口：上游确认 `Revoked` 立即标记账号为 `revoked` 并写入脱敏 `lastError` 与告警日志；429 限流触发分平台指数退避冷却；网络失败且当前绑定「物理网卡直连通道」时自动附带改绑代理节点提示。
  - 为 7 天休眠保活成功补齐 `INFO [ACCOUNT]` 审计日志，便于核对长期休眠账号保活健康度。
- **双端发布流水线防拥堵与解耦加固**：
  - `build-macos-rust` 默认切换至独立 `macos-15-intel` 池交叉编译原生 `aarch64-apple-darwin` Apple Silicon DMG，避开 GitHub 托管 arm64 runner 排队拥堵超时。
  - `publish-release` 升级为任一端成功即发布，并支持 `workflow_dispatch` 按平台增量补传及自动合并既有 `SHA256SUMS.txt`。

---

## [v2.6.0] - 2026-12-04

### 🚀 全 22 款 AI 席位多账号池闭环、Refresh Token 防失效引擎与全项目三维度安全审计
- **Phase 2 / Phase 3 / Phase 4 多应用账号池全面覆盖（20 平台 / 22 席位）**：
  - **Phase 2**：接入 **Cursor**（Deep-Control 无端口轮询 + `state.vscdb` 单事务原子切号）、**GitHub Copilot**（Device Code 授权 + `hosts.json`/`apps.json` 同步）、**Kiro**（AWS OIDC Device Code + `{clientIdHash}.json` 成套写入 + 封禁 403 切号锁）及分平台 429 指数退避。
  - **Phase 3**：接入 **Windsurf**（OAuth + `state.vscdb`）、**Zed**（RSA-OAEP 2048 本地加密握手 + Windows Credential Manager）、**Trae**（国际版 `trae.ai` / 国内版 `trae.cn` + `storage.json` 无损合并）、**CodeBuddy**（国际版/国内版零端口轮询 + CLI/IDE 同步）。
  - **Phase 4**：接入剩余 9 款通用 CLI API-Key 席位（`Grok Build` / `OpenCode` / `OpenClaw` / `Hermes` / `Pi` / `MiniMax Code` / `Kimi Code` / `DeepSeek Harness` / `Oh-My-Pi`），推出**一次性自毁脚本安全环境变量注入**（绝不在命令行参数暴露明文 Key），前端升级 20 平台三行可折叠切换栏与编辑弹窗。
- **Refresh Token 防失效 4 重工程加固**：
  - **单账号刷新互斥锁**：防止后台巡检、手动检活与切号前续期并发触发 RT 轮换撞车。
  - **按需懒刷新（Lazy Refresh）**：`access_token` 距过期仍有 >5 分钟余量时直接复用查询配额，仅临期或 401 时消耗 RT 刷新。
  - **激活号磁盘比新吸收 + 轮换 RT 原子回写**：刷新前自动吸收本机 CLI 刚轮换的新 RT；Hub 轮换出新 RT 后立即原子回写本机活跃凭据，防旧 RT 重放吊销。
  - **休眠号 7 天保活心跳 + WebDAV 较新 RT 合并**：闲置账号按 7 天低频经绑定出口保活；多设备 WebDAV 拉取逐号保留较新 RT，防止旧备份回滚。
- **三维度全项目深度审计与全量加固（P0/P1/P2 清零）**：
  - 封闭生产环境 loopback 明文直连绕过，为 Windsurf / Trae / CodeBuddy 增设 HTTPS 官方域名白名单防 SSRF；修复 PowerShell 弯单引号/换行及 macOS/CMD `NO_PROXY` 注入；封堵 Kiro `client_id_hash` 路径穿越；`/secrets` 收紧 `Sec-Fetch-Site` 为白名单；VLESS UUID 与订阅代理凭据全面脱敏。
  - 消除 UTF-8 字节切片 panic 隐患，修复前端保险箱抽屉异步竞态、浅色主题对比度及演示隐私模式全链路脱敏；全套 **66 项 Rust 自动化测试**与前端 TypeScript 构建全部通过。

---

## [v2.1.0] - 2026-12-01

### 🛡️ 防风控深度升级：席位省流智能分流、SS-2022/DoH/Multiplex 与一键 5 维防泄露体检
- **席位内「省流智能分流」与 WebRTC STUN 审计**：
  - 每个 AI 席位新增可选「省流分流」节点（`devSplitNodeId`），硬编码锁定 OpenAI / ChatGPT / Anthropic / Claude / Google / Cursor / Cloudflare 挑战等 AI 核心与认证域名永远死锁在主纯净住宅线路，而将 GitHub、npm、PyPI、crates.io、VS Code/Cursor 插件商店、Docker/HuggingFace 等大流量开发下载自动分流至选定机房线路，显著节省昂贵家宽流量并加速依赖拉取。
  - 代理层穿透审计自动检测并标记 WebRTC STUN 探测连接（`3478` / `19302`），辅助及时发现未带防泄露参数直启客户端的风险。
- **现代代理协议与抗流量分析补全**：
  - **Shadowsocks-2022 自动桥接**：`2022-blake3-aes-128-gcm` / `2022-blake3-aes-256-gcm` / `2022-blake3-chacha20-poly1305`、带插件 SS 或启用 `smux`/`multiplex` 的节点自动路由至 `sing-box` Sidecar 承载，并完整支持 Clash YAML 导入与 `h2mux` + `padding: true` 抗包长分析透传。
  - **加密 DoH 节点解析**：`sing-box` Sidecar 解析代理服务器域名由明文 UDP 53 升级为绑定物理网卡的加密 DoH（`https://{ip}/dns-query`），杜绝本地运营商 DNS 污染与窥探。
- **零 Key Spamhaus 黑名单 + 链路抖动滑窗 + 席位「一键 5 维防泄露风控体检」**：
  - 纯净度引擎新增免费零 Key **Spamhaus ZEN DNSBL**（DoH 毫秒级交叉核验，精确命中 SBL/CSS/XBL/DROP 扣分，过滤公共解析器限流码且绝不误伤家宽动态池 PBL）。
  - 节点验真维护最近 10 次样本滑窗，实时计算 **P95 抖动（`jitterMs`）与近期丢包/失败率（`lossRatePct`）**，高丢包或高抖动自动触发席位风险告警。
  - 右侧检视栏新增 **「一键 5 维防泄露风控体检」**（`POST /api/seats/:id/risk-check`），一次实测呈现 ① IP 资产与 Spamhaus/FraudScore；② AI 平台端点与 CF 盾；③ 代理递归 DNS 出口防泄露；④ 时区/WebRTC/Windows `TZ` 边界一致性；⑤ 并发流、STUN 与同 IP 撞车审计；全套 **37 项 Rust 自动化测试**全部通过。

---

## [v2.0.0] - 2026-11-30

### 🚀 Tauri v2 + Rust 原生架构正式版（零 .NET 依赖，极致轻快低耗）
- **全线 Rust 引擎重写与极致体积缩减**：
  - 后端、代理内核、应用接管、本地会话遥测与 CLI 全面迁移至 6 个模块化 Rust crate（`aph-core` / `aph-net` / `aph-apps` / `aph-telemetry` / `aph-host` / `aph-cli`）搭配 **Tauri v2** 跨平台桌面容器（`src-tauri`）。
  - **零 .NET 运行时依赖**：Windows 安装向导缩减至 **~5.6 MB**，macOS Apple Silicon DMG 缩减至 **~7.0 MB**。
  - **100% 向下兼容 v0.8.x 数据与密文**：无缝继承 `~/.agent-proxy-hub/state.json` 与 Windows DPAPI / AES-256-GCM 凭证库（`DPV1` 二进制兼容），保留原 Inno Setup `AppId`，支持旧版直接原地覆盖升级与一键自动更新。
- **深度 CPU 与内存压降优化**：
  - 前端右侧雷达脉冲改为纯 GPU `transform` + `opacity` 合成动画，移除叠加 `backdrop-filter: blur` 高斯模糊重采样与无限 SVG 虚线重绘，大幅降低 WebView2 GPU / 渲染进程待机 CPU 占用。
  - Rust 进程巡检改用 `ProcessRefreshKind::nothing()` 极速快照替代全量 `OpenProcess` 扫描；遥测 5 秒增量扫描改为无文件变更零克隆快路径并移除冗余全量副本。
  - 顶栏内存展示升级为 `核心内存`（悬停同步展示 Rust 核心进程与含 WebView2 进程树总计内存）；关闭悬浮窗立即回收渲染进程，隐藏托盘快捷面板 45 秒空闲后自动销毁释放约 30 MB 内存。
- **桌面交互与视觉完善**：
  - 完善 Tauri v2 环回源 ACL 权限与 WebView2 异步建窗逻辑，无边框主窗口控制按钮、置顶迷你悬浮监控卡与系统托盘右键快捷面板（多显示器工作区自动锚定）全线稳定可用。
  - 托盘快捷面板补齐深色主题同步适配并修复底栏长版本号折行问题；全套 **35 项 Rust 自动化测试**全部通过。

---

## [v0.8.9] - 2026-11-30

### 🛡️ 全线安全审计修复、核心网络加固与前后端体验优化
- **物理网卡隔离与供应链防线（P0 全面清零）**：
  - `PhysicalNicManager` 强制核对 `setsockopt`/`mac_setsockopt` 返回值并在缺失物理网卡或绑定失败时严格 Fail-Close 阻断，杜绝流量静默落入系统默认路由或 Clash TUN。
  - `HubStateStore` / `CredentialVault` 修复保存时丢失 `ProxyNode.Purity`、补齐 VLESS/TUIC UUID 与大小写不敏感扩展凭据加密；`state.json` 读错先有限重试、损坏先备份 `.corrupt-*.bak` 绝不静默清空；Windows DPAPI 失败禁止明文落盘或误轮换已有 `DPV1` 主密钥；Unix 原子 `0600` 建档。
  - `AppUpdateService` 升级为严格 Fail-Closed SHA-256 校验、逐跳域名白名单重定向校验、完整字节长度校验与 `ArgumentList` 调用；`SingBoxSidecarManager` 将 `.tar.gz` 解压切换为纯托管 `GZipStream + TarReader` 杜绝 Tar-Slip 与符号链接穿越，启动失败自动清除明文桥接配置。
  - 统一拦截未人工批准的 `AllowInsecure` 节点；Windows 本地代理监听切换 `ExclusiveAddressUse = true` 防止同机环回劫持；拦截 HTTP `CONNECT` 与 SNI CRLF 注入；WebDAV 同步纳入 `QuotaSettings`、约束 KDF 迭代区间并加锁深拷贝快照。
- **代理协议、DNS、遥测与多开核心修复**：
  - `CleanDnsResolver` / `MixedProxyServer` / `TrojanAndShadowsocks` 阻断双路 DNS 失败回退系统 DNS 泄漏，修复双向转发释放后使用、SOCKS4 IPv6/SNI 缺口、TLS 1.3 PQ 分包 ClientHello 嗅探与 AEAD 截断包静默 EOF；`ProxyNodeImporter` 支持 Clash YAML 多行列表（如 `alpn`）并透传 Hysteria2/TUIC `alpn` 与折行 Base64；`NodeHealthChecker` / `NodePurityAnalyzer` 修通 Cloudflare 质询探测、移除明文 HTTP 回退、复用连接池并补齐私网/CGNAT/ULA 判断。
  - `SessionLogScanner` / `UsageStatsService` / `ExternalQuotaProviderService` 打通 `chatgpt` 与 `codex` 席位全链路别名（原生配额、多开遥测与配额规则全面生效）；修复 `ResetSince` 遗漏、子进程超时僵尸泄漏与管道死锁、小数 `utilization` 换算及 SQLite P/Invoke 跨平台契约。
  - `AppProxyTakeoverService` / `AppInstanceManager` / `HubHostFactory` 为 macOS 脚本自动赋 `0755`、`claude` CLI 重启防误杀 Claude Desktop、修复多开默认 `profiles/` 目录清理白名单、补齐改端口冲突校验与接管联动、为 `/ws/events` 引入共享序列化帧缓存。
- **桌面壳、安装包、CI 与 React 前端打磨**：
  - Windows 悬浮窗拖拽实现 400ms 真防抖并支持多屏副屏坐标；Inno Setup 升级/卸载前优先优雅 `--shutdown` 并清理残留 `sing-box.exe`；构建脚本分目录发布 CLI 防覆盖；`MacTrayHost.swift` 限制 `window:openUrl` 协议白名单并补齐单实例守卫与优雅退出；CI 消除 `workflow_dispatch` 表达式注入并新增 macOS 单元测试。
  - 修复配额规则弹窗开关挤压、`--switch-off` 与 `.tag-indigo`/`.tag-slate` 样式缺失；补齐 5 处隐私护盾明文泄漏；跨平台统一 `FloatingMiniCard` 桥接；修复轮询吞筛选/切席位竞态/WS-HTTP 覆盖、补全弹窗 `Escape` 关闭与异步错误兜底，并引入 `React.memo` 消除 1.5s 高频重渲染；全套 xUnit 单元测试扩充至 **71 项全绿**。

---

## [v0.8.8] - 2026-11-30

### 🩺 修复已暂停/取消接管席位误亮绿灯与 ChatGPT Desktop 伴生进程误判
- **精准过滤 ChatGPT Desktop 内置伴生 `codex.exe`**（`AppProxyTakeoverService`）：新增 `IsBundledDesktopCodexPath`，扫描独立 Codex CLI 进程时自动排除 Microsoft Store `OpenAI.Codex*\app\resources\codex.exe` 伴生子进程，避免开启 ChatGPT Desktop 后误报 `ChatGPT (Codex CLI)` 席位处于运行态。
- **收紧配额舱绿灯、监听文案与顶栏活跃数口径**（`UsageStatsService`）：仅当席位独立端口已启用或存在在途代理连接时才亮绿灯并计入顶栏 `N 席活跃`（与顶栏「活跃席位」完全一致）；已暂停且取消接管的席位不再虚报「端口监听中 · 待调用」或无故占用活跃配额卡片；全套 xUnit 单元测试扩充至 **66 项全绿**。

---

## [v0.8.7] - 2026-11-30

### 🖥️ ChatGPT Desktop 独立席位与席位智能频率排序 / 拖拽手动排序
- **新增独立 `ChatGPT Desktop` 席位（`:17912`，内置支持应用扩充至 22 款）**（`HubStateStore` / `AppProxyTakeoverService` / `NodePurityAnalyzer` / `Icons`）：
  - 与原 `ChatGPT`（`:17892`，专注 Codex CLI）彻底解耦，互不干扰进程检测与流量归集，支持独立出口绑定、国家门禁、多开 `--user-data-dir` 实例及高危席位纯净度预警。
  - Windows 优先探测 Microsoft Store 官方 MSIX 别名 `%LOCALAPPDATA%\Microsoft\WindowsApps\chatgpt-desktop.exe`（完整保留商店包身份与沙箱服务上下文），回退常规目录与 `WindowsApps\OpenAI.Codex_* / OpenAI.ChatGPT-Desktop_*`；macOS 原生支持 `open -a ChatGPT --args`；拉起与一键接管脚本自动注入 `--proxy-server`、`--proxy-bypass-list`、`--force-webrtc-ip-handling-policy=disable_non_proxied_udp` 与代理/时区环境变量。
- **席位默认按使用频率自动排序 + 原生拖拽手动排序**（`UsageStatsService` / `HubUiPreferences` / `OverviewView` / `AppsCliView`）：
  - 新增持久化 `SeatSortMode`（默认 `frequency`）：显式置顶优先，其后综合近期会话调用频次加权（今日 ×10 + 近 7 日 ×3 + 近 30 日 ×1）、本地独立端口实时穿透连接数/流量及启用/接管/运行态智能降序排布，并同步修复 `chatgpt` 席位与 Codex 日志匹配。
  - 控制台席位卡片网格与「应用接管 & CLI」列表均支持原生拖拽调整顺序（松手即保存并切入 `manual` 模式，随时可通过 **`按频率自动` / `手动排序`** 分段胶囊一键切回）；全套 xUnit 单元测试扩充至 **65 项全绿**。

---

## [v0.8.6] - 2026-11-29

### 🚀 修复 Windows 一键覆盖升级安装包误杀自身进程树的缺陷
- **直接启动更新包本体（`AppUpdateService`）**：下载并完成 SHA-256 校验后不再通过 `cmd.exe` 子进程包装，直接以 `UseShellExecute = true` 启动下载好的安装程序并携带 `/SILENT /SUPPRESSMSGBOXES /NORESTART /SP- /RELAUNCH=1`，由安装程序自行接管旧实例关闭、覆盖写入与新版拉起。
- **修复 Inno Setup `InitializeSetup` `taskkill /T` 误杀自身进程树（`AgentProxyHub.iss`）**：移除 `/T` 参数，改为仅定向结束 `AgentProxyHub.Desktop.Win.exe` 与 `AgentProxyHub.Host.exe` 并轮询等待单实例互斥锁完全释放，彻底避免安装包在由旧版客户端拉起时关闭自身导致升级中断；同步新增 `/RELAUNCH=1` 静默升级后自动重启新版（同时完全兼容 `v0.8.3` 直接一键升级至 `v0.8.6`）；全套 xUnit 单元测试扩充至 **63 项全绿**。

---

## [v0.8.5] - 2026-11-29

### 🔧 专线启动终端编码修复、右栏一键接管原子同步与 CI 跨时区根治
- **修复 Windows Terminal「专线启动」报错 `0x80070002` (`AppProxyTakeoverService`)**：将 CLI 席位（ChatGPT/Codex、Claude Code、Gemini CLI 等）交互式终端初始化命令改为多行脚本并通过 UTF-16LE Base64（`-NoExit -NoProfile -EncodedCommand`）传递，彻底解决 `wt.exe` 把未转义分号 `;` 误拆为多个标签页导致找不到文件报错的问题。
- **修复右栏「一键接管」首次点击状态同步与左右席位联动 (`RightInspector` / `AppsCliView` / `App.tsx` / `HubHostFactory`)**：
  - `/api/seats/{id}/takeover` 原子返回最新 `seat` 与 `seatTakeovers`，前端点击后 0ms 立即生效并阻断更早发出的在途 HTTP/WebSocket 旧帧回写覆盖；`reloadOverview` 改为并发排队补刷不再静默丢弃。
  - 「应用接管 & CLI」页面与右侧常驻检视栏实现 `selectedSeatId` 双向联动，点击左侧任意应用卡片即刻同步切换右栏。
- **根治 GitHub Actions UTC+0 CI 时区测试失败 (`UsageStatsService`)**：全面替换 `UsageStatsService` 内部对 `nowOverride` 的强制 `.ToLocalTime()` 为 `.ToOffset(now.Offset)`（生产环境仍自动使用本机时区），消除 UTC+0 运行器下 `v0.8.1`～`v0.8.4` 连续 4 次 Release 工作流失败的问题，确保 GitHub Releases 恢复自动发布 Windows / macOS 安装包；全套 xUnit 单元测试扩充至 **62 项全绿**（含跨 `UTC+0 / UTC-5 / UTC+8` 时区断言与 `wt.exe` 零分号防回归断言）。

---

## [v0.8.4] - 2026-11-29

### 🧠 上下文监控升级、三波架构演进与多平台只读独立出口配额
- **右侧检视栏切换为实时上下文用量微瓶 (`RightInspector`)**：直观展示当前席位最近一轮会话的上下文体积（自动适配 `512K / 1M` 上限）及水位变色进度条，并与右侧订阅剩余流量并排呈现。
- **按席位「换号重置统计起点 (`ResetSince`)」与版本跃迁日志 (`UsageStatsService` / `App.tsx`)**：每个席位卡片新增 **`换号归零`**（`POST /api/stats/quota-reset-since/{seatId}`），即使换号后继续在原对话续聊，累计用量也仅计入此刻之后的新消耗，同时如实保留原对话真实上下文；新增 `GET /api/system/version-jump`，覆盖升级后首次启动自动一次性呈现新版本核心亮点。
- **重启前路由/国家门禁预检、零外联隐私总开关与写盘符号链接防护 (`HubHostFactory` / `HubStateStore`)**：`POST /api/seats/{id}/restart` 在关闭运行中进程前强制预检未批准跳过证书、国家门禁及节点连通性，失败则保留当前工作窗口不误关；新增 `ExternalNetworkEnabled` 零外联总开关及状态落盘符号链接拦截。
- **Antigravity 原生只读 SQLite / Protobuf 遥测与持久化指纹缓存 (`AntigravityNativeTelemetryReader` / `SessionLogScanner`)**：零第三方 NuGet 依赖直调系统 `winsqlite3.dll` / `libsqlite3`（`SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX`），结合 `.db-wal` 复合指纹与 `~/.agent-proxy-hub/cache/scan-cache-v1.json` 持久化缓存，补齐 `transcript.jsonl` 未覆盖的历史会话、Swarm 子代理及 `ThinkingTokens`（严格 `f3 = f9 + f10` 零双计不变式）。
- **GitHub Copilot & Cursor 独立出口只读配额、多开安全回收站与 `aph` CLI 增强 (`MultiPlatformQuotaClient` / `AppInstanceManager` / `AphCliRunner`)**：默认关闭、只读加载本地凭据并强制经由席位独立代理端口查询 Copilot / Cursor 配额防串线；多开删除新增受管根目录边界保护与可恢复回收区迁移；`aph` 新增 `purity` / `reset-since` / `update` 子命令；全套 xUnit 单元测试扩充至 **61 项全绿**。

---

## [v0.8.3] - 2026-11-29

### 🚀 GitHub 自动更新提示与安全一键覆盖升级
- **自动更新检测与本机代理兜底 (`AppUpdateService`)**：启动 3 秒后静默检查 GitHub Releases 最新版本；直连失败时自动回退经由本机已启用的在线代理席位重试，并精准匹配对应平台安装包（Windows 优先轻量覆盖包 `-win-x64.exe`，macOS 匹配 `.dmg`）与 `SHA256SUMS.txt`。
- **白名单下载、SHA-256 校验与一键静默覆盖升级**：新增 `POST /api/system/upgrade` 与 `GET /api/system/upgrade-status`；严格校验官方 GitHub 域名白名单，下载后自动核验 `SHA256SUMS.txt` 哈希，Windows 端通过 `/SILENT /SUPPRESSMSGBOXES /NORESTART /SP-` 平滑覆盖升级并自动重启新版本（完整保留 `~/.agent-proxy-hub` 配置），macOS 自动挂载打开 `.dmg`。
- **顶栏更新胶囊与实时进度弹窗 (`App.tsx`)**：发现新版时弹出温和 Toast 并在顶部状态栏常驻发光胶囊 **`新版 vX.Y.Z · 升级`**（支持「暂不提醒」记忆），点击弹窗内置实时下载进度条、SHA-256 校验提示与一键升级按钮；全套 xUnit 单元测试扩充至 **58 项全绿**。

---

## [v0.8.2] - 2026-11-28

### 🛡️ 五维线路纯净度多源交叉评分与主动避险防护
- **多源交叉验证纯净度引擎 (`NodePurityAnalyzer`)**：零 API Key 默认聚合 `proxycheck.io`（主类型/代理/风险分）、**阿里 DoH PTR**（国内毫秒级反查，Cloudflare DoH 兜底）、`PeeringDB`（24h ASN 缓存）与 `RIPEstat`（RIR 注册国家识别广播 IP），围绕 **ASN 资产层级（35 分）、多源信誉与联动放大（25 分）、rDNS/PTR 反向解析（15 分）、AI 实测与 CF 挑战（15 分）、地理一致性与 TLS 安全（10 分）** 输出 0–100 分、`S / A / B / C` 等级与置信度；支持反 PeeringDB 自申报造假一票否决、Tier-1 NSP 商宽准确归类、低置信度保守封顶（≤58 分）以及 Tor/Cloudflare 挑战硬封顶（≤38 分）。
- **独立线路池体检与五维诊断弹窗 (`NodesView`)**：工具栏新增「纯净度体检」（4 路并发 + 10m 同 IP 情报去重 + 24h 缓存，自动为高延迟在线节点补探真实公网出口 IP，离线节点清晰标示「需在线」）；表格内嵌可点击评分胶囊，弹窗透明展示置信度、参与判定情报源清单、五维明细与整改建议。
- **「出口国家硬门禁 × 线路评分」组合避险与一键换纯净线 (`RightInspector`)**：自动识别高危/机房节点绑定、多席位共用同一公网出口 IP 关联风险及 ≥3 小时时区偏差，高危或冲突时支持一键切换至池内最高分在线纯净节点（≥65 分），与启动前出口国家硬门禁形成事前选线 + 事中硬拦双保险。
- **受控启动防 WebRTC 泄露与出口时区对齐 (`AppProxyTakeoverService` / `IsolationView`)**：受控启动 Antigravity、Claude Desktop、Cursor、Windsurf、Kiro、VS Code、Trae、CodeBuddy 时默认注入 `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`，并支持按需自动对齐出口地理时区 `TZ`；支持可选 `IPQS` 与 `ipapi.is` 完整版 API Key（均经 `CredentialVault` AES-256-GCM 加密落盘并脱敏输出）。全套 xUnit 单元测试扩充至 **57 项全绿**。

---

## [v0.8.1] - 2026-11-28

### 📊 订阅优先纯用量重构与三层真实配额升级
- **订阅模式彻底去除等效美元噪音**：未设置日/月 `$` 预算上限时，首卡自动切换为「全席位总用量（订阅模式）」（今日/近 7 日总 Tokens、请求次数、活跃席位数与整体缓存命中率）；各席位卡片在订阅/默认模式下不再显示 `今日支出`、`等效 $xx` 与 `缓省 $xx`，改为清晰无截断的纯 Token 用量、请求次数、净输入/输出拆分与缓存命中率，仅当用户显式开启「按量美元预算 (`budget_usd`)」时展示金额进度。
- **消除假进度条与假周重置倒计时（第一层诚实统计）**：无服务端原生百分比且未设上限时彻底移除 `45%` 占位进度条；未配置周重置锚点时诚实标为「近 7 日累计」且绝不伪造重置倒计时；支持在「配额规则与预算」弹窗中为任意席位配置固定周重置日与小时（如每周四 12:00）。
- **512K / 1M 上下文微瓶与阻尼弹簧动效**：零侵入提取各席位最近一轮会话的实时上下文体积（`EffectiveInputTokens + CacheReadTokens`），在卡片内呈现微缩发光上下文水位条（超过 65% / 85% 自动切换琥珀 / 珊瑚预警），并为卡片与水位进度条接入轻量阻尼弹簧过渡。
- **通用外部配额 CLI 适配器（第二层）**：新增 `ExternalQuotaProviderService`，支持用户按席位显式配置外部 JSON 命令（如 `agusage --json` / `codexbar --json`，不经由 shell、8 秒硬超时、默认 5 分钟冷却），兼容 `remainingFraction` / `usedPercent` / `resetTime` 多格式解析，失败时柔和提示并自动回退本地统计。
- **Claude Code 官方 OAuth 实时配额（第三层）**：新增默认关闭的 `ClaudeOAuthQuotaClient`，只读加载本机 `~/.claude/.credentials.json`（零落盘、零日志打印），强制经由 `claude` 席位独立出口代理端口请求 `/api/oauth/usage` 防 IP 串线，内置 ≥5 分钟缓存与 HTTP `429` 指数退避冷却；新增 `POST /api/stats/quota-refresh` 手动刷新接口，全套 xUnit 测试扩充至 **53 项全绿**。

---

## [v0.8.0] - 2026-11-28

### 📊 自适应多规则 AI 额度窗口与预算水位舱
- **多规则配额免解密提取与自适应归算 (`SessionLogScanner` / `UsageStatsService`)**：免解密解析 Codex 会话日志中的 `rate_limits` 快照（`plan_type`、`primary`/`secondary` 窗口、如 `prolite` 单周 `10080m` 窗口、`resets_at` 过期自动归零、`credits.balance` 额度点并过滤无窗口的空 `premium` 帧）及 Claude `5h` 滚动会话块与周窗口。
- **AI 额度窗口与预算水位舱 (`UsageStatsView` / `BuildQuotaOverview`)**：新增全局日/月预算护栏、实时消耗速率、Cache 净省比与多活跃 Agent 智能优先级排序矩阵（`critical > warn > 运行中 > Token 量`，按真实窗口数自适应单/双进度条并在 `>5` 活跃席位时自动折叠次要席位）；提供「配额规则与预算」配置弹窗与 `GET / PUT /api/stats/quota-settings` 持久化（同步纳入 WebDAV 云端恢复），并在顶栏状态胶囊、右侧检视栏微缩额度条与置顶悬浮监控窗联动预警。

### 🌐 订阅流量额度提取与提示类伪节点收纳
- **订阅响应头与伪节点流量解析 (`SubscriptionTrafficParser`)**：同时解析托管订阅 `Subscription-Userinfo` 响应头与批量导入池中的 `剩余流量 / 套餐到期 / 距离下次重置` 提示伪节点。
- **独立线路池流量进度卡与测速豁免 (`NodesView` / `RightInspector` / `HubHostFactory`)**：「独立线路池」顶部新增订阅池与批量导入池流量进度卡，默认隐藏收纳 `IsInfoEntry` 提示项（支持点击展开核对），并在右侧绑定下拉、出口雷达、全量直连验真与后台 5 分钟巡检中自动跳过伪节点。

### 🪟 1360×850 默认窗口零裁切精修与回归测试
- **主界面 1360×850 默认视口全面适配**：「控制台」默认展开全部 21 款支持应用席位；重构「独立线路池」「用量统计」「应用接管与 CLI」栅格列宽与紧凑间距，消除 `1360×850` 默认窗口下的横向截断；优化右侧检视栏双跳中转路由横幅与底部雷达纵向排布。
- **回归测试扩充至 50 项全绿**：新增订阅 `Subscription-Userinfo` 解析/伪节点清洗与 Codex/Claude 多规则配额自适应测试，`AgentProxyHub.Tests` 全量 50 项 xUnit 测试全部通过。

---

## [v0.7.1] - 2026-11-28

### 🔒 关键安全与稳定性修复
- **彻底修复 `sing-box 1.14+` 新配置规范兼容与 VLESS / 前置中转异常**：`SingBoxSidecarManager` 自动识别内核版本号，针对 `sing-box 1.12+/1.14+` 切换至新版 `dns.servers` (`type: "udp"` + `server` + `bind_interface`)、`domain_resolver`、`route.default_domain_resolver` 及顶层 `endpoints` WireGuard 架构（同时向下兼容 `1.11` 及更早版本），彻底消除 `legacy DNS server formats ... removed in sing-box 1.14.0` 致命退出现象；VLESS 新增 `packet_encoding`、`alpn`、`ws ?ed=2048` Early Data 自动拆分、`httpupgrade` 与 `http/h2` 传输层映射；`MixedProxyServer` / `NodeHealthChecker` 对带前置中转的双跳连接放宽握手与验真超时（`10s~12s`）、在熔断日志打印具体拨号失败原因，且中转异常时不再将正常的落地节点误标为 `offline`。
- **端口段物理隔离与单席位故障隔离**：将 `SingBoxSidecarManager.BridgePortBase` 迁移至 `:18020+` 并增加系统环回端口占用探测，与多开实例 `:17920+` 彻底错峰；`MixedProxyServer.StartListener` 新增 `SocketException` 隔离容错，单个席位端口冲突不再阻断其余席位监听与 L2 同步。
- **修复跨站 WebSocket 劫持 (CSWSH)**：`LoopbackSecurityGuard` 对包含 `/ws/events` 与 `/api/*` 在内的所有受保护路由统一校验 `Origin` 头必须为环回来源，阻止外部网页静默读取本机网卡与节点元数据。
- **主密钥 `.vault.key` 防覆盖与瞬态锁重试**：`CredentialVault` 拆分只读解密与轮换路径，`Unprotect` 绝不覆盖现有密钥；读取遭占用时自动退避重试 3 次，损坏或不可解封密钥轮换前自动备份为 `.vault.key.corrupt-*.bak`。
- **补全备份清理与节点引用完整性**：`StorageMaintenanceService` 同步识别清理失效的 `*.backup.json` 与 `*.bak`；`HubStateDocument.GetReferencedNodeIds()` 与节点删除/订阅同步逻辑完整纳入 `FallbackNodeId` 与多开实例 `Instances[].BoundNodeId`。
- **JSONC 保注释原位补丁与安全进程重启**：新增词法感知 `JsoncPatcher`，接管与还原 VS Code / Cursor / Windsurf / Kiro / Zed / Trae / CodeBuddy / Claude `settings.json` 时完整保留所有 `//` / `/* */` 注释与原有格式；`claude-desktop` 仅匹配桌面进程不误杀 `Claude Code CLI`，多工作区编辑器仅执行礼貌关闭不强杀树。

### 🌐 跨端对齐与热路径优化
- **macOS 宿主与双端动态端口对齐**：`MacTrayHost.swift` 与 Windows `Program.cs` 均从 `state.json` 读取 `hostApiPort`；macOS 托盘弹窗接入 `NSPopoverDelegate` 派发 `tray:shown`/`tray:hidden` 与 `/api/health` 探活，并打包 `aph` CLI；`MainForm.cs` 访问本地偏好强制 `UseProxy = false` 并保留仓库子路径跳转。
- **协议解析、隐私脱敏与性能增强**：`ProxyNodeImporter` 升级 YAML 缩进栈支持多层嵌套（如 `ws-opts.headers.Host`）；`WebDavSyncService` 支持同主机安全重定向；`MixedProxyServer` 为入站 SOCKS/HTTP 全握手阶段施加 15s 超时、`ArrayPool` 块读请求头（完整透传粘包正文）并注入 `Connection: close`；`ShadowsocksAeadStream` 复用 AEAD 密码器实例并接入 `ArrayPool`；`PhysicalNicManager` 增加网卡变更自动感知，`CleanDnsResolver` 复用物理绑定的 DoH 客户端并设置缓存上限；补全 `RightInspector` Toast 隐私脱敏与检测接口零持久化写副作用。

## [v0.7.0] - 2026-11-28

### ⚡ 桌面启动秒开重构（彻底根治长时间黑屏）
- **后台并行构建 + 原生启动过渡遮罩**：桌面宿主 [Program.cs](src/AgentProxyHub.Desktop.Win/Program.cs) 立即创窗进入消息循环并后台初始化代理内核，[MainForm.cs](src/AgentProxyHub.Desktop.Win/MainForm.cs) 跟随 Windows 深浅色注册表设置窗口背景色、`DWMWA_USE_IMMERSIVE_DARK_MODE` 与双缓冲启动过渡层，[index.html](web/index.html) 同步预注入主题底色。
- **WebView2 增量版本印记缓存**：改为仅在版本号或构建时间戳变更时清理旧磁盘缓存，日常启动零销毁 V8 字节码与字体缓存。
- **零开销 `/api/health` 探活 + 进程快照缓存**：启动探活改为 `UseProxy = false` 直连 `/api/health`（35ms 间隔），`AppProxyTakeoverService` 采用 3s 单次 `Process.GetProcesses()` 快照与 2.5s `InspectAll` 结果缓存，消除 21 席位重复 OS 内核枚举与启动超时阻塞；并将托盘面板与悬浮窗延后至主首屏渲染完成后再预热。

### 🔀 显式备用容灾与实时推送 (`FallbackNodeId` + WebSocket)
- **每席位显式备用容灾线路**：`AppSeat` 新增 `FallbackNodeId`，`MixedProxyServer` 按 `绑定主线路 → 显式备用线路 → 同组自动容灾` 顺序切换并在 `SeatTrafficSnapshot.EffectiveNodeName` 与右侧检视栏实时标注当前实际容灾节点。
- **受环回安全守卫保护的 WebSocket `/ws/events`**：前后端（主控制台与悬浮监控窗）优先通过本地 WebSocket 实时推送刷新概览与吞吐速率，状态变更即时推送，断线自动无感回退轮询。

### 🛠️ 生态与跨端运维 (`aph` CLI + Remote-SSH + 存储维护)
- **独立无界面命令行工具 `aph`（`AgentProxyHub.Cli`）**：内置 `SocketsHttpHandler { UseProxy = false }`，支持 `status / seats / nodes / verify / bind / takeover / launch / cleanup` 及 `--json` 结构化输出，同步集成至 Windows / macOS 安装打包脚本。
- **Remote-SSH 反向代理隧道生成器**：「应用接管 & CLI」新增 **Remote-SSH** 页签，针对当前选中席位与目标远端主机一键生成 `ssh -R`、`~/.ssh/config` `RemoteForward` 及远端环境变量导出脚本。
- **本地存储维护 (`StorageMaintenanceService`)**：「网卡隔离」页新增配置目录容量审计与一键安全清理失效备份/临时文件功能。

### 🛡️ 并发连接池防堵死、验真硬超时与运行日志回填
- **彻底解决同源 6 连接堵死导致的统计空白、日志空白与操作卡顿**：将 `BuildOverviewPayload()` 锁内采集拆至 `stateLock` 外部执行；隐藏态托盘快捷面板与悬浮监控窗自动停止后台轮询与 WebSocket 占用；前端请求统一引入 `AbortController` 超时、防重入锁与可见性门控，用量大盘加载过渡态显示清晰、当日零数据时支持一键切换历史视图。
- **单节点/全链路/全量验真硬超时停止与每 5 分钟后台无感自动测试**：`NodeHealthChecker` 单节点 `6s` / 全链路 `7.5s` / 全量 `22s` 与前端 `9.5s~25s` 双保险超时止损；后端每 5 分钟自动低并发（并发 3、至多 16 条优先节点）静默巡检并可在线路池一键开关；同组多节点故障回退收敛为前 3 候选且单节点 `6s` 快速切走。
- **运行日志磁盘启动回填与全链路埋点**：`HubEventLogger` 启动时从 `~/.agent-proxy-hub/logs/hub-*.log` 回填最近 200 条脱敏历史事件，补齐单节点验真、全链路验真、后台巡检与席位接管切换事件记录；全量 **37 项 xUnit 单元测试**通过回归验证。

---

## [v0.6.0] - 2026-11-28

### 🧩 21 款 AI 应用、多开账号隔离与排序置顶
- **内置支持矩阵扩充至 21 款主流 AI 应用**：新增 **Windsurf (`:17906`)**、**Kiro (`:17907`)**、**VS Code Copilot (`:17908`)**、**Zed (`:17909`)**、**Trae (`:17910`)** 与 **CodeBuddy (`:17911`)** 原生 SVG 品牌标识与无损 `settings.json` 代理接管/备份还原。
- **多开账号隔离实例（Profile Isolation, `:17920+`）**：新增 `ManagedAppInstance` 与 `AppInstanceManager`，支持为任意 IDE / CLI 创建多个独立 `--user-data-dir` / `CLAUDE_CONFIG_DIR` / `CODEX_HOME` 配置目录实例，分配独立本地混合代理端口并发多开、互不串号且各自独占出口 IP。
- **席位排序 / 置顶 / 隐藏与安全重启重连**：支持自由上下调序（`/api/seats/reorder`）、置顶与主屏隐藏；非 Antigravity 席位支持「重启重连」（`/api/seats/{id}/restart`），并对正在运行的 `Antigravity` / `language_server` 与本网关进程施加硬保护，严禁强制结束。

### 📊 工作区成本排行与单会话上下文/工具审计
- **单会话上下文膨胀与工具调用审计 (`/api/stats/conversations/{conversationId}/audit`)**：免解密按需解析 Antigravity / Claude Code / Codex 会话流的工具调用分布（`Read` / `Edit` / `Bash` / `function_call` 等）与逐轮上下文膨胀曲线（峰值上下文、膨胀倍率与优化提示），绝不读取用户提示词或源码正文。
- **项目工作区成本排行 (`WorkspaceBreakdown`)**：自动提取会话 `cwd / workspace` 并按工作区聚合算力耗时与估算花费，支持隐私护盾目录脱敏。

### 🪟 置顶悬浮监控窗、SHA-256 离线校验与 WebDAV AES-GCM 同步
- **Always-on-Top 极简置顶悬浮监控窗 (`FloatingMiniForm`)**：共享 WebView2 运行环境与深浅主题状态，支持透明无边框拖拽定位、实时收发速率展示、前 3 个活跃席位一键启停，以及桌面关窗行为/托盘左键点击偏好定制（`/api/preferences`）。
- **`sing-box` 离线包 SHA-256 验证与 Zip-Slip 防护**：支持直接导入本地 `.zip` / `.tar.gz` / `.exe`，强制拦截压缩包 `..` 目录穿越攻击并校验可选 SHA-256 指纹。
- **WebDAV 跨机器加密同步 (`WebDavSyncService`)**：基于 **PBKDF2-SHA256 + AES-256-GCM** 在本地将节点、席位、订阅源与多开实例全量加密后同步至坚果云 / Nextcloud / Alist 等 WebDAV 服务（自动剥离 WebDAV 主密码，凭据库 `CredentialVault` 静态护密），并在全量 **29 项 xUnit 单元测试**中通过回归验证。

---

## [v0.5.0] - 2026-11-28

### 🛡️ 防风控门禁、凭据加密与安全护盾
- **AES-256-GCM + DPAPI 本地凭据静态加密库 (`CredentialVault`)**：首次启动自动无损将旧版 `state.json` 明文节点密码、WireGuard 私钥及订阅 URL 加密迁移为 `enc:v1:...` 密文；`/api/overview`、`/api/nodes` 与批量预览对敏感字段全量脱敏，只返回 `hasCredential` 状态标记。
- **启动前出口国家硬门禁 (Country Guard)**：每个 AI 席位均可指定预期出口国家/地区（如 `US / JP / SG`）；执行受控启动 (`POST /api/seats/{id}/launch`) 前自动经由席位独立端口做零凭据 Cloudflare Trace 国家核验，若实测国家不符、节点离线或跳过证书未批准则立即硬阻断启动，保留最近 12 条核验记录。
- **`skip-cert-verify` 显式风险审批与防订阅静默漂移快照**：外部订阅或批量导入的 `allowInsecure` 节点默认进入「待批准跳过证书」状态，未经人工批准禁止验真或绑定；当多订阅源刷新导致已绑定节点的落地主机/密码发生变化时，保留原节点加注 `[快照锁定]` 并提醒用户确认，绝不静默切换出口。
- **全局一键「隐私护盾 (Privacy Mode)」**：左下角工具栏一键切换打码模式，自动遮蔽真实出口 IP、代理主机地址、用户名与订阅域名，截屏分享零泄密。

### 🌐 订阅源后台托管、连接实流审计与诊断中心
- **多订阅源后台加密托管与 6h 自动同步**：支持同时管理多个订阅源，`ExtractSubscriptionName` 自动解析 `profile-title`（含 Base64）与 `Content-Disposition` 命名，支持单源一键刷新、`AbortController` 取消全量验真、以及 `host:port@user:pass` 简写解析。
- **每席位近期 20 条 SNI 连接实流审计**：`MixedProxyServer` 为每个席位记录最近 20 条穿透连接摘要（时间、SNI 还原域名/端口、路由节点、字节数与耗时，零请求正文），在右侧检视栏可随时展开核验流量是否真实经过专线。
- **脱敏运行日志中心 & 应用内检查更新**：新增 `HubEventLogger`（自动脱敏 `enc:v1:`、`Bearer`、URL 密码/Token），支持应用内分级别检索与复制诊断摘要；GitHub 项目浮窗支持后台静默检查最新版本并直接渲染发布说明。

### 📊 用量统计扩展与终端/路径增强
- **合并 `antigravity-cli` 日志（零双计）与缓存节省统计**：`SessionLogScanner` 自动扫描并合并 `~/.gemini/antigravity-cli/brain` 会话记录并按 `ID` 去重；用量大盘新增 **「Prompt Cache 累计节省金额」** 与 **365 天 AI 编码活跃热力图**（内置 Gemini 4 / Claude 4.5 等新定价规则）。
- **按应用自定义路径与 `NO_PROXY`**：支持为 15 款 AI 应用单独配置 `customExecutablePath` 与附加内网绕过规则 `customNoProxy`，同步增强 Windows `wt.exe` / `pwsh.exe` 交互式终端探测。
- **24 项 xUnit 单元测试全绿**：新增静态加密迁密、订阅防漂移快照、风险审批、`HubEventLogger` 脱敏与 365 天热力图回归测试。

---

## [v0.4.4] - 2026-11-27

### 🛡️ 核心稳定性与并发缺陷清零
- **根除 `sing-box` 长跑管道死锁**：子进程启动后立即开启 `BeginOutputReadLine / BeginErrorReadLine` 异步排空并写入 24 行环形诊断缓冲，彻底消除日志写满 OS 管道缓冲区引发的 L2 流量挂起死锁。
- **L2 节点「常驻拓扑 ∪ 临时验真」并集桥接**：拆分活跃席位节点与单次/批量验真临时节点，扩容验真时保持既有节点桥接端口零漂移，验真未绑定 L2 节点绝不再中断在用席位连接。
- **修复席位 `LocalPort` 在线热切换失效**：`SeatListenerState` 改用值类型端口/IPv6 快照比对，解决同一 `AppSeat` 引用自比导致改端口不重绑的问题。
- **流完整性与零 GC 热路径优化**：补充 15s 首字节空闲连接超时（防预连接池泄露活跃连接数）、双工半关闭 `Shutdown(Send)` + 3s 尾包排空窗口、`ArrayPool<byte>.Shared` 32KB 缓冲池，以及 `ShadowsocksAeadStream` 对称读端互斥锁。

### 🔒 网络隔离、安全防护与并发限流
- **物理网卡直连 HTTPS DoH (RFC 8484) 兜底与 Fake-IP 拦截**：当内网拦截外网 UDP 53 时自动通过物理网卡直连 TCP 443 发起加密 DoH 查询，并全程过滤 `198.18.0.0/15` Fake-IP 污染结果。
- **本地管理 API 环回安全守卫 (`LoopbackSecurityGuard`)**：严格校验 `Host` 与跨站写请求 `Origin` 头，阻断 DNS Rebinding 与外部网页 CSRF 调用。
- **全量验真并发限流与悬空引用清理**：`/api/nodes/verify-all` 升级为 L2 批量单次预热 + `SemaphoreSlim(8)` 限流，消除家用路由 NAT 拥塞导致的假超时；删除节点同步清理席位 `RelayNodeId`。

### ✨ 交互体验增强与回归测试
- **CLI 隔离命令随所选应用实时联动**：「应用接管与 CLI」页点击左侧任意一款应用（15 款任选），右侧 PowerShell / macOS Zsh 脚本自动切换为对应端口与启动命令。
- **机场订阅本地记忆与一键刷新**：「独立线路池」自动记住最近订阅配置并在顶栏提供 **「刷新订阅」** 一键增量去重导入按钮。
- **自动化测试扩充至 19 项全绿**：新增端口原位热切换、L2 并集端口零漂移、环回安全守卫专项回归测试。

---

## [v0.4.3] - 2026-11-27

### 🚀 扩展支持 15 款主流 AI 应用
- **新增 11 款内置应用席位**（默认未启用不占端口，随用随开）：`Claude Desktop`（`:17895`）、`Gemini CLI`（`:17896`）、`Grok Build`（`:17897`）、`OpenCode`（`:17898`）、`OpenClaw`（`:17899`）、`Hermes`（`:17900`）、`Pi`（`:17901`）、`MiniMax Code`（`:17902`）、`Kimi Code`（`:17903`）、`DeepSeek Harness`（`:17904`）、`Oh My Pi`（`:17905`），连同原有 `Claude Code`、`ChatGPT`、`Antigravity`、`Cursor` 共支持 **15 款应用**。
- 升级后自动保留已有席位全部配置，仅无损增量补齐缺失的新应用；全部补充离线矢量品牌图标、进程检测与隔离启动器。

### 🎛️ 独立分流总控动态翻页 & 用量统计修正
- 六角拓扑总控卡升级为 **已启用优先排序 + 标题栏 `‹ 1/4 ›` 翻页控制**，保持对称美观的同时可直接总控全部 15 款应用。
- 修正 `SessionLogScanner` 中 Antigravity `PLANNER_RESPONSE` 耗时计算方向，并在请求日志新增 **「首字(估)」** 列。

---

## [v0.4.2] - 2026-11-27

### 🎨 重新设计「导入独立代理线路」双模式工作台
- 顶部将「**订阅链接拉取**」与「**文本 / 链接粘贴**」分离为清晰的双模式视图，解决窄列挤压变形。
- 新增**格式识别与协议分布胶囊卡片**取代大段 Base64 乱码展示，右侧预览列表重构为三列防溢出布局并增加关键词即时筛选。

---

## [v0.4.1] - 2026-11-27

### ✨ 全协议手动表单、机场订阅拉取与非商用许可
- 手动添加弹窗覆盖全部 **10 种 L1 + L2 协议**动态专属字段，新增单条节点链接一键解析回填。
- 新增 `POST /api/nodes/fetch-subscription` 与零依赖 **Clash / Mihomo YAML 订阅解析器**，支持 Clash YAML 与 Base64 订阅一键拉取预览。
- 正式采用 **PolyForm Noncommercial License 1.0.0** 非商业开源许可协议。

---

## [v0.4.0] - 2026-11-27

### 🌐 L1/L2 双层多协议架构、双跳中转与统一主题
- **L1 原生扩展**：纯 .NET 零依赖支持 `Trojan (TLS 1.3)` 与 `Shadowsocks AEAD`，支持每席位独立配置**「前置中转 → 落地专线」双跳链式加速**。
- **L2 按需 `sing-box` Sidecar**：支持 `VLESS (Reality) / Hysteria2 / TUIC / WireGuard`，空闲零进程占用，物理网卡 `bind_interface` 直绑。
- **官方品牌图标与主题升级**：内置官方原版 AI 品牌矢量标，新增**跟随系统 / 浅色 / 深色**三态切换与浅色全窗统一视觉风格。
