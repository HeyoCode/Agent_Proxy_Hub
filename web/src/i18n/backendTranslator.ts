import type { Locale } from "./types";

/**
 * 后端动态文案与内置模型静态字段的本地化映射器：
 * 保持 Rust 后端持久化数据与契约 100% 兼容，在前端渲染层按当前语言无损转译为英语或俄语。
 */

const SEAT_SUBTITLES: Record<string, { en: string; ru: string }> = {
  claude: {
    en: "Claude Desktop + Claude Code CLI",
    ru: "Claude Desktop + Claude Code CLI",
  },
  chatgpt: {
    en: "Codex CLI (Terminal Coding Agent)",
    ru: "Codex CLI (консольный агент разработки)",
  },
  agy: {
    en: "Antigravity IDE + Agent Kernel",
    ru: "Antigravity IDE + ядро агента",
  },
  cursor: {
    en: "AI Code Editor (On-demand)",
    ru: "AI-редактор кода (по требованию)",
  },
  "claude-desktop": {
    en: "Anthropic Claude Desktop Client (Routed)",
    ru: "Клиент Anthropic Claude Desktop (маршрутизация)",
  },
  "chatgpt-desktop": {
    en: "OpenAI ChatGPT / Codex Desktop Client (Routed)",
    ru: "Клиент ChatGPT / Codex Desktop (маршрутизация)",
  },
  "gemini-desktop": {
    en: "Google Gemini Desktop Client (Routed)",
    ru: "Клиент Google Gemini Desktop (маршрутизация)",
  },
  "gemini-cli": {
    en: "Google Gemini Terminal Coding Agent",
    ru: "Консольный агент Google Gemini",
  },
  "grok-build": {
    en: "xAI Grok Build Coding Agent",
    ru: "Агент разработки xAI Grok Build",
  },
  opencode: {
    en: "OpenCode Open-Source Terminal Coding Assistant",
    ru: "Открытый консольный ассистент OpenCode",
  },
  openclaw: {
    en: "OpenClaw Autonomous Agent Gateway",
    ru: "Автономный агентский шлюз OpenClaw",
  },
  hermes: {
    en: "Hermes AI Agent & Reasoning Terminal",
    ru: "ИИ-агент и терминал рассуждений Hermes",
  },
  pi: {
    en: "Pi Lightweight Terminal Coding Agent",
    ru: "Лёгкий консольный агент Pi",
  },
  "minimax-code": {
    en: "MiniMax Code Assistant CLI",
    ru: "Консольный ассистент MiniMax Code",
  },
  "kimi-code": {
    en: "Moonshot Kimi Code CLI",
    ru: "Консольный клиент Moonshot Kimi Code",
  },
  "deepseek-harness": {
    en: "DeepSeek Harness Agent CLI",
    ru: "Консольный агент DeepSeek Harness",
  },
  "oh-my-pi": {
    en: "Oh My Pi Enhanced Agent Framework",
    ru: "Расширенный агентский фреймворк Oh My Pi",
  },
  windsurf: {
    en: "Codeium Windsurf AI IDE",
    ru: "Codeium Windsurf AI IDE",
  },
  kiro: {
    en: "AWS Kiro Agentic AI IDE",
    ru: "AWS Kiro Agentic AI IDE",
  },
  "vscode-copilot": {
    en: "VS Code & GitHub Copilot",
    ru: "VS Code и GitHub Copilot",
  },
  zed: {
    en: "Zed High-Performance AI Editor",
    ru: "Быстрый AI-редактор Zed",
  },
  trae: {
    en: "ByteDance Trae AI IDE",
    ru: "ByteDance Trae AI IDE",
  },
  codebuddy: {
    en: "Tencent CodeBuddy IDE / CLI",
    ru: "Tencent CodeBuddy IDE / CLI",
  },
};

export function translateSeatSubtitle(seatId: string, raw: string, locale: Locale): string {
  if (locale === "zh-CN") return raw;
  const hit = SEAT_SUBTITLES[seatId.toLowerCase()];
  if (hit) return hit[locale];
  return translateBackendText(raw, locale);
}

