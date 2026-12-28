export type ProxyProtocol =
  | 'SOCKS5'
  | 'SOCKS4'
  | 'HTTP'
  | 'HTTPS'
  | 'DIRECT_PHYSICAL'
  | 'TROJAN'
  | 'SHADOWSOCKS'
  | 'VLESS'
  | 'HYSTERIA2'
  | 'TUIC'
  | 'WIREGUARD';

export interface ProxyNode {
  id: string;
  name: string;
  group: string;
  protocol: ProxyProtocol;
  host: string;
  port: number;
  username?: string | null;
  password?: string | null;
  hasCredential?: boolean;
  method?: string | null;
  sni?: string | null;
  allowInsecure?: boolean;
  insecureApproved?: boolean;
  sourceSubscriptionId?: string | null;
  extra?: Record<string, string> | null;
  requiresSidecarEngine?: boolean;
  engineKind?: 'native' | 'sing-box';
  isInfoEntry?: boolean;
  enabled: boolean;
  status: 'online' | 'offline' | 'unverified';
  latencyMs?: number | null;
  jitterMs?: number | null;
  lossRatePct?: number | null;
  exitIp: string;
  ispSummary: string;
  aiReachability: string[];
  lastCheckedAt?: string | null;
  purity?: NodePurityReport | null;
}

export interface NodePurityDimension {
  key: string;
  label: string;
  score: number;
  maxScore: number;
  detail: string;
  tone: 'ok' | 'warn' | 'critical';
}

export interface NodePurityReport {
  score: number;
  grade: 'S' | 'A' | 'B' | 'C' | string;
  gradeLabel: string;
  tone: 'ok' | 'indigo' | 'warn' | 'critical';
  asn?: string | null;
  asnOrg?: string | null;
  asnType: string;
  isDualIsp: boolean;
  ptrRecord?: string | null;
  ptrCategory: 'residential' | 'neutral' | 'datacenter' | string;
  countryCode?: string | null;
  asnCountryCode?: string | null;
  isBroadcastIp: boolean;
  exitTimezone?: string | null;
  isProxyOrVpn: boolean;
  isTor: boolean;
  isAbuser: boolean;
  ipqsFraudScore?: number | null;
  proxyCheckRisk?: number | null;
  peeringDbType?: string | null;
  confidence?: 'high' | 'medium' | 'low';
  dataSources?: string[];
  multiSourceAmplified: boolean;
  cloudflareChallenged: boolean;
  riskFlags: string[];
  recommendations: string[];
  analyzedExitIp?: string | null;
  aiProbeSignature?: string | null;
  dimensions: NodePurityDimension[];
  checkedAt: string;
}

export interface SeatRiskAlertDto {
  seatId: string;
  level: 'ok' | 'warn' | 'critical';
  summary: string;
  reasons: string[];
  sharedExitIpSeats: string[];
  timezoneMismatchHint?: string | null;
  recommendedNodeId?: string | null;
  recommendedNodeName?: string | null;
  recommendedNodeScore?: number | null;
}

export interface AppSeat {
  id: string;
  glyph: string;
  name: string;
  subtitle: string;
  processWin: string;
  processMac: string;
  localPort: number;
  boundNodeId?: string | null;
  relayNodeId?: string | null;
  fallbackNodeId?: string | null;
  devSplitNodeId?: string | null;
  enabled: boolean;
  killSwitchEnabled: boolean;
  allowSameGroupFailover: boolean;
  captureMode: string;
  launchCommandWin?: string | null;
  launchCommandMac?: string | null;
  expectedCountryCode?: string | null;
  customNoProxy?: string | null;
  customExecutablePath?: string | null;
  boundNodeSnapshotHash?: string | null;
  relayNodeSnapshotHash?: string | null;
  hasNodeDrift?: boolean;
  sortOrder?: number;
  isHidden?: boolean;
  isPinned?: boolean;
}

export interface ManagedAppInstance {
  id: string;
  baseSeatId: string;
  name: string;
  profileDir: string;
  localPort: number;
  boundNodeId: string;
  relayNodeId?: string | null;
  killSwitchEnabled: boolean;
  enabled: boolean;
  extraArgs?: string | null;
  workingDirectory?: string | null;
  lastLaunchedAt?: string | null;
}

export interface HubUiPreferences {
  closeAction: 'minimize_to_tray' | 'exit';
  trayLeftClickAction: 'toggle_flyout' | 'show_main' | 'toggle_mini';
  miniCardEnabled: boolean;
  miniCardX?: number | null;
  miniCardY?: number | null;
  webDavUrl?: string | null;
  webDavUsername?: string | null;
  webDavPassword?: string | null;
  webDavSyncPassphrase?: string | null;
  lastWebDavSyncAt?: string | null;
  hasWebDavPassword?: boolean;
  hasSyncPassphrase?: boolean;
  webDavSyncAccounts?: boolean;
  agyOauthClientId?: string | null;
  agyOauthClientSecret?: string | null;
  hasAgyOauthClientSecret?: boolean;
  seatSortMode?: 'frequency' | 'manual';
  accountQuotaRefreshMinutes?: number;
  accountQuotaRefreshAll?: boolean;
  inactiveAccountQuotaRefreshMinutes?: number;
  accountQuotaSmartRealtime?: boolean;
  language?: 'system' | 'zh-CN' | 'en' | 'ru' | string;
}

export interface AccountQuotaBucket {
  key: string;
  label: string;
  period?: '5h' | 'weekly' | string | null;
  remainingPercent: number;
  resetAt?: string | null;
  resetHint?: string | null;
  blockedByWeekly?: boolean;
  tone: 'ok' | 'indigo' | 'warn' | 'critical' | string;
}

export interface AccountQuotaSnapshot {
  planTier?: string | null;
  planLabel?: string | null;
  subscriptionExpiresAt?: string | null;
  buckets: AccountQuotaBucket[];
  source: string;
  fetchedAt?: string | null;
  error?: string | null;
}

export const CANONICAL_AGY_BUCKET_META: Record<
  string,
  { order: number; label: string; shortLabel: string; period: '5h' | 'weekly' }
> = {
  'gemini:5h': { order: 0, label: 'Gemini · 5h', shortLabel: 'Gemini 5h', period: '5h' },
  'gemini:weekly': { order: 1, label: 'Gemini · 7d', shortLabel: 'Gemini 7d', period: 'weekly' },
  'claude:5h': { order: 2, label: 'Claude · 5h', shortLabel: 'Claude 5h', period: '5h' },
  'claude:weekly': { order: 3, label: 'Claude · 7d', shortLabel: 'Claude 7d', period: 'weekly' }
};

export interface NormalizedAgyQuota {
  buckets: AccountQuotaBucket[];
  isLegacyCache: boolean;
}

/**
 * 严格收口 Antigravity 账号配额槽位，仅保留规范四槽位（Gemini · 5h/7d 与 Claude · 5h/7d），
 * 自动屏蔽历史旧版本遗留的 Gemini Flash / Gemini Pro / Claude 4.5 / 5h 额度等非规范缓存键。
 */
export function normalizeAgyQuotaBuckets(quota?: AccountQuotaSnapshot | null): NormalizedAgyQuota {
  if (!quota || !Array.isArray(quota.buckets) || quota.buckets.length === 0) {
    return { buckets: [], isLegacyCache: false };
  }
  const byKey = new Map<string, AccountQuotaBucket>();
  let hasNonCanonical = false;
  for (const b of quota.buckets) {
    const meta = CANONICAL_AGY_BUCKET_META[b.key];
    if (!meta) {
      hasNonCanonical = true;
      continue;
    }
    const existing = byKey.get(b.key);
    const normalized: AccountQuotaBucket = {
      ...b,
      label: meta.label,
      period: meta.period
    };
    if (!existing || normalized.remainingPercent < existing.remainingPercent) {
      byKey.set(b.key, normalized);
    }
  }
  const canonical = Array.from(byKey.values()).sort(
    (a, b) =>
      (CANONICAL_AGY_BUCKET_META[a.key]?.order ?? 99) -
      (CANONICAL_AGY_BUCKET_META[b.key]?.order ?? 99)
  );
  const isLegacySource =
    Boolean(quota.source) &&
    quota.source !== 'cloudcode_summary' &&
    quota.source !== 'cloudcode_models';
  const isLegacyCache = canonical.length === 0 || hasNonCanonical || isLegacySource;
  return { buckets: canonical, isLegacyCache };
}

/**
 * 格式化单个配额槽位的重置倒计时文案：
 * - 满额 100% 且处于 Google 满窗口惰性占位（resetAt - fetchedAt ≈ 5h 或 7d，或无 resetAt）时统一展示「满额待用」
 * - 已启动消耗（< 100%）且带 resetAt 时，直接基于当前本机时钟 nowMs 实时倒数，不必等待下一次 30m 刷新才跳动
 */