export function translateCaptureMode(raw: string, locale: Locale): string {
  if (locale === "zh-CN" || !raw) return raw;
  let m: RegExpMatchArray | null;
  if ((m = raw.match(/^独立端口\s*:(\d+)\s*\+\s*CLI\s*注入$/))) {
    return locale === "ru"
      ? `Порт :${m[1]} + CLI-инъекция`
      : `Port :${m[1]} + CLI Injection`;
  }
  if ((m = raw.match(/^专属混合端口\s*:(\d+)$/))) {
    return locale === "ru"
      ? `Выделенный смешанный порт :${m[1]}`
      : `Dedicated Mixed Port :${m[1]}`;
  }
  if ((m = raw.match(/^独立端口\s*:(\d+)\s*\+\s*桌面路由$/))) {
    return locale === "ru"
      ? `Порт :${m[1]} + маршрутизация Desktop`
      : `Port :${m[1]} + Desktop Routing`;
  }
  if ((m = raw.match(/^智能双模\s*:(\d+)（Clash 进程热桥接 \/ 独立桌面容器直连）$/))) {
    return locale === "ru"
      ? `Двойной режим :${m[1]} (мост Clash / отдельный контейнер)`
      : `Dual Mode :${m[1]} (Clash Bridge / Isolated Desktop Container)`;
  }
  if ((m = raw.match(/^独立端口\s*:(\d+)\s*\+\s*Settings\s*热接管$/))) {
    return locale === "ru"
      ? `Порт :${m[1]} + горячий перехват Settings`
      : `Port :${m[1]} + Settings Hot Takeover`;
  }
  if ((m = raw.match(/^独立端口\s*:(\d+)\s*\+\s*settings\.json$/))) {
    return locale === "ru"
      ? `Порт :${m[1]} + settings.json`
      : `Port :${m[1]} + settings.json`;
  }
  if ((m = raw.match(/^独立端口\s*:(\d+)\s*\+\s*Settings\s*&\s*CLI$/))) {
    return locale === "ru"
      ? `Порт :${m[1]} + Settings и CLI`
      : `Port :${m[1]} + Settings & CLI`;
  }
  return translateBackendText(raw, locale);
}

export function translateNodeDefaultName(raw: string, locale: Locale): string {
  if (locale === "zh-CN" || !raw) return raw;
  if (raw === "物理网卡直出通道（无上游代理示例）") {
    return locale === "ru"
      ? "Прямой канал физической NIC (пример без прокси)"
      : "Direct Physical NIC Channel (Sample Without Upstream)";
  }
  if (raw === "本地直出") {
    return locale === "ru" ? "Локальный прямой" : "Direct Local";
  }
  if (raw === "物理网卡直出") {
    return locale === "ru" ? "Прямой выход NIC" : "Direct Physical NIC";
  }
  if (raw === "硬件网卡直绑示例 · 建议导入您的 SOCKS5/HTTP 专线替换") {
    return locale === "ru"
      ? "Пример аппаратной привязки NIC · импортируйте свой SOCKS5/HTTP прокси"
      : "Hardware NIC sample · import your dedicated SOCKS5/HTTP proxy to replace";
  }
  if (raw === "订阅导入池") {
    return locale === "ru" ? "Пул подписок" : "Subscription Pool";
  }
  if (raw === "手动导入") {
    return locale === "ru" ? "Ручной импорт" : "Manual Import";
  }
  return raw;
}

export function translatePurityGradeLabel(grade: string | null | undefined, locale: Locale): string {
  const g = (grade || "").toUpperCase();
  if (locale === "zh-CN") {
    switch (g) {
      case "S": return "S 极纯净";
      case "A": return "A 优良";
      case "B": return "B 一般";
      case "C": return "C 机房风险";
      case "D": return "D 高危黑名单";
      default: return "未体检";
    }
  }
  if (locale === "ru") {
    switch (g) {
      case "S": return "S Чистый";
      case "A": return "A Хороший";
      case "B": return "B Средний";
      case "C": return "C Риск ЦОД";
      case "D": return "D Высокий риск";
      default: return "Не проверен";
    }
  }
  switch (g) {
    case "S": return "S Pristine";
    case "A": return "A Good";
    case "B": return "B Fair";
    case "C": return "C Datacenter Risk";
    case "D": return "D High Risk";
    default: return "Unchecked";
  }
}

export function translatePurityRiskBadge(raw: string | null | undefined, locale: Locale): string {
  if (!raw) return "";
  if (locale === "zh-CN") return raw;
  const exactMap: Record<string, { en: string; ru: string }> = {
    "极纯净住宅": { en: "Pristine Residential", ru: "Чистый резидентский" },
    "住宅家宽": { en: "Residential ISP", ru: "Резидентский ISP" },
    "优质ISP": { en: "Quality ISP", ru: "Качественный ISP" },
    "原生住宅": { en: "Native Residential", ru: "Нативный резидентский" },
    "商业宽带": { en: "Business Broadband", ru: "Бизнес-канал" },
    "双ISP家宽": { en: "Dual-ISP Residential", ru: "Двойной ISP" },
    "低风险": { en: "Low Risk", ru: "Низкий риск" },
    "中等风险": { en: "Medium Risk", ru: "Средний риск" },
    "高风险": { en: "High Risk", ru: "Высокий риск" },
    "机房IP": { en: "Datacenter IP", ru: "IP дата-центра" },
    "托管机房": { en: "Hosting / DC", ru: "Хостинг / ЦОД" },
    "代理特征": { en: "Proxy Signal", ru: "Признак прокси" },
    "VPN节点": { en: "VPN Exit", ru: "VPN-узел" },
    "Tor出口": { en: "Tor Exit", ru: "Выход Tor" },
    "高危黑名单": { en: "Blocklisted", ru: "В чёрном списке" },
    "滥用记录": { en: "Abuse Record", ru: "Жалобы Abuse" },
    "已体检": { en: "Audited", ru: "Проверен" },
    "未体检": { en: "Unchecked", ru: "Не проверен" },
    "直连通道": { en: "Direct Channel", ru: "Прямой канал" },
    "已连通": { en: "Reachable", ru: "Доступен" },
  };
  const hit = exactMap[raw.trim()];
  if (hit) return hit[locale];
  return translateBackendText(raw, locale);
}

export function translateTakeoverMode(raw: string | null | undefined, locale: Locale): string {
  if (!raw) return "";
  if (locale === "zh-CN") return raw;
  let m: RegExpMatchArray | null;
  if (raw === "Claude Code 配置直写 (~/.claude/settings.json)") {
    return locale === "ru"
      ? "Прямая запись конфигурации Claude Code (~/.claude/settings.json)"
      : "Claude Code Direct Config (~/.claude/settings.json)";
  }
  if ((m = raw.match(/^(.+?)\s+User\/settings\.json\s*热接管$/))) {
    return locale === "ru"
      ? `Горячий перехват User/settings.json (${m[1]})`
      : `${m[1]} User/settings.json Hot Takeover`;
  }
  if (raw === "Zed settings.json 原生代理字段热接管") {
    return locale === "ru"
      ? "Горячий перехват нативного поля прокси в Zed settings.json"
      : "Zed Native Proxy Field Hot Takeover (settings.json)";
  }
  if (raw === "Codex / ChatGPT 独立专线启动器") {
    return locale === "ru"
      ? "Выделенный лаунчер Codex / ChatGPT"
      : "Codex / ChatGPT Dedicated Launcher";
  }
  if ((m = raw.match(/^(.+?)\s+独立隔离启动脚本$/))) {
    return locale === "ru"
      ? `Изолированный скрипт запуска (${m[1]})`
      : `${m[1]} Isolated Launch Script`;
  }
  if ((m = raw.match(/^智能双模\s*·\s*模式 A（(.+?)\s*进程热桥接\s*·\s*原版客户端）$/))) {
    return locale === "ru"
      ? `Двойной режим · Режим A (мост процессов ${m[1]} · нативный клиент)`
      : `Dual Mode · Mode A (${m[1]} Process Hot Bridge · Native Client)`;
  }
  if ((m = raw.match(/^智能双模\s*·\s*模式 B（(.+?)\s*独立桌面容器直连\s*·\s*免 Clash）$/))) {
    return locale === "ru"
      ? `Двойной режим · Режим B (контейнер ${m[1]} · без Clash)`
      : `Dual Mode · Mode B (${m[1]} Isolated Desktop Container · No Clash)`;
  }
  return translateBackendText(raw, locale);
}

interface PatternRule {
  regex: RegExp;
  en: (...args: string[]) => string;
  ru: (...args: string[]) => string;
}