let activeApiLocale: 'zh-CN' | 'en' | 'ru' = 'zh-CN';

export function setActiveApiLocale(locale: 'zh-CN' | 'en' | 'ru'): void {
  activeApiLocale = locale;
}

export function getActiveApiLocale(): 'zh-CN' | 'en' | 'ru' {
  return activeApiLocale;
}

export function formatQuotaBucketResetLabel(
  bucket: AccountQuotaBucket,
  fetchedAtIso?: string | null,
  nowMs: number = Date.now(),
  locale: 'zh-CN' | 'en' | 'ru' = activeApiLocale
): { text: string; title?: string } {
  const isRu = locale === 'ru';
  const isEn = locale === 'en';
  if (bucket.remainingPercent >= 100) {
    if (!bucket.resetAt || bucket.resetHint === '满额待用') {
      return {
        text: isRu ? 'Полный запас' : (isEn ? 'Full & Ready' : '满额待用'),
        title: isRu
          ? 'Квота 100% не расходовалась; Google запускает таймер сброса только после первого запроса'
          : (isEn
            ? 'Quota is 100% unused; Google starts the reset timer only after the first prompt'
            : '配额满格未消耗；Google 仅在发出首次对话消耗后才启动重置倒计时')
      };
    }
    const resetTs = Date.parse(bucket.resetAt);
    const fetchedTs = fetchedAtIso ? Date.parse(fetchedAtIso) : NaN;
    if (Number.isFinite(resetTs) && Number.isFinite(fetchedTs)) {
      const deltaAtFetchSec = Math.round((resetTs - fetchedTs) / 1000);
      const isLazy5h =
        bucket.period === '5h' && deltaAtFetchSec >= 17700 && deltaAtFetchSec <= 18300;
      const isLazyWeekly =
        bucket.period === 'weekly' && deltaAtFetchSec >= 601200 && deltaAtFetchSec <= 608400;
      if (isLazy5h || isLazyWeekly) {
        return {
          text: isRu ? 'Полный запас' : (isEn ? 'Full & Ready' : '满额待用'),
          title: isRu
            ? 'Квота 100% не расходовалась; Google показывает окно-заглушку до первого диалога'
            : (isEn
              ? 'Quota is 100% unused; Google returns a placeholder full window until your first prompt starts the countdown'
              : '配额满格未消耗；Google 满额时始终返回满窗口占位时间，首次对话消耗后开始真正倒计时')
        };
      }
    }
  }

  if (bucket.resetAt) {
    const resetTs = Date.parse(bucket.resetAt);
    if (Number.isFinite(resetTs)) {
      const diffSec = Math.floor((resetTs - nowMs) / 1000);
      if (diffSec <= 0) {
        return {
          text: isRu ? 'Время сброса' : (isEn ? 'Reset Due' : '已到重置点'),
          title: isRu
            ? 'Расчётное время сброса наступило; дождитесь автообновления или нажмите ↻'
            : (isEn
              ? 'Estimated reset time reached; wait for auto-refresh or click ↻ to sync'
              : '预计已到达官方重置时间，下次自动刷新或点击 ↻ 即可同步最新配额')
        };
      }
      if (diffSec <= 60) {
        return { text: isRu ? 'Скоро сброс' : (isEn ? 'Resetting Soon' : '即将重置') };
      }
      const hours = Math.floor(diffSec / 3600);
      const mins = Math.floor((diffSec % 3600) / 60);
      if (hours >= 24) {
        const d = Math.floor(hours / 24);
        const h = hours % 24;
        return {
          text: isRu ? `Сброс ${d}д ${h}ч` : (isEn ? `Resets in ${d}d${h}h` : `${d}d${h}h 重置`)
        };
      }
      if (hours > 0) {
        const mm = String(mins).padStart(2, '0');
        return {
          text: isRu ? `Сброс ${hours}ч ${mm}м` : (isEn ? `Resets in ${hours}h${mm}m` : `${hours}h${mm}m 重置`)
        };
      }
      return {
        text: isRu ? `Сброс ${mins}м` : (isEn ? `Resets in ${mins}m` : `${mins}m 重置`)
      };
    }
  }

  const rawHint = bucket.resetHint;
  if (!rawHint || rawHint === '实时') {
    return { text: isRu ? 'Онлайн' : (isEn ? 'Live' : '实时') };
  }
  return { text: rawHint };
}

export interface MembershipExpiryDisplay {
  dateText: string;
  badgeText: string;
  tone: 'emerald' | 'indigo' | 'amber' | 'coral';
  state: 'ok' | 'soon' | 'today' | 'expired';
  daysDiff: number;
}

/**
 * 解析标准 YYYY-MM-DD 会员到期日期并按本地日历计算剩余天数与状态配色：
 * - > 30 天：emerald（充足）
 * - 8..30 天：indigo（正常）
 * - 1..7 天：amber（即将到期）
 * - 0 天 / < 0 天：coral（今日到期 / 已过期）
 */
export function formatMembershipExpiry(
  dateStr?: string | null,
  nowMs: number = Date.now(),
  locale: 'zh-CN' | 'en' | 'ru' = activeApiLocale
): MembershipExpiryDisplay | null {
  const raw = (dateStr ?? '').trim();
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(raw);
  if (!m) return null;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const target = new Date(year, month - 1, day);
  if (
    target.getFullYear() !== year ||
    target.getMonth() !== month - 1 ||
    target.getDate() !== day
  ) {
    return null;
  }
  const now = new Date(nowMs);
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const daysDiff = Math.round((target.getTime() - today.getTime()) / 86400000);
  const isRu = locale === 'ru';
  const isEn = locale === 'en';

  if (daysDiff < 0) {
    const overdue = Math.abs(daysDiff);
    return {
      dateText: raw,
      badgeText: isRu
        ? `Истёк ${overdue} дн.`
        : isEn
          ? `Expired ${overdue}d ago`
          : `已过期 ${overdue} 天`,
      tone: 'coral',
      state: 'expired',
      daysDiff
    };
  }
  if (daysDiff === 0) {
    return {
      dateText: raw,
      badgeText: isRu ? 'Истекает сегодня' : isEn ? 'Expires today' : '今日到期',
      tone: 'coral',
      state: 'today',
      daysDiff: 0
    };
  }
  const remainText = isRu
    ? `Ост. ${daysDiff} дн.`
    : isEn
      ? `${daysDiff}d left`
      : `剩 ${daysDiff} 天`;
  if (daysDiff <= 7) {
    return {
      dateText: raw,
      badgeText: remainText,
      tone: 'amber',
      state: 'soon',
      daysDiff
    };
  }
  return {
    dateText: raw,
    badgeText: remainText,
    tone: daysDiff > 30 ? 'emerald' : 'indigo',
    state: 'ok',
    daysDiff
  };
}

/**
 * 快捷在当前输入日期（若早于今天或未填写则从今天起算）基础上顺延指定月数，防止月末溢出跳月。
 */
export function shiftMembershipDateByMonths(
  baseDateStr?: string | null,
  months: number = 1
): string {
  const now = new Date();
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  let base = today;
  const raw = (baseDateStr ?? '').trim();
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(raw);
  if (m) {
    const y = Number(m[1]);
    const mo = Number(m[2]);
    const d = Number(m[3]);
    const parsed = new Date(y, mo - 1, d);
    if (
      parsed.getFullYear() === y &&
      parsed.getMonth() === mo - 1 &&
      parsed.getDate() === d &&
      parsed.getTime() >= today.getTime()
    ) {
      base = parsed;
    }
  }
  const targetYear = base.getFullYear();
  const targetMonthIndex = base.getMonth() + months;
  const maxDayInTargetMonth = new Date(targetYear, targetMonthIndex + 1, 0).getDate();
  const next = new Date(
    targetYear,
    targetMonthIndex,
    Math.min(base.getDate(), maxDayInTargetMonth)
  );
  const yy = String(next.getFullYear()).padStart(4, '0');
  const mm = String(next.getMonth() + 1).padStart(2, '0');
  const dd = String(next.getDate()).padStart(2, '0');
  return `${yy}-${mm}-${dd}`;
}

export interface AccountPublicDto {
  id: string;
  platform: string;
  email: string;
  displayName?: string | null;
  label?: string | null;
  source: 'oauth' | 'rt' | 'local' | 'device_code' | 'api_key' | string;
  authMode?: 'oauth' | 'api_key' | 'token' | 'device_code' | 'local' | string;
  providerMeta?: Record<string, string>;
  planTier?: string | null;
  membershipExpiresAt?: string | null;
  quota?: AccountQuotaSnapshot | null;
  boundNodeId?: string | null;
  status: 'active' | 'valid' | 'verify_required' | 'region_blocked' | 'revoked' | 'banned' | 'unverified' | string;
  lastError?: string | null;
  verifyUrl?: string | null;
  verifyReason?: string | null;
  expiryTimestamp: number;
  isActive: boolean;
  hasRefreshToken: boolean;
  hasApiKey?: boolean;
  hasPassword: boolean;
  hasRecoveryEmail: boolean;
  hasTotp: boolean;
  createdAt: string;
  lastRefreshedAt?: string | null;
  lastSwitchedAt?: string | null;
}

export interface AccountSecretsDto {
  id: string;
  email: string;
  apiKey?: string | null;
  password?: string | null;
  recoveryEmail?: string | null;
  totpSecret?: string | null;
  totpCode?: string | null;
  totpRemainingSec?: number | null;
  totpError?: string | null;
}

export interface AccountPoolSummaryDto {
  totalCount: number;
  activeAccountId?: string | null;
  activeEmail?: string | null;
  accounts: AccountPublicDto[];
}

export type AccountPlatformId =
  | 'antigravity'
  | 'codex'
  | 'claude'
  | 'gemini-cli'
  | 'cursor'
  | 'copilot'
  | 'kiro'
  | 'windsurf'
  | 'zed'
  | 'trae'
  | 'codebuddy'
  | 'grok-build'
  | 'opencode'
  | 'openclaw'
  | 'hermes'
  | 'pi'
  | 'minimax-code'
  | 'kimi-code'
  | 'deepseek-harness'
  | 'oh-my-pi';

export interface PlatformPoolSummaryDto {
  platform: AccountPlatformId | string;
  displayName: string;
  seatId: string;
  totalCount: number;
  activeAccountId?: string | null;
  activeEmail?: string | null;
  activeAuthMode?: string | null;
  localDetected: boolean;
  cooldownRemainingSecs?: number;
  accounts: AccountPublicDto[];
}

export function seatIdToAccountPlatform(seatId?: string | null): AccountPlatformId | null {
  const s = (seatId ?? '').trim().toLowerCase().split(':inst:')[0];
  if (s === 'agy' || s === 'antigravity') return 'antigravity';
  if (s === 'chatgpt' || s === 'chatgpt-desktop' || s === 'codex') return 'codex';
  if (s === 'claude' || s === 'claude-desktop' || s === 'claude-code') return 'claude';
  if (s === 'gemini-cli' || s === 'gemini') return 'gemini-cli';
  if (s === 'cursor') return 'cursor';
  if (s === 'vscode-copilot' || s === 'copilot' || s === 'github-copilot') return 'copilot';
  if (s === 'kiro') return 'kiro';
  if (s === 'windsurf' || s === 'codeium') return 'windsurf';
  if (s === 'zed') return 'zed';
  if (s === 'trae' || s === 'trae-cn') return 'trae';
  if (s === 'codebuddy' || s === 'codebuddy-cn') return 'codebuddy';
  if (s === 'grok-build' || s === 'grok' || s === 'xai') return 'grok-build';
  if (s === 'opencode') return 'opencode';
  if (s === 'openclaw') return 'openclaw';
  if (s === 'hermes') return 'hermes';
  if (s === 'pi') return 'pi';
  if (s === 'minimax-code' || s === 'minimax') return 'minimax-code';
  if (s === 'kimi-code' || s === 'kimi' || s === 'moonshot') return 'kimi-code';
  if (s === 'deepseek-harness' || s === 'deepseek') return 'deepseek-harness';
  if (s === 'oh-my-pi' || s === 'omp') return 'oh-my-pi';
  return null;
}

export interface AccountImportPreviewItem {
  lineNumber: number;
  email?: string | null;
  label?: string | null;
  valid: boolean;
  error?: string | null;
  hasRefreshToken: boolean;
  hasPassword: boolean;
  hasRecoveryEmail: boolean;
  hasTotp: boolean;
  platform?: string;
  platformName?: string;
  authMode?: string;
  hasAccessToken?: boolean;
  hasApiKey?: boolean;
}

export interface AccountImportPreviewResponse {
  total: number;
  validCount: number;
  credentialCount: number;
  isBundle?: boolean;
  encryptedBackup?: boolean;
  requiresPassphrase?: boolean;
  decryptError?: string | null;
  message?: string | null;
  platforms?: string[];
  items: AccountImportPreviewItem[];
}

export type AccountExportFormat = 'json' | 'txt' | 'txt_tokens' | 'csv' | 'aphbak';
export type AccountExportSecretLevel = 'full' | 'tokens_only' | 'redacted';
export type AccountExportScope = 'selected' | 'platform' | 'all';

export interface AccountExportRequest {
  scope: AccountExportScope;
  platform?: AccountPlatformId;
  accountIds?: string[];
  onlyValid?: boolean;
  format: AccountExportFormat;
  secretLevel: AccountExportSecretLevel;
  delimiter?: '----' | '|';
  includeAccessToken?: boolean;
  maskEmails?: boolean;
  passphrase?: string;
  saveToDisk?: boolean;
  previewOnly?: boolean;
}

export interface AccountExportResponse {
  ok: boolean;
  count: number;
  format: AccountExportFormat;
  secretLevel: AccountExportSecretLevel;
  fileName: string;
  savedPath?: string | null;
  content: string;
  maskedPreview: string;
}

export interface AccountSwitchStep {
  step: string;
  ok: boolean;
  detail: string;
}

export interface SubscriptionSourceDto {
  id: string;
  name: string;
  group: string;
  hostHint: string;
  maskedUrl: string;
  proxyUrl?: string | null;
  autoRefreshHours: number;
  lastSyncedAt?: string | null;
  nodeCount: number;
  driftCount: number;
  lastError?: string | null;
  uploadBytes?: number | null;
  downloadBytes?: number | null;
  totalBytes?: number | null;
  remainingBytes?: number | null;
  expireAt?: string | null;
  resetInDays?: number | null;
  infoEntryCount?: number;
}

export interface CountryCheckRecord {
  timestamp: string;
  seatId: string;
  expectedCountry?: string | null;
  observedCountry?: string | null;
  exitIp: string;
  latencyMs?: number | null;
  passed: boolean;
  reason: string;
}

export interface RecentConnectionEntry {
  timestamp: string;
  seatId: string;
  targetHost: string;
  targetPort: number;
  sniRecovered: boolean;
  routeSummary: string;
  bytesTx: number;
  bytesRx: number;
  durationMs: number;
  outcome: string;
}

export interface HubLogEntry {
  timestamp: string;
  level: string;
  category: string;
  message: string;
}

export interface UpdateCheckResult {
  ok: boolean;
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  publishedAt?: string | null;
  htmlUrl: string;
  releaseNotes?: string | null;
  assetName?: string | null;
  downloadUrl?: string | null;
  assetSizeBytes?: number | null;
  sha256SumsUrl?: string | null;
  canOneClickUpgrade?: boolean;
  error?: string | null;
}

export interface UpgradeProgressDto {
  state: 'idle' | 'downloading' | 'verifying' | 'launching' | 'ready_manual' | 'error';
  targetVersion?: string | null;
  assetName?: string | null;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  sha256Verified: boolean;
  installerPath?: string | null;
  message: string;
  updatedAt: string;
}

export interface NetworkAdapterInfo {
  id: string;
  name: string;
  description: string;
  interfaceIndex: number;
  iPv4Address?: string | null;
  iPv6InterfaceIndex?: number;
  iPv6Address?: string | null;
  gatewayAddress?: string | null;
  status: string;
  isVirtualOrTunnel: boolean;
  exclusionReason?: string | null;
  isSelected: boolean;
}

export interface IsolationSettings {
  defaultMixedPort: number;
  lockedPhysicalNicId?: string | null;
  autoBypassVirtualNics: boolean;
  tlsSniRecoveryEnabled: boolean;
  forceRemoteDns: boolean;
  directPhysicalDohEnabled: boolean;
  dohServerIp: string;
  globalKillSwitch: boolean;
  enableIpv6: boolean;
  customSingBoxPath?: string | null;
  autoHealthCheckEnabled?: boolean;
  autoHealthCheckMinutes?: number;
  injectWebRtcGuard?: boolean;
  alignExitTimezoneOnLaunch?: boolean;
  externalNetworkEnabled?: boolean;
  ipqsApiKey?: string | null;
  hasIpqsApiKey?: boolean;
  ipApiIsKey?: string | null;
  hasIpApiIsKey?: boolean;
}

export interface SidecarEngineStatus {
  installed: boolean;
  running: boolean;
  binaryPath?: string | null;
  version?: string | null;
  binarySha256?: string | null;
  activeL2NodeCount: number;
  boundInterface?: string | null;
  lastError?: string | null;
}