const BACKEND_TEXT_RULES: PatternRule[] = [
  // 配额总览顶部胶囊与窗口文案（来自 aph-telemetry）
  {
    regex: /^配额稳态\s*·\s*(\d+)\s*席活跃$/,
    en: (n) => `Quota OK · ${n} Active`,
    ru: (n) => `Квоты OK · ${n} актив.`,
  },
  {
    regex: /^配额稳态\s*·\s*(\d+)\s*席记录$/,
    en: (n) => `Quota OK · ${n} Tracked`,
    ru: (n) => `Квоты OK · ${n} учтено`,
  },
  {
    regex: /^配额待命$/,
    en: () => "Quota Standby",
    ru: () => "Квоты: ожидание",
  },
  {
    regex: /^今日预算已用\s*([0-9.]+)%$/,
    en: (p) => `Daily budget ${p}% used`,
    ru: (p) => `Дневной бюджет: ${p}%`,
  },
  {
    regex: /^(.+?)\s*流量\/期限告急$/,
    en: (name) => `${name} traffic/expiry critical`,
    ru: (name) => `${name}: трафик/срок истекает`,
  },
  {
    regex: /^(.+?)\s*接近配额阈值$/,
    en: (name) => `${name} nearing quota limit`,
    ru: (name) => `${name}: близко к лимиту`,
  },
  {
    regex: /^已用\s*([0-9.]+)%\s*·\s*剩\s*([0-9.]+)%$/,
    en: (u, r) => `${u}% used · ${r}% left`,
    ru: (u, r) => `Исп. ${u}% · Ост. ${r}%`,
  },
  {
    regex: /^余\s*([0-9.]+)%$/,
    en: (r) => `${r}% left`,
    ru: (r) => `Ост. ${r}%`,
  },
  {
    regex: /^剩\s*([0-9.,A-Za-z]+)\s*次$/,
    en: (n) => `${n} left`,
    ru: (n) => `Ост. ${n}`,
  },
  {
    regex: /^(\d+)\s*次调用$/,
    en: (n) => `${n} calls`,
    ru: (n) => `Вызовов: ${n}`,
  },
  {
    regex: /^无限制$/,
    en: () => "Unlimited",
    ru: () => "Безлимит",
  },
  {
    regex: /^CLI\s*实时$/,
    en: () => "CLI Live",
    ru: () => "CLI онлайн",
  },
  {
    regex: /^OAuth\s*实时$/,
    en: () => "OAuth Live",
    ru: () => "OAuth онлайн",
  },
  {
    regex: /^(\d+)d\s*(\d+)h\s*后重置$/,
    en: (d, h) => `Resets in ${d}d ${h}h`,
    ru: (d, h) => `Сброс через ${d}д ${h}ч`,
  },
  {
    regex: /^(\d+)h\s*(\d+)m\s*后重置$/,
    en: (h, m) => `Resets in ${h}h ${m}m`,
    ru: (h, m) => `Сброс через ${h}ч ${m}м`,
  },
  {
    regex: /^(\d+)m\s*后重置$/,
    en: (m) => `Resets in ${m}m`,
    ru: (m) => `Сброс через ${m}м`,
  },
  // 通用成功 / 状态短句
  {
    regex: /^已全部(启用|关闭)\s*(\d+)\s*个席位$/,
    en: (act, n) => `${act === "启用" ? "Enabled" : "Disabled"} all ${n} seats`,
    ru: (act, n) => `${act === "启用" ? "Включены" : "Отключены"} все ${n} слотов`,
  },
  {
    regex: /^已绑定席位\s*「?([^」]+)」?\s*至节点\s*「?([^」]+)」?$/,
    en: (seat, node) => `Bound seat "${seat}" to node "${node}"`,
    ru: (seat, node) => `Слот «${seat}» привязан к узлу «${node}»`,
  },
  {
    regex: /^已为席位\s*「?([^」]+)」?\s*解除节点绑定$/,
    en: (seat) => `Unbound proxy node from seat "${seat}"`,
    ru: (seat) => `Привязка узла снята со слота «${seat}»`,
  },
  {
    regex: /^CSRF\s*state\s*校验失败.*$/,
    en: () => "CSRF state verification failed. Please start authorization again.",
    ru: () => "Ошибка проверки CSRF state. Запустите авторизацию заново.",
  },
  {
    regex: /^本地一次性环回监听已就绪（10 分钟内有效），等待\s*(.+?)\s*授权回调\.\.\.$/,
    en: (p) => `Local one-time loopback listener is ready (valid for 10 min), waiting for ${p} callback...`,
    ru: (p) => `Локальный слушатель колбэка готов (10 мин), ожидание ответа ${p}...`,
  },
  {
    regex: /^OAuth 授权监听已超时（10 分钟），请重新发起$/,
    en: () => "OAuth listener timed out (10 minutes). Please start again.",
    ru: () => "Время ожидания OAuth истекло (10 минут). Начните заново.",
  },
  {
    regex: /^已被新的 OAuth 授权会话替代$/,
    en: () => "Replaced by a newer OAuth authorization session.",
    ru: () => "Заменено новой сессией авторизации OAuth.",
  },
  {
    regex: /^未找到该 OAuth 会话$/,
    en: () => "OAuth session not found.",
    ru: () => "Сессия OAuth не найдена.",
  },
  {
    regex: /^无效 URL$/,
    en: () => "Invalid URL.",
    ru: () => "Некорректный URL.",
  },
  {
    regex: /^仅允许打开 http:\/\/ 或 https:\/\/ 链接$/,
    en: () => "Only http:// and https:// links are allowed.",
    ru: () => "Разрешены только ссылки http:// и https://.",
  },
  {
    regex: /^当前 v([^\s]+)\s*已是最新版本，无需升级。?$/,
    en: (v) => `Current v${v} is already the latest version.`,
    ru: (v) => `Текущая версия v${v} уже актуальна.`,
  },
  {
    regex: /^检查更新失败[：:]\s*(.*)$/,
    en: (err) => `Update check failed: ${err}`,
    ru: (err) => `Ошибка проверки обновлений: ${err}`,
  },
  {
    regex: /^未找到指定席位(.*)$/,
    en: (rest) => `Seat not found${rest}`,
    ru: (rest) => `Слот не найден${rest}`,
  },
  {
    regex: /^未找到指定节点(.*)$/,
    en: (rest) => `Node not found${rest}`,
    ru: (rest) => `Узел не найден${rest}`,
  },
  {
    regex: /^未找到指定账号(.*)$/,
    en: (rest) => `Account not found${rest}`,
    ru: (rest) => `Аккаунт не найден${rest}`,
  },
  {
    regex: /^未检测到.*Clash.*运行.*$/,
    en: () => "No active Clash core detected; falling back to isolated container mode.",
    ru: () => "Активное ядро Clash не обнаружено; используется изолированный контейнер.",
  },
  {
    regex: /^已接管(.*)$/,
    en: (rest) => `Taken over${rest ? `: ${rest.replace(/^[：:，,\s]+/, "")}` : ""}`,
    ru: (rest) => `Перехвачено${rest ? `: ${rest.replace(/^[：:，,\s]+/, "")}` : ""}`,
  },
  {
    regex: /^未接管(.*)$/,
    en: (rest) => `Not taken over${rest ? `: ${rest.replace(/^[：:，,\s]+/, "")}` : ""}`,
    ru: (rest) => `Не перехвачено${rest ? `: ${rest.replace(/^[：:，,\s]+/, "")}` : ""}`,
  },
  {
    regex: /^物理网卡直出通道（无上游代理示例）$/,
    en: () => "Direct Physical NIC Channel (Sample Without Upstream)",
    ru: () => "Прямой канал физической NIC (пример без прокси)",
  },
  {
    regex: /^连接上游代理节点超时$/,
    en: () => "Connection to upstream proxy node timed out",
    ru: () => "Превышено время подключения к прокси-узлу",
  },
  {
    regex: /^清理完成.*释放\s*([0-9.]+\s*[A-Za-z]+).*$/,
    en: (size) => `Cleanup completed, freed ${size}.`,
    ru: (size) => `Очистка завершена, освобождено ${size}.`,
  },
];