export interface SeatTrafficSnapshot {
  seatId: string;
  appName: string;
  localPort: number;
  boundNodeName: string;
  effectiveNodeName?: string | null;
  exitIp: string;
  activeConnections: number;
  totalConnections: number;
  bytesTx: number;
  bytesRx: number;
  bytesTxPerSec?: number;
  bytesRxPerSec?: number;
  sniRecoveredCount: number;
  killSwitchBlockedCount: number;
  ipv6BlockedCount?: number;
}

export interface SeatTakeoverStatus {
  seatId: string;
  isProcessRunning: boolean;
  supportsConfigTakeover: boolean;
  isTakenOver: boolean;
  modeSummary: string;
  targetPath?: string | null;
  launchExecutable?: string | null;
  statusHint: string;
}

export interface TunnelVerificationResult {
  ok: boolean;
  seatId: string;
  localPort: number;
  exitIp: string;
  latencyMs?: number | null;
  bytesTx: number;
  bytesRx: number;
  aiReachability: string[];
  message: string;
  node?: ProxyNode | null;
}

export interface ProjectMetadataDto {
  name: string;
  version: string;
  repoOwner: string;
  repoName: string;
  repoSlug: string;
  repoUrl: string;
  cloneUrl: string;
  author: string;
  description: string;
}

export interface SeatRiskCheckItem {
  key: string;
  title: string;
  status: 'ok' | 'warn' | 'critical';
  summary: string;
  detail: string;
  advice: string;
}

export interface SeatRiskCheckResult {
  seatId: string;
  seatName: string;
  overall: 'ok' | 'warn' | 'critical';
  checkedAt: string;
  checks: SeatRiskCheckItem[];
}

export interface OverviewResponse {
  project?: ProjectMetadataDto;
  os: 'win' | 'mac';
  arch: string;
  memoryMb: number;
  totalMemoryMb?: number;
  processTreeCount?: number;
  lockedNic?: NetworkAdapterInfo | null;
  hasDetectedTunnel: boolean;
  excludedVirtualNics: NetworkAdapterInfo[];
  isolation: IsolationSettings;
  seats: AppSeat[];
  instances?: ManagedAppInstance[];
  preferences?: HubUiPreferences;
  nodes: ProxyNode[];
  subscriptions?: SubscriptionSourceDto[];
  accountPool?: AccountPoolSummaryDto;
  platformPools?: PlatformPoolSummaryDto[];
  trafficSnapshots: SeatTrafficSnapshot[];
  seatTakeovers?: SeatTakeoverStatus[];
  quotaSummary?: QuotaOverviewDto | null;
  seatRiskAlerts?: SeatRiskAlertDto[];
  sidecarEngine?: SidecarEngineStatus;
  cliSnippets: Record<string, string>;
}

export interface SeatQuotaRule {
  billingMode: 'auto' | 'subscription_windows' | 'budget_usd' | 'token_quota';
  primaryWindowMinutes?: number | null;
  primaryLimit?: number | null;
  secondaryWindowMinutes?: number | null;
  secondaryLimit?: number | null;
  dailyBudgetUsd?: number | null;
  weeklyResetDayOfWeek?: number | null;
  weeklyResetHour?: number | null;
  externalCommand?: string | null;
  externalPollMinutes?: number;
}

export interface QuotaBudgetSettings {
  dailyBudgetUsd: number;
  monthlyBudgetUsd: number;
  warnPercent: number;
  criticalPercent: number;
  enableClaudeOAuthQuota?: boolean;
  enableCopilotQuota?: boolean;
  enableCursorQuota?: boolean;
  claudeOAuthPollMinutes?: number;
  seatRules: Record<string, SeatQuotaRule>;
}

export interface QuotaWindowDto {
  key: string;
  label: string;
  windowMinutes: number;
  usedPercent?: number | null;
  usedDisplay: string;
  subDisplay?: string | null;
  resetsAt?: string | null;
  isNativeServerPercent: boolean;
  tone: 'ok' | 'warn' | 'critical';
}

export interface AgentQuotaCardDto {
  seatId: string;
  appName: string;
  planBadge?: string | null;
  creditsBadge?: string | null;
  sourceKind?: 'native_log' | 'external_cli' | 'oauth_api' | 'local_estimate' | string;
  providerError?: string | null;
  liveFetchedAt?: string | null;
  isRunning: boolean;
  showCostMode?: boolean;
  todayCostUsd: number;
  todayRequests?: number;
  todayTokens: number;
  todayEffectiveInputTokens?: number;
  todayOutputTokens?: number;
  todayCacheHitRate?: number;
  latestContextTokens?: number;
  todayCacheSavedUsd: number;
  resetSince?: string | null;
  windows: QuotaWindowDto[];
  highestTone: 'ok' | 'warn' | 'critical';
  maxUsedPercent: number;
}

export interface SubscriptionTrafficCardDto {
  id: string;
  name: string;
  group: string;
  isManagedSubscription: boolean;
  autoRefreshHours: number;
  lastError?: string | null;
  nodeCount: number;
  infoEntryCount: number;
  usedBytes?: number | null;
  totalBytes?: number | null;
  remainingBytes?: number | null;
  usedPercent?: number | null;
  remainingPercent?: number | null;
  expireAt?: string | null;
  remainingDays?: number | null;
  resetInDays?: number | null;
  tone: 'ok' | 'warn' | 'critical';
}

export interface QuotaOverviewDto {
  dailySpentUsd: number;
  dailyBudgetUsd: number;
  dailyUsedPercent?: number | null;
  monthlySpentUsd: number;
  monthlyBudgetUsd: number;
  monthlyUsedPercent?: number | null;
  burnRateUsdPerHour: number;
  todayCacheSavedUsd: number;
  cacheSavingsRatioPercent: number;
  todayTotalTokens?: number;
  weekTotalTokens?: number;
  todayTotalRequests?: number;
  weekTotalRequests?: number;
  todayCacheHitRate?: number;
  warnPercent: number;
  criticalPercent: number;
  headlineStatus: string;
  headlineTone: 'ok' | 'warn' | 'critical';
  activeAgents: AgentQuotaCardDto[];
  trafficPools: SubscriptionTrafficCardDto[];
}

export interface BatchParseResult {
  totalLines: number;
  validCount: number;
  duplicateCount: number;
  errorCount: number;
  items: {
    lineNumber: number;
    rawLine: string;
    valid: boolean;
    isDuplicate: boolean;
    errorReason?: string | null;
    node?: ProxyNode | null;
  }[];
}

export interface UsageLogEntry {
  id: string;
  timestamp: string;
  appName: string;
  source: string;
  model: string;
  effectiveInputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  totalTokens: number;
  durationSeconds: number;
  firstTokenSeconds?: number | null;
  tokensPerSecond?: number | null;
  costUsd?: number | null;
  cacheSavedUsd?: number;
  isPriced: boolean;
  workspace?: string | null;
  conversationId?: string | null;
}

export interface WorkspaceUsageSummary {
  workspace: string;
  requests: number;
  totalTokens: number;
  costUsd: number;
  topApp: string;
  topModel: string;
}

export interface ConversationAuditReport {
  conversationId: string;
  appName: string;
  workspace?: string | null;
  filePath?: string | null;
  totalTurns: number;
  peakContextTokens: number;
  totalCostUsd: number;
  totalCacheSavedUsd: number;
  contextGrowthRatio: number;
  optimizationHint?: string | null;
  toolBreakdown: { toolName: string; calls: number }[];
  turns: {
    turnIndex: number;
    timestamp: string;
    model: string;
    inputTokens: number;
    outputTokens: number;
    cacheReadTokens: number;
    cumulativeContextTokens: number;
    durationSeconds: number;
    costUsd?: number | null;
    toolsCalled: string[];
  }[];
}

export interface DailyHeatmapCell {
  date: string;
  requests: number;
  totalTokens: number;
  costUsd: number;
  level: number;
}

export interface UsageBucketPoint {
  label: string;
  requests: number;
  totalTokens: number;
  effectiveInputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheHitRate: number;
  costUsd: number;
}

export interface ModelUsageSummary {
  model: string;
  requests: number;
  effectiveInputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  cacheHitRate: number;
  avgTokensPerSecond: number;
  costUsd: number;
  hasPricing: boolean;
}

export interface AppUsageAndProxySummary {
  appName: string;
  requests: number;
  totalTokens: number;
  cacheHitRate: number;
  costUsd: number;
  seatPort?: string | null;
  boundNodeName?: string | null;
  exitIp?: string | null;
  proxyConnections: number;
  bytesTx: number;
  bytesRx: number;
}

export interface UsageDashboardResponse {
  range: string;
  lastSyncedAt?: string | null;
  scannedFilesCount: number;
  syncElapsedMs: number;
  totalCostUsd: number;
  totalCacheSavedUsd?: number;
  totalRequests: number;
  totalTokens: number;
  effectiveInputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  cacheHitRate: number;
  pricedRequests: number;
  unpricedRequests: number;
  activeDaysLastYear?: number;
  activityHeatmap?: DailyHeatmapCell[];
  totalProxyTxBytes: number;
  totalProxyRxBytes: number;
  totalProxyTxBytesPerSec?: number;
  totalProxyRxBytesPerSec?: number;
  totalProxyConnections: number;
  appChips: { name: string; count: number }[];
  availableModels: string[];
  timeline: UsageBucketPoint[];
  logs: UsageLogEntry[];
  totalLogsCount: number;
  page: number;
  pageSize: number;
  modelBreakdown: ModelUsageSummary[];
  appAndProxyBreakdown: AppUsageAndProxySummary[];
  workspaceBreakdown?: WorkspaceUsageSummary[];
  quota?: QuotaOverviewDto | null;
}

export interface ModelPricingRule {
  pattern: string;
  displayName: string;
  inputPerMillion: number;
  outputPerMillion: number;
  cacheReadPerMillion: number;
  cacheWritePerMillion: number;
  isCustom: boolean;
}

export interface StorageStatsDto {
  hubDir: string;
  totalBytes: number;
  fileCount: number;
  takeoverBackupCount: number;
  tempFileCount: number;
  launcherFileCount: number;
  profileCount: number;
}

export interface StorageCleanupResult {
  removedFiles: number;
  freedBytes: number;
  message: string;
  stats: StorageStatsDto;
}

const API_TOKEN_STORAGE_KEY = 'aph_api_token';

/**
 * 读取当前本地控制面会话令牌：
 * 1) 优先 Tauri 宿主通过 initialization_script 注入的内存全局变量 window.__APH_API_TOKEN__；
 * 2) 若通过外部浏览器带 ?aph_token=... 进入，则转存 sessionStorage 并立即从地址栏抹除；
 * 3) 回退读取 sessionStorage 缓存。
 */
export function getApiToken(): string {
  if (typeof window === 'undefined') return '';
  const injected = (window as unknown as { __APH_API_TOKEN__?: unknown }).__APH_API_TOKEN__;
  if (typeof injected === 'string' && injected.trim().length > 0) {
    return injected.trim();
  }
  try {
    const params = new URLSearchParams(window.location.search);
    const queryToken = params.get('aph_token')?.trim();
    if (queryToken) {
      window.sessionStorage.setItem(API_TOKEN_STORAGE_KEY, queryToken);
      params.delete('aph_token');
      const nextSearch = params.toString();
      const nextUrl = `${window.location.pathname}${nextSearch ? `?${nextSearch}` : ''}${window.location.hash}`;
      window.history.replaceState(null, '', nextUrl);
      return queryToken;
    }
    return window.sessionStorage.getItem(API_TOKEN_STORAGE_KEY)?.trim() ?? '';
  } catch {
    return '';
  }
}

async function requestJson<T>(url: string, init?: RequestInit, timeoutMs = 8000): Promise<T> {
  const ctrl = new AbortController();
  const extSignal = init?.signal;
  let timedOut = false;

  const onExternalAbort = () => ctrl.abort();
  if (extSignal) {
    if (extSignal.aborted) {
      ctrl.abort();
    } else {
      extSignal.addEventListener('abort', onExternalAbort, { once: true });
    }
  }

  const timer = window.setTimeout(() => {
    timedOut = true;
    ctrl.abort();
  }, Math.max(1500, timeoutMs));

  const apiToken = getApiToken();

  try {
    const res = await fetch(url, {
      ...init,
      signal: ctrl.signal,
      headers: {
        'Content-Type': 'application/json',
        'Accept-Language': activeApiLocale,
        ...(apiToken ? { 'X-APH-Token': apiToken } : {}),
        ...(init?.headers ?? {})
      }
    });
    if (!res.ok) {
      const txt = await res.text();
      try {
        const parsed = JSON.parse(txt) as { message?: string };
        if (parsed?.message) throw new Error(parsed.message);
      } catch (inner) {
        if (inner instanceof Error && inner.message && inner.message !== txt && !inner.message.startsWith('Unexpected token')) {
          throw inner;
        }
      }
      throw new Error(txt || `HTTP ${res.status}`);
    }
    return res.json() as Promise<T>;
  } catch (err) {
    if (timedOut && !extSignal?.aborted) {
      const secs = Math.round(timeoutMs / 1000);
      const timeoutMsg =
        activeApiLocale === 'ru'
          ? `Превышено время ожидания (${secs} с), запрос остановлен`
          : (activeApiLocale === 'en'
            ? `Request timed out (${secs}s) and was stopped automatically`
            : `请求超时（${secs}s），已自动停止`);
      throw new Error(timeoutMsg);
    }
    throw err;
  } finally {
    window.clearTimeout(timer);
    extSignal?.removeEventListener('abort', onExternalAbort);
  }
}