/**
 * 常用后端短语词汇替换表（仅在非中文模式下且仍有中文时做保底可读性转译，保留原技术参数/域名/端口/错误码）
 */
const PHRASE_REPLACEMENTS: Array<[RegExp, { en: string; ru: string }]> = [
  [/接管操作失败（原配置未改动）[：:]\s*/g, { en: "Takeover failed (original config untouched): ", ru: "Ошибка перехвата (исходная конфигурация не изменена): " }],
  [/已自动回滚原配置/g, { en: "Original config rolled back automatically", ru: "Исходная конфигурация автоматически восстановлена" }],
  [/热重载返回/g, { en: "hot reload returned", ru: "горячая перезагрузка вернула" }],
  [/当前使用中账号/g, { en: "Active account", ru: "Активный аккаунт" }],
  [/账号需要安全验证/g, { en: "Account requires verification", ru: "Аккаунту требуется проверка" }],
  [/当前出口地区受限/g, { en: "Current exit region is restricted", ru: "Текущий регион выхода ограничен" }],
  [/授权已失效/g, { en: "Authorization revoked", ru: "Авторизация отозвана" }],
  [/已切换并专线启动/g, { en: "Switched and launched on dedicated route", ru: "Переключено и запущено по выделенному маршруту" }],
  [/已成功拉起/g, { en: "Successfully launched", ru: "Успешно запущено" }],
  [/拉起失败/g, { en: "Launch failed", ru: "Ошибка запуска" }],
  [/验证成功/g, { en: "Verification succeeded", ru: "Проверка пройдена" }],
  [/验证失败/g, { en: "Verification failed", ru: "Ошибка проверки" }],
  [/连接失败/g, { en: "Connection failed", ru: "Ошибка подключения" }],
  [/连接超时/g, { en: "Connection timed out", ru: "Тайм-аут подключения" }],
  [/请求超时/g, { en: "Request timed out", ru: "Тайм-аут запроса" }],
  [/端口被占用/g, { en: "Port is already in use", ru: "Порт уже занят" }],
  [/操作成功/g, { en: "Operation succeeded", ru: "Операция выполнена" }],
  [/操作失败/g, { en: "Operation failed", ru: "Ошибка операции" }],
  [/保存成功/g, { en: "Saved successfully", ru: "Успешно сохранено" }],
  [/保存失败/g, { en: "Save failed", ru: "Ошибка сохранения" }],
  [/导出成功/g, { en: "Exported successfully", ru: "Экспорт выполнен" }],
  [/导入成功/g, { en: "Imported successfully", ru: "Импорт выполнен" }],
  [/刷新成功/g, { en: "Refreshed successfully", ru: "Обновлено" }],
  [/同步成功/g, { en: "Synced successfully", ru: "Синхронизировано" }],
  [/同步失败/g, { en: "Sync failed", ru: "Ошибка синхронизации" }],
  [/请检查/g, { en: "Please check", ru: "Проверьте" }],
  [/请先/g, { en: "Please first ", ru: "Сначала " }],
  [/未配置/g, { en: "Not configured", ru: "Не настроено" }],
  [/未启动/g, { en: "Not running", ru: "Не запущен" }],
  [/运行中/g, { en: "Running", ru: "Запущен" }],
  [/已停止/g, { en: "Stopped", ru: "Остановлен" }],
  [/已启用/g, { en: "Enabled", ru: "Включён" }],
  [/已禁用/g, { en: "Disabled", ru: "Отключён" }],
  [/已暂停/g, { en: "Paused", ru: "Пауза" }],
  [/本地环回/g, { en: "Local loopback", ru: "Локальный loopback" }],
  [/物理直出/g, { en: "Direct physical", ru: "Прямой выход" }],
  [/未找到/g, { en: "Not found", ru: "Не найдено" }],
  [/已复制/g, { en: "Copied", ru: "Скопировано" }],
  [/已删除/g, { en: "Deleted", ru: "Удалено" }],
  [/已恢复/g, { en: "Restored", ru: "Восстановлено" }],
  [/已清除/g, { en: "Cleared", ru: "Очищено" }],
  [/已取消/g, { en: "Cancelled", ru: "Отменено" }],
  [/无可用/g, { en: "No available ", ru: "Нет доступных " }],
  [/节点/g, { en: "node", ru: "узел" }],
  [/席位/g, { en: "seat", ru: "слот" }],
  [/账号/g, { en: "account", ru: "аккаунт" }],
];

export function translateBackendText(raw: string | null | undefined, locale: Locale): string {
  if (!raw) return "";
  if (locale === "zh-CN") return raw;
  const trimmed = raw.trim();
  if (!trimmed) return "";

  // 无中文字符时原样返回（如纯英文 HTTP/TLS 错误）
  if (!/[\u4e00-\u9fff]/.test(trimmed)) {
    return trimmed;
  }

  for (const rule of BACKEND_TEXT_RULES) {
    const match = trimmed.match(rule.regex);
    if (match) {
      return rule[locale](...match.slice(1));
    }
  }

  let out = trimmed;
  for (const [re, repl] of PHRASE_REPLACEMENTS) {
    out = out.replace(re, repl[locale]);
  }
  return out;
}