export const api = {
  getOverview: () => requestJson<OverviewResponse>('/api/overview'),
  checkNodePurity: (id: string, force = false) =>
    requestJson<ProxyNode>(`/api/nodes/${id}/purity${force ? '?force=true' : ''}`, { method: 'POST' }, 20000),
  checkAllNodesPurity: (force = false) =>
    requestJson<{ analyzed: number; totalCandidates: number; skippedOffline?: number; skippedNoExitIp?: number; nodes: ProxyNode[] }>(
      `/api/nodes/purity-all${force ? '?force=true' : ''}`,
      { method: 'POST' },
      190000
    ),
  addManualNode: (body: {
    protocol: ProxyProtocol;
    name: string;
    group: string;
    host: string;
    port: number;
    username?: string;
    password?: string;
    method?: string;
    sni?: string;
    allowInsecure?: boolean;
    extra?: Record<string, string>;
  }) => requestJson<ProxyNode>('/api/nodes/manual', { method: 'POST', body: JSON.stringify(body) }),
  fetchSubscription: (url: string, defaultGroup: string, proxyUrl?: string) =>
    requestJson<{ rawText: string; preview: BatchParseResult; detectedFormat: string; suggestedTitle?: string }>('/api/nodes/fetch-subscription', {
      method: 'POST',
      body: JSON.stringify({ url, defaultGroup, proxyUrl: proxyUrl?.trim() || undefined })
    }, 22000),
  getSubscriptions: () => requestJson<SubscriptionSourceDto[]>('/api/subscriptions'),
  upsertSubscription: (body: { id?: string; name?: string; url: string; group?: string; proxyUrl?: string; autoRefreshHours?: number }) =>
    requestJson<{ subscription: SubscriptionSourceDto; diff: { addedCount: number; updatedCount: number; removedCount: number; driftCount: number; totalInSubscription: number } }>(
      '/api/subscriptions',
      { method: 'POST', body: JSON.stringify(body) },
      22000
    ),
  refreshSubscription: (id: string) =>
    requestJson<{ subscription: SubscriptionSourceDto; diff: { addedCount: number; updatedCount: number; removedCount: number; driftCount: number; totalInSubscription: number } }>(
      `/api/subscriptions/${id}/refresh`,
      { method: 'POST' },
      22000
    ),
  deleteSubscription: (id: string, removeNodes = false) =>
    requestJson<{
      removed: number;
      removedNodes?: number;
      removedInfoEntries?: number;
      keptBoundNodes?: number;
    }>(`/api/subscriptions/${id}?removeNodes=${removeNodes}`, { method: 'DELETE' }),
  approveNodeInsecure: (id: string) =>
    requestJson<ProxyNode>(`/api/nodes/${id}/approve-insecure`, { method: 'POST' }),
  previewBatch: (rawText: string, defaultProtocol: ProxyProtocol, defaultGroup: string) =>
    requestJson<BatchParseResult>('/api/nodes/batch-preview', {
      method: 'POST',
      body: JSON.stringify({ rawText, defaultProtocol, defaultGroup })
    }),
  importBatch: (rawText: string, defaultProtocol: ProxyProtocol, defaultGroup: string) =>
    requestJson<{ addedCount: number; duplicateCount: number; errorCount: number }>('/api/nodes/batch-import', {
      method: 'POST',
      body: JSON.stringify({ rawText, defaultProtocol, defaultGroup })
    }),
  deleteNode: (id: string) => requestJson<{ removed: number }>(`/api/nodes/${id}`, { method: 'DELETE' }),
  verifyNode: (id: string, signal?: AbortSignal) => requestJson<ProxyNode>(`/api/nodes/${id}/verify`, { method: 'POST', signal }, 12000),
  verifyAllNodes: (signal?: AbortSignal) => requestJson<ProxyNode[]>('/api/nodes/verify-all', { method: 'POST', signal }, 190000),
  updateSeat: (id: string, body: {
    enabled?: boolean;
    boundNodeId?: string;
    relayNodeId?: string;
    fallbackNodeId?: string;
    devSplitNodeId?: string;
    killSwitchEnabled?: boolean;
    expectedCountryCode?: string;
    customNoProxy?: string;
    customExecutablePath?: string;
    acknowledgeDrift?: boolean;
    isHidden?: boolean;
    isPinned?: boolean;
    sortOrder?: number;
  }) =>
    requestJson<AppSeat>(`/api/seats/${id}`, { method: 'PUT', body: JSON.stringify(body) }),
  reorderSeats: (orderedSeatIds: string[]) =>
    requestJson<AppSeat[]>('/api/seats/reorder', { method: 'POST', body: JSON.stringify({ orderedSeatIds }) }),
  toggleAllSeats: (enabled: boolean) =>
    requestJson<AppSeat[]>('/api/seats/toggle-all', { method: 'POST', body: JSON.stringify({ enabled }) }),
  setSeatTakeover: (id: string, enabled: boolean) =>
    requestJson<{ ok: boolean; message: string; seat?: AppSeat; status: SeatTakeoverStatus; seatTakeovers: SeatTakeoverStatus[] }>(
      `/api/seats/${id}/takeover`,
      { method: 'POST', body: JSON.stringify({ enabled }) }
    ),
  launchSeatApp: (id: string) =>
    requestJson<{ ok: boolean; blockedByCountryGuard?: boolean; countryCheck?: CountryCheckRecord; message: string; seatTakeovers: SeatTakeoverStatus[] }>(
      `/api/seats/${id}/launch`,
      { method: 'POST' },
      12000
    ),
  restartSeatApp: (id: string) =>
    requestJson<{ ok: boolean; message: string; seatTakeovers: SeatTakeoverStatus[] }>(
      `/api/seats/${id}/restart`,
      { method: 'POST' },
      15000
    ),
  focusSeatApp: (id: string) =>
    requestJson<{ ok: boolean; message: string }>(
      `/api/seats/${id}/focus`,
      { method: 'POST' },
      6000
    ),
  getAgyAccounts: () =>
    requestJson<{
      totalCount: number;
      activeAccountId?: string | null;
      activeEmail?: string | null;
      oauthConfigured: boolean;
      oauthSourceLabel?: string;
      accounts: AccountPublicDto[];
    }>('/api/accounts/antigravity'),
  previewAgyImport: (rawText: string, passphrase?: string) =>
    requestJson<AccountImportPreviewResponse>('/api/accounts/antigravity/import-preview', {
      method: 'POST',
      body: JSON.stringify({ rawText, passphrase: passphrase || undefined })
    }),
  importAgyRt: (body: { rawText: string; boundNodeId?: string; labelPrefix?: string; skipVerify?: boolean; passphrase?: string }) =>
    requestJson<{
      importedCount: number;
      failedCount: number;
      crossPlatform?: boolean;
      encryptedBackup?: boolean;
      importedPlatforms?: string[];
      results: { lineNumber: number; platform?: string; ok: boolean; id?: string; email?: string | null; message: string }[];
      accounts: AccountPublicDto[];
    }>('/api/accounts/antigravity/import-rt', {
      method: 'POST',
      body: JSON.stringify(body)
    }, 180000),
  importLocalAgyAccount: () =>
    requestJson<{ ok: boolean; account: AccountPublicDto; accounts: AccountPublicDto[] }>(
      '/api/accounts/antigravity/import-local',
      { method: 'POST' },
      15000
    ),
  queryAgyAccountSecrets: (id: string) =>
    requestJson<AccountSecretsDto>(`/api/accounts/antigravity/${encodeURIComponent(id)}/secrets`, {
      method: 'POST'
    }),
  updateAgyAccount: (id: string, body: {
    label?: string;
    planTier?: string;
    clearPlanTier?: boolean;
    membershipExpiresAt?: string;
    clearMembershipExpiresAt?: boolean;
    boundNodeId?: string;
    clearBoundNode?: boolean;
    accountPassword?: string;
    clearPassword?: boolean;
    recoveryEmail?: string;
    clearRecoveryEmail?: boolean;
    totpSecret?: string;
    clearTotp?: boolean;
  }) =>
    requestJson<AccountPublicDto>(`/api/accounts/antigravity/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(body)
    }),
  deleteAgyAccount: (id: string) =>
    requestJson<{ removed: number }>(`/api/accounts/antigravity/${encodeURIComponent(id)}`, {
      method: 'DELETE'
    }),
  refreshAgyAccount: (id: string) =>
    requestJson<{ ok: boolean; nodeName: string; account: AccountPublicDto }>(
      `/api/accounts/antigravity/${encodeURIComponent(id)}/refresh`,
      { method: 'POST' },
      30000
    ),
  switchAgyAccount: (
    id: string,
    body?: { autoRestart?: boolean; resetUsageAnchor?: boolean; syncSeatNode?: boolean; forceSwitch?: boolean }
  ) =>
    requestJson<{
      ok: boolean;
      switchedEmail: string;
      nodeName: string;
      failoverFrom?: string | null;
      warning?: string | null;
      writtenTargets: string[];
      launched: boolean;
      message: string;
      steps: AccountSwitchStep[];
      accounts: AccountPublicDto[];
    }>(`/api/accounts/antigravity/${encodeURIComponent(id)}/switch`, {
      method: 'POST',
      body: JSON.stringify(body ?? { autoRestart: true, syncSeatNode: true })
    }, 30000),
  launchAgyVerifyBrowser: (id: string, body?: { mode?: 'verify' | 'reauth' }) =>
    requestJson<{
      ok: boolean;
      alreadyRunning?: boolean;
      mode: 'verify' | 'reauth' | string;
      nodeName: string;
      browserLabel: string;
      proxyPort: number;
      targetUrl: string;
      sessionId?: string | null;
      message: string;
    }>(`/api/accounts/antigravity/${encodeURIComponent(id)}/verify-browser`, {
      method: 'POST',
      body: JSON.stringify(body ?? { mode: 'verify' })
    }, 20000),
  startAgyOAuth: (body: { boundNodeId?: string; label?: string; openBrowser?: boolean }) =>
    requestJson<{ sessionId: string; authUrl: string; redirectUri: string; status: string; message?: string }>(
      '/api/accounts/antigravity/oauth/start',
      { method: 'POST', body: JSON.stringify(body) },
      12000
    ),
  getAgyOAuthStatus: (sessionId: string) =>
    requestJson<{
      sessionId: string;
      status: 'pending' | 'exchanging' | 'completed' | 'cancelled' | 'error';
      message?: string | null;
      redirectUri: string;
      account?: AccountPublicDto | null;
    }>(`/api/accounts/antigravity/oauth/status?sessionId=${encodeURIComponent(sessionId)}`),
  submitAgyOAuthManual: (sessionId: string, callbackInput: string) =>
    requestJson<{ ok: boolean; account: AccountPublicDto }>('/api/accounts/antigravity/oauth/callback-manual', {
      method: 'POST',
      body: JSON.stringify({ sessionId, callbackInput })
    }, 20000),
  cancelAgyOAuth: (sessionId: string) =>
    requestJson<{ ok: boolean }>('/api/accounts/antigravity/oauth/cancel', {
      method: 'POST',
      body: JSON.stringify({ sessionId })
    }),

  // 统一多应用账号管理 API（Phase 1：Codex / Claude Code / Gemini CLI + Antigravity）
  captureLocalPlatformAccount: (platform: AccountPlatformId) =>
    requestJson<{ ok: boolean; account: AccountPublicDto; accounts: AccountPublicDto[] }>(
      `/api/accounts/${encodeURIComponent(platform)}/capture-local`,
      { method: 'POST' },
      25000
    ),
  addPlatformApiKey: (
    platform: AccountPlatformId,
    body: {
      name?: string;
      apiKey: string;
      apiBaseUrl?: string;
      modelOverride?: string;
      claudeAuthEnv?: string;
      boundNodeId?: string;
      label?: string;
    }
  ) =>
    requestJson<{ ok: boolean; account: AccountPublicDto; accounts: AccountPublicDto[] }>(
      `/api/accounts/${encodeURIComponent(platform)}/add-api-key`,
      { method: 'POST', body: JSON.stringify(body) },
      15000
    ),
  previewPlatformImport: (platform: AccountPlatformId, rawText: string, passphrase?: string) =>
    requestJson<AccountImportPreviewResponse>(`/api/accounts/${encodeURIComponent(platform)}/import-preview`, {
      method: 'POST',
      body: JSON.stringify({ rawText, passphrase: passphrase || undefined })
    }),
  importPlatformAccounts: (
    platform: AccountPlatformId,
    body: { rawText: string; boundNodeId?: string; labelPrefix?: string; skipVerify?: boolean; passphrase?: string }
  ) =>
    requestJson<{
      importedCount: number;
      failedCount: number;
      crossPlatform?: boolean;
      encryptedBackup?: boolean;
      importedPlatforms?: string[];
      results: Array<{ lineNumber: number; platform?: string; ok: boolean; id?: string; email?: string | null; message: string }>;
      accounts: AccountPublicDto[];
    }>(`/api/accounts/${encodeURIComponent(platform)}/import`, { method: 'POST', body: JSON.stringify(body) }, 180000),
  exportAccounts: (body: AccountExportRequest) =>
    requestJson<AccountExportResponse>(
      '/api/accounts/export',
      { method: 'POST', cache: 'no-store', body: JSON.stringify(body) },
      25000
    ),
  revealExportedAccountFile: (fileName: string) =>
    requestJson<{ ok: boolean; path: string }>(
      '/api/accounts/export/reveal',
      { method: 'POST', body: JSON.stringify({ fileName }) },
      8000
    ),
  startPlatformOAuth: (
    platform: AccountPlatformId,
    body: {
      boundNodeId?: string;
      label?: string;
      openBrowser?: boolean;
      mode?: 'oauth' | 'device_code';
      region?: string;
      startUrl?: string;
    }
  ) =>
    requestJson<{
      sessionId: string;
      mode?: 'oauth' | 'device_code' | 'poll';
      authUrl: string;
      redirectUri?: string;
      userCode?: string;
      verificationUrl?: string;
      intervalSeconds?: number;
      status: string;
      message?: string;
    }>(`/api/accounts/${encodeURIComponent(platform)}/oauth/start`, { method: 'POST', body: JSON.stringify(body) }, 20000),
  getPlatformOAuthStatus: (platform: AccountPlatformId, sessionId: string) =>
    requestJson<{
      sessionId: string;
      platform?: string;
      status: 'pending' | 'exchanging' | 'completed' | 'cancelled' | 'error';
      message?: string | null;
      redirectUri: string;
      userCode?: string | null;
      verificationUrl?: string | null;
      account?: AccountPublicDto | null;
    }>(`/api/accounts/${encodeURIComponent(platform)}/oauth/status?sessionId=${encodeURIComponent(sessionId)}`),
  submitPlatformOAuthManual: (platform: AccountPlatformId, sessionId: string, callbackInput: string) =>
    requestJson<{ ok: boolean; account: AccountPublicDto }>(
      `/api/accounts/${encodeURIComponent(platform)}/oauth/callback-manual`,
      { method: 'POST', body: JSON.stringify({ sessionId, callbackInput }) },
      35000
    ),
  cancelPlatformOAuth: (platform: AccountPlatformId, sessionId: string) =>
    requestJson<{ ok: boolean }>(`/api/accounts/${encodeURIComponent(platform)}/oauth/cancel`, {
      method: 'POST',
      body: JSON.stringify({ sessionId })
    }),
  queryPlatformAccountSecrets: (platform: AccountPlatformId, id: string) =>
    requestJson<AccountSecretsDto>(
      `/api/accounts/${encodeURIComponent(platform)}/${encodeURIComponent(id)}/secrets`,
      { method: 'POST', cache: 'no-store' }
    ),
  updatePlatformAccount: (
    platform: AccountPlatformId,
    id: string,
    body: {
      label?: string;
      planTier?: string;
      clearPlanTier?: boolean;
      membershipExpiresAt?: string;
      clearMembershipExpiresAt?: boolean;
      boundNodeId?: string;
      clearBoundNode?: boolean;
      accountPassword?: string;
      clearPassword?: boolean;
      recoveryEmail?: string;
      clearRecoveryEmail?: boolean;
      totpSecret?: string;
      clearTotp?: boolean;
      apiKey?: string;
      clearApiKey?: boolean;
      apiBaseUrl?: string;
      clearApiBaseUrl?: boolean;
      modelOverride?: string;
      claudeAuthEnv?: string;
    }
  ) =>
    requestJson<AccountPublicDto>(
      `/api/accounts/${encodeURIComponent(platform)}/${encodeURIComponent(id)}`,
      { method: 'PATCH', body: JSON.stringify(body) }
    ),
  deletePlatformAccount: (platform: AccountPlatformId, id: string) =>
    requestJson<{ removed: number }>(
      `/api/accounts/${encodeURIComponent(platform)}/${encodeURIComponent(id)}`,
      { method: 'DELETE' }
    ),
  refreshPlatformAccount: (platform: AccountPlatformId, id: string) =>
    requestJson<{
      ok: boolean;
      nodeName: string;
      message?: string;
      latencyMs?: number;
      modelCount?: number;
      account: AccountPublicDto;
    }>(
      `/api/accounts/${encodeURIComponent(platform)}/${encodeURIComponent(id)}/refresh`,
      { method: 'POST' },
      35000
    ),
  switchPlatformAccount: (
    platform: AccountPlatformId,
    id: string,
    body: {
      autoRestart?: boolean;
      syncSeatNode?: boolean;
      resetUsageAnchor?: boolean;
      launchTerminal?: boolean;
      isolatedHome?: boolean;
      closeRunningApp?: boolean;
      forceSwitch?: boolean;
    }
  ) =>
    requestJson<{
      ok: boolean;
      switchedEmail: string;
      nodeName: string;
      failoverFrom?: string | null;
      warning?: string | null;
      writtenTargets: string[];
      launched: boolean;
      message: string;
      steps: AccountSwitchStep[];
      accounts: AccountPublicDto[];
    }>(
      `/api/accounts/${encodeURIComponent(platform)}/${encodeURIComponent(id)}/switch`,
      { method: 'POST', body: JSON.stringify(body) },
      45000
    ),
  getInstances: () => requestJson<ManagedAppInstance[]>('/api/instances'),
  createInstance: (body: { baseSeatId: string; name: string; profileDir?: string; boundNodeId?: string; extraArgs?: string; workingDirectory?: string }) =>
    requestJson<ManagedAppInstance>('/api/instances', { method: 'POST', body: JSON.stringify(body) }),
  updateInstance: (id: string, body: { enabled?: boolean; boundNodeId?: string; killSwitchEnabled?: boolean; name?: string; extraArgs?: string; workingDirectory?: string }) =>
    requestJson<ManagedAppInstance>(`/api/instances/${id}`, { method: 'PUT', body: JSON.stringify(body) }),
  deleteInstance: (id: string, cleanupDir = false) =>
    requestJson<{ ok: boolean; message: string }>(`/api/instances/${id}${cleanupDir ? '?cleanupDir=true' : ''}`, { method: 'DELETE' }),
  launchInstance: (id: string) => requestJson<{ ok: boolean; message: string; instance?: ManagedAppInstance }>(`/api/instances/${id}/launch`, { method: 'POST' }),
  getPreferences: () => requestJson<HubUiPreferences>('/api/preferences'),
  updatePreferences: (body: Partial<HubUiPreferences>) =>
    requestJson<HubUiPreferences>('/api/preferences', { method: 'PUT', body: JSON.stringify(body) }),
  importSingBox: (localPath: string, expectedSha256?: string) =>
    requestJson<{ ok: boolean; message: string; status: SidecarEngineStatus }>('/api/engine/singbox/import', {
      method: 'POST',
      body: JSON.stringify({ localPath, expectedSha256: expectedSha256 || null })
    }),
  testWebDav: (body: { webDavUrl?: string; webDavUsername?: string; webDavPassword?: string }) =>
    requestJson<{ ok: boolean; message: string }>('/api/webdav/test', { method: 'POST', body: JSON.stringify(body) }, 22000),
  pushWebDav: (body: { webDavUrl?: string; webDavUsername?: string; webDavPassword?: string; passphrase?: string }) =>
    requestJson<{ ok: boolean; message: string; lastWebDavSyncAt?: string | null }>('/api/webdav/push', { method: 'POST', body: JSON.stringify(body) }, 22000),
  pullWebDav: (body: { webDavUrl?: string; webDavUsername?: string; webDavPassword?: string; passphrase?: string }) =>
    requestJson<{ ok: boolean; message: string; lastWebDavSyncAt?: string | null }>('/api/webdav/pull', { method: 'POST', body: JSON.stringify(body) }, 22000),
  getConversationAudit: (conversationId: string) =>
    requestJson<ConversationAuditReport>(`/api/stats/conversations/${encodeURIComponent(conversationId)}/audit`),
  checkSeatCountry: (id: string) =>
    requestJson<{ check: CountryCheckRecord; history: CountryCheckRecord[] }>(
      `/api/seats/${id}/check-country`,
      { method: 'POST' },
      9000
    ),
  getSeatConnections: (id: string, limit = 20) =>
    requestJson<{ connections: RecentConnectionEntry[]; countryHistory: CountryCheckRecord[] }>(
      `/api/seats/${id}/connections?limit=${limit}`
    ),
  verifySeatTunnel: (id: string) =>
    requestJson<TunnelVerificationResult>(`/api/seats/${id}/verify-tunnel`, { method: 'POST' }, 10500),
  runSeatRiskCheck: (id: string) =>
    requestJson<SeatRiskCheckResult>(`/api/seats/${id}/risk-check`, { method: 'POST' }, 15000),
  getIsolation: () =>
    requestJson<{
      settings: IsolationSettings;
      adapters: NetworkAdapterInfo[];
      lockedAdapter?: NetworkAdapterInfo | null;
      sidecarEngine?: SidecarEngineStatus;
    }>('/api/isolation'),
  rescanNics: () =>
    requestJson<{ adapters: NetworkAdapterInfo[]; lockedAdapter?: NetworkAdapterInfo | null }>('/api/isolation/rescan', { method: 'POST' }),
  updateIsolation: (body: Partial<IsolationSettings>) =>
    requestJson<{
      settings: IsolationSettings;
      adapters: NetworkAdapterInfo[];
      lockedAdapter?: NetworkAdapterInfo | null;
      sidecarEngine?: SidecarEngineStatus;
    }>('/api/isolation', {
      method: 'PUT',
      body: JSON.stringify(body)
    }),
  getSingBoxStatus: () => requestJson<SidecarEngineStatus>('/api/engine/singbox'),
  installSingBox: (proxyUrl?: string) =>
    requestJson<{ ok: boolean; message: string; status: SidecarEngineStatus }>('/api/engine/singbox/install', {
      method: 'POST',
      body: JSON.stringify({ proxyUrl: proxyUrl || null })
    }, 185000),
  setSingBoxPath: (binaryPath: string) =>
    requestJson<{ ok: boolean; message: string; status: SidecarEngineStatus }>('/api/engine/singbox/path', {
      method: 'PUT',
      body: JSON.stringify({ binaryPath })
    }),
  stopSingBox: () =>
    requestJson<{ ok: boolean; message: string; status: SidecarEngineStatus }>('/api/engine/singbox/stop', {
      method: 'POST'
    }),
  getStatsDashboard: (params: { range: string; appFilter: string; modelFilter: string; page: number; pageSize: number }) => {
    const qs = new URLSearchParams({
      range: params.range,
      appFilter: params.appFilter,
      modelFilter: params.modelFilter,
      page: String(params.page),
      pageSize: String(params.pageSize)
    });
    return requestJson<UsageDashboardResponse>(`/api/stats/dashboard?${qs.toString()}`);
  },
  syncStatsNow: () => requestJson<{ syncedAt: string; scannedFiles: number; parsedEntries: number; elapsedMs: number }>('/api/stats/sync', { method: 'POST' }),
  getPricings: () => requestJson<ModelPricingRule[]>('/api/stats/pricing'),
  upsertPricing: (body: Omit<ModelPricingRule, 'isCustom'>) =>
    requestJson<ModelPricingRule[]>('/api/stats/pricing', { method: 'PUT', body: JSON.stringify(body) }),
  getQuotaSettings: () => requestJson<QuotaBudgetSettings>('/api/stats/quota-settings'),
  updateQuotaSettings: (body: QuotaBudgetSettings) =>
    requestJson<QuotaBudgetSettings>('/api/stats/quota-settings', { method: 'PUT', body: JSON.stringify(body) }),
  refreshLiveQuotas: () =>
    requestJson<QuotaOverviewDto>('/api/stats/quota-refresh', { method: 'POST' }, 15000),
  markSeatQuotaResetSince: (seatId: string, clear = false) =>
    requestJson<{ seatId: string; resetSince?: string | null; settings: QuotaBudgetSettings }>(
      `/api/stats/quota-reset-since/${encodeURIComponent(seatId)}${clear ? '?clear=true' : ''}`,
      { method: 'POST' }
    ),
  checkVersionJump: (lang?: string) =>
    requestJson<{ jumped: boolean; previousVersion?: string | null; currentVersion: string; highlights: string[] }>(
      lang ? `/api/system/version-jump?lang=${encodeURIComponent(lang)}` : '/api/system/version-jump'
    ),
  getDiagnosticLogs: (params?: { level?: string; keyword?: string; limit?: number }) => {
    const qs = new URLSearchParams();
    if (params?.level) qs.set('level', params.level);
    if (params?.keyword) qs.set('keyword', params.keyword);
    if (params?.limit) qs.set('limit', String(params.limit));
    return requestJson<HubLogEntry[]>(`/api/diagnostics/logs?${qs.toString()}`);
  },
  clearDiagnosticLogs: () => requestJson<{ cleared: boolean }>('/api/diagnostics/logs', { method: 'DELETE' }),
  checkUpdate: (force = false, proxyUrl?: string) => {
    const qs = new URLSearchParams();
    if (force) qs.set('force', 'true');
    if (proxyUrl?.trim()) qs.set('proxyUrl', proxyUrl.trim());
    return requestJson<UpdateCheckResult>(`/api/system/update-check?${qs.toString()}`, undefined, 16000);
  },
  startUpgrade: (proxyUrl?: string) => {
    const qs = proxyUrl?.trim() ? `?proxyUrl=${encodeURIComponent(proxyUrl.trim())}` : '';
    return requestJson<{ started: boolean; progress: UpgradeProgressDto }>(`/api/system/upgrade${qs}`, { method: 'POST' }, 20000);
  },
  getUpgradeStatus: () => requestJson<UpgradeProgressDto>('/api/system/upgrade-status'),
  openRepo: (targetUrl?: string) =>
    requestJson<{ opened: boolean; url: string; error?: string }>(
      targetUrl ? `/api/system/open-repo?targetUrl=${encodeURIComponent(targetUrl)}` : '/api/system/open-repo',
      { method: 'POST' }
    ),
  getMaintenanceStats: () => requestJson<StorageStatsDto>('/api/maintenance/stats'),
  cleanupMaintenance: () => requestJson<StorageCleanupResult>('/api/maintenance/cleanup', { method: 'POST' })
};

export function connectOverviewStream(
  onOverview: (data: OverviewResponse, revision?: number) => void,
  onStatusChange?: (connected: boolean) => void
): () => void {
  if (typeof window === 'undefined' || typeof WebSocket === 'undefined') {
    return () => {};
  }

  let closedByCaller = false;
  let ws: WebSocket | null = null;
  let retryTimer: number | null = null;

  const connect = () => {
    if (closedByCaller) return;
    try {
      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      const apiToken = getApiToken();
      const wsQuery = apiToken ? `?token=${encodeURIComponent(apiToken)}` : '';
      ws = new WebSocket(`${proto}//${window.location.host}/ws/events${wsQuery}`);
      ws.onopen = () => onStatusChange?.(true);
      ws.onmessage = ev => {
        try {
          const parsed = JSON.parse(String(ev.data)) as { type?: string; revision?: number; data?: OverviewResponse };
          if (parsed?.type === 'overview' && parsed.data) {
            onOverview(parsed.data, parsed.revision);
          }
        } catch { }
      };
      ws.onerror = () => {
        try { ws?.close(); } catch { }
      };
      ws.onclose = () => {
        onStatusChange?.(false);
        if (!closedByCaller) {
          retryTimer = window.setTimeout(connect, 2200);
        }
      };
    } catch {
      onStatusChange?.(false);
      if (!closedByCaller) {
        retryTimer = window.setTimeout(connect, 3000);
      }
    }
  };

  connect();

  return () => {
    closedByCaller = true;
    if (retryTimer !== null) window.clearTimeout(retryTimer);
    try { ws?.close(); } catch { }
  };
}

export function formatBytes(bytes: number): string {
  if (!bytes || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB'];
  let v = bytes;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 10 ? v.toFixed(1) : v.toFixed(2)} ${units[i]}`;
}

export function formatRate(bytesPerSec: number): string {
  if (!bytesPerSec || bytesPerSec <= 0) return '0 B/s';
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatCompactTokens(tokens: number): string {
  if (tokens >= 1_000_000_000) return `${(tokens / 1_000_000_000).toFixed(2)}B`;
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M`;
  if (tokens >= 10_000) return `${Math.round(tokens / 1000)}K`;
  return tokens.toLocaleString('en-US');
}
