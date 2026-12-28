import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccountImportPreviewResponse,
  AccountPlatformId,
  AccountPublicDto,
  AccountQuotaBucket,
  AccountSecretsDto,
  AccountSwitchStep,
  OverviewResponse,
  api,
  formatQuotaBucketResetLabel,
  normalizeAgyQuotaBuckets,
  seatIdToAccountPlatform,
  shiftMembershipDateByMonths
} from '../api';
import { useI18n } from '../i18n';
import { AccountExportModal } from './AccountExportModal';
import { AgyVerifyFocusTarget, AntigravityAccountPool } from './AntigravityAccountPool';
import { CustomSelect, SelectOption } from './CustomSelect';
import { SeatBrandIcon } from './Icons';
import { MembershipExpiryRow } from './MembershipExpiryRow';
import { TierBadge } from './TierBadge';
import { maskApiKeyValue, maskEmail, maskGeneric, maskIp, maskSensitiveText, maskUrlHost } from '../privacy';
import {
  evaluateAccountRouteRisk,
  evaluateSeatRouteHealth,
  formatNodeEndpoint
} from '../utils/routeHealth';

interface Props {
  data: OverviewResponse;
  selectedSeatId?: string;
  onSelectSeat?: (seatId: string) => void;
  privacyMode?: boolean;
  focusVerifyTarget?: AgyVerifyFocusTarget | null;
  onReload: () => Promise<void>;
  onOpenNodes?: () => void;
  onOpenTakeover?: () => void;
  onOpenSettings?: () => void;
  onToast: (msg: string) => void;
}

interface PlatformMetaSpec {
  id: AccountPlatformId;
  group: 'core' | 'extended' | 'cli_api';
  shortCode: string;
  pillLabel: string;
  name: string;
  seatId: string;
  isIde: boolean;
  supportsOAuth?: boolean;
  supportsCloseIde?: boolean;
  supportsRegionEdition?: boolean;
  avatarBg: string;
  /** 纯路径类凭据提示（不含自然语言，直接展示） */
  credPathRaw?: string;
  /** CLI Vault 类平台按需注入的环境变量名 */
  vaultEnvVar?: string;
  /** CLI Vault 类平台导入提示类型 */
  cliImportKind?: 'grok' | 'generic' | 'sk';
  primaryAuthMode: 'oauth' | 'device_code';
  supportsDeviceCode: boolean;
  supportsApiKey: boolean;
  supportsIsolatedHome: boolean;
  apiKeyDefaultBaseUrl: string;
  apiKeyPlaceholder: string;
}

const PLATFORM_SPECS: PlatformMetaSpec[] = [
  {
    id: 'antigravity',
    group: 'core',
    shortCode: 'AG',
    pillLabel: 'Antigravity',
    name: 'Antigravity',
    seatId: 'agy',
    isIde: true,
    avatarBg: 'linear-gradient(135deg,#6366F1,#4F46E5)',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'codex',
    group: 'core',
    shortCode: 'GP',
    pillLabel: 'Codex',
    name: 'Codex / ChatGPT',
    seatId: 'chatgpt',
    isIde: false,
    avatarBg: 'linear-gradient(135deg,#10B981,#059669)',
    credPathRaw: '~/.codex/auth.json',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: true,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-proj-...'
  },
  {
    id: 'claude',
    group: 'core',
    shortCode: 'CL',
    pillLabel: 'Claude Code',
    name: 'Claude Code',
    seatId: 'claude',
    isIde: false,
    avatarBg: 'linear-gradient(135deg,#F59E0B,#D97706)',
    credPathRaw: '~/.claude/.credentials.json / settings.json',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.anthropic.com',
    apiKeyPlaceholder: 'sk-ant-api03-...'
  },
  {
    id: 'gemini-cli',
    group: 'core',
    shortCode: 'GM',
    pillLabel: 'Gemini CLI',
    name: 'Gemini CLI',
    seatId: 'gemini-cli',
    isIde: false,
    avatarBg: 'linear-gradient(135deg,#3B82F6,#2563EB)',
    credPathRaw: '~/.gemini/oauth_creds.json',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: true,
    apiKeyDefaultBaseUrl: 'https://generativelanguage.googleapis.com',
    apiKeyPlaceholder: 'AIzaSy...'
  },
  {
    id: 'cursor',
    group: 'core',
    shortCode: 'CR',
    pillLabel: 'Cursor',
    name: 'Cursor',
    seatId: 'cursor',
    isIde: true,
    supportsCloseIde: true,
    avatarBg: 'linear-gradient(135deg,#6366F1,#3B82F6)',
    credPathRaw: 'Cursor/User/globalStorage/state.vscdb',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'copilot',
    group: 'core',
    shortCode: 'CP',
    pillLabel: 'Copilot',
    name: 'GitHub Copilot',
    seatId: 'vscode-copilot',
    isIde: true,
    avatarBg: 'linear-gradient(135deg,#0284C7,#2563EB)',
    credPathRaw: 'github-copilot/hosts.json',
    primaryAuthMode: 'device_code',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: true,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'kiro',
    group: 'core',
    shortCode: 'KR',
    pillLabel: 'Kiro',
    name: 'Kiro',
    seatId: 'kiro',
    isIde: true,
    avatarBg: 'linear-gradient(135deg,#7C3AED,#4C1D95)',
    credPathRaw: '~/.aws/sso/cache/kiro-auth-token.json',
    primaryAuthMode: 'device_code',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'windsurf',
    group: 'extended',
    shortCode: 'WS',
    pillLabel: 'Windsurf',
    name: 'Windsurf',
    seatId: 'windsurf',
    isIde: true,
    supportsCloseIde: true,
    avatarBg: 'linear-gradient(135deg,#0D9488,#0F766E)',
    credPathRaw: 'Windsurf/User/globalStorage/state.vscdb',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://server.self-serve.windsurf.com',
    apiKeyPlaceholder: 'sk-ws-01-...'
  },
  {
    id: 'zed',
    group: 'extended',
    shortCode: 'ZD',
    pillLabel: 'Zed',
    name: 'Zed',
    seatId: 'zed',
    isIde: true,
    avatarBg: 'linear-gradient(135deg,#0284C7,#0369A1)',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'trae',
    group: 'extended',
    shortCode: 'TR',
    pillLabel: 'Trae',
    name: 'Trae',
    seatId: 'trae',
    isIde: true,
    supportsCloseIde: true,
    supportsRegionEdition: true,
    avatarBg: 'linear-gradient(135deg,#059669,#047857)',
    credPathRaw: 'Trae/User/globalStorage/storage.json',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'codebuddy',
    group: 'extended',
    shortCode: 'CB',
    pillLabel: 'CodeBuddy',
    name: 'CodeBuddy',
    seatId: 'codebuddy',
    isIde: true,
    supportsCloseIde: true,
    supportsRegionEdition: true,
    avatarBg: 'linear-gradient(135deg,#2563EB,#1D4ED8)',
    credPathRaw: 'CodeBuddy/.../state.vscdb & ~/.codebuddy/auth.json',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: ''
  },
  {
    id: 'grok-build',
    group: 'cli_api',
    shortCode: 'GK',
    pillLabel: 'Grok',
    name: 'Grok Build',
    seatId: 'grok-build',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#334155,#0F172A)',
    vaultEnvVar: 'XAI_API_KEY',
    cliImportKind: 'grok',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.x.ai/v1',
    apiKeyPlaceholder: 'xai-...'
  },
  {
    id: 'opencode',
    group: 'cli_api',
    shortCode: 'OC',
    pillLabel: 'OpenCode',
    name: 'OpenCode',
    seatId: 'opencode',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#475569,#1E293B)',
    vaultEnvVar: 'OPENAI_API_KEY / ANTHROPIC_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'openclaw',
    group: 'cli_api',
    shortCode: 'CW',
    pillLabel: 'OpenClaw',
    name: 'OpenClaw',
    seatId: 'openclaw',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#E11D48,#9F1239)',
    vaultEnvVar: 'OPENCLAW_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'hermes',
    group: 'cli_api',
    shortCode: 'HM',
    pillLabel: 'Hermes',
    name: 'Hermes',
    seatId: 'hermes',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#6366F1,#3730A3)',
    vaultEnvVar: 'HERMES_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'pi',
    group: 'cli_api',
    shortCode: 'PI',
    pillLabel: 'Pi',
    name: 'Pi',
    seatId: 'pi',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#0EA5E9,#2563EB)',
    vaultEnvVar: 'PI_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'minimax-code',
    group: 'cli_api',
    shortCode: 'MM',
    pillLabel: 'MiniMax',
    name: 'MiniMax Code',
    seatId: 'minimax-code',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#EC4899,#F97316)',
    vaultEnvVar: 'MINIMAX_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.minimax.chat/v1',
    apiKeyPlaceholder: 'eyJ... / sk-...'
  },
  {
    id: 'kimi-code',
    group: 'cli_api',
    shortCode: 'KM',
    pillLabel: 'Kimi',
    name: 'Kimi Code',
    seatId: 'kimi-code',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#0EA5E9,#0284C7)',
    vaultEnvVar: 'MOONSHOT_API_KEY',
    cliImportKind: 'sk',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.moonshot.cn/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'deepseek-harness',
    group: 'cli_api',
    shortCode: 'DS',
    pillLabel: 'DeepSeek',
    name: 'DeepSeek Harness',
    seatId: 'deepseek-harness',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#4D6BFE,#1D4ED8)',
    vaultEnvVar: 'DEEPSEEK_API_KEY',
    cliImportKind: 'sk',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.deepseek.com/v1',
    apiKeyPlaceholder: 'sk-...'
  },
  {
    id: 'oh-my-pi',
    group: 'cli_api',
    shortCode: 'OP',
    pillLabel: 'Oh My Pi',
    name: 'Oh My Pi',
    seatId: 'oh-my-pi',
    isIde: false,
    supportsOAuth: false,
    avatarBg: 'linear-gradient(135deg,#9333EA,#581C87)',
    vaultEnvVar: 'OMP_API_KEY',
    cliImportKind: 'generic',
    primaryAuthMode: 'oauth',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...'
  }
];

const AVATAR_GRADIENTS = [
  'linear-gradient(135deg,#10B981,#059669)',
  'linear-gradient(135deg,#6C78FF,#4A56E2)',
  'linear-gradient(135deg,#F59E0B,#D97706)',
  'linear-gradient(135deg,#0EA5E9,#2563EB)',
  'linear-gradient(135deg,#8B5CF6,#6366F1)'
];

/** 判断节点 exitIp 是否为真实 IPv4 / IPv6 地址（自动排除未检测或物理直出等非 IP 占位文本） */
function isConcreteIp(ip?: string | null): ip is string {
  return Boolean(ip && (ip.includes('.') || ip.includes(':')));
}

/** 检测动态字符串中是否包含中文字符（用于非中文模式下的二次兜底映射） */
function containsCjk(text?: string | null): boolean {
  return Boolean(text && /[\u4e00-\u9fff]/.test(text));
}

export const MultiPlatformAccountPool: React.FC<Props> = ({
  data,
  selectedSeatId,
  onSelectSeat,
  privacyMode = false,
  focusVerifyTarget,
  onReload,
  onOpenNodes,
  onOpenTakeover,
  onOpenSettings,
  onToast
}) => {
  const { locale, t, tp, formatRelativeSync, translateBackend, translateNodeName } = useI18n();
  const initialPlatform = seatIdToAccountPlatform(selectedSeatId) ?? 'antigravity';
  const [activePlatform, setActivePlatform] = useState<AccountPlatformId>(initialPlatform);

  useEffect(() => {
    const mapped = seatIdToAccountPlatform(selectedSeatId);
    if (mapped) setActivePlatform(mapped);
  }, [selectedSeatId]);

  useEffect(() => {
    if (focusVerifyTarget) {
      setActivePlatform('antigravity');
      onSelectSeat?.('agy');
    }
  }, [focusVerifyTarget?.seq]);

  const poolMap = useMemo(() => {
    const map = new Map<string, { totalCount: number; activeEmail?: string | null; cooldownRemainingSecs?: number; accounts: AccountPublicDto[] }>();
    for (const p of data.platformPools ?? []) {
      map.set(p.platform, {
        totalCount: p.totalCount,
        activeEmail: p.activeEmail,
        cooldownRemainingSecs: p.cooldownRemainingSecs,
        accounts: p.accounts
      });
    }
    if (!map.has('antigravity')) {
      const agy = data.accountPool;
      map.set('antigravity', {
        totalCount: agy?.totalCount ?? 0,
        activeEmail: agy?.activeEmail,
        cooldownRemainingSecs: 0,
        accounts: agy?.accounts ?? []
      });
    }
    return map;
  }, [data.platformPools, data.accountPool]);

  const spec = PLATFORM_SPECS.find(s => s.id === activePlatform) ?? PLATFORM_SPECS[0];
  const platformText = useMemo(() => {
    const cliImportHint =
      spec.cliImportKind === 'grok'
        ? t('accountsMulti.platforms.cliVault.importHintGrok')
        : spec.cliImportKind === 'sk'
          ? t('accountsMulti.platforms.cliVault.importHintSk')
          : t('accountsMulti.platforms.cliVault.importHintGeneric');
    const vaultCredHint = spec.vaultEnvVar
      ? t('accountsMulti.platforms.cliVault.credPathHint', { envVar: spec.vaultEnvVar })
      : '';
    switch (spec.id) {
      case 'antigravity':
        return {
          credPathHint: t('accountsMulti.platforms.antigravity.credPathHint'),
          oauthBtnLabel: t('accountsMulti.platforms.antigravity.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: '',
          quotaHeadPrefix: t('accountsMulti.platforms.antigravity.quotaHeadPrefix'),
        };
      case 'codex':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.codex.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.codex.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.codex.quotaHeadPrefix'),
        };
      case 'claude':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.claude.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.claude.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.claude.quotaHeadPrefix'),
        };
      case 'gemini-cli':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.geminiCli.oauthBtnLabel'),
          isolatedHomeLabel: t('accountsMulti.platforms.geminiCli.isolatedHomeLabel'),
          importHint: t('accountsMulti.platforms.geminiCli.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.geminiCli.quotaHeadPrefix'),
        };
      case 'cursor':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.cursor.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.cursor.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.cursor.quotaHeadPrefix'),
        };
      case 'copilot':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.copilot.oauthBtnLabel'),
          isolatedHomeLabel: t('accountsMulti.platforms.copilot.isolatedHomeLabel'),
          importHint: t('accountsMulti.platforms.copilot.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.copilot.quotaHeadPrefix'),
        };
      case 'kiro':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.kiro.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.kiro.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.kiro.quotaHeadPrefix'),
        };
      case 'windsurf':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.windsurf.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.windsurf.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.windsurf.quotaHeadPrefix'),
        };
      case 'zed':
        return {
          credPathHint: t('accountsMulti.platforms.zed.credPathHint'),
          oauthBtnLabel: t('accountsMulti.platforms.zed.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.zed.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.zed.quotaHeadPrefix'),
        };
      case 'trae':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.trae.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.trae.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.trae.quotaHeadPrefix'),
        };
      case 'codebuddy':
        return {
          credPathHint: spec.credPathRaw ?? '',
          oauthBtnLabel: t('accountsMulti.platforms.codebuddy.oauthBtnLabel'),
          isolatedHomeLabel: undefined as string | undefined,
          importHint: t('accountsMulti.platforms.codebuddy.importHint'),
          quotaHeadPrefix: t('accountsMulti.platforms.codebuddy.quotaHeadPrefix'),
        };
      default:
        return {
          credPathHint: vaultCredHint,
          oauthBtnLabel: '',
          isolatedHomeLabel: undefined as string | undefined,
          importHint: cliImportHint,
          quotaHeadPrefix: t('accountsMulti.platforms.cliVault.quotaHeadPrefix'),
        };
    }
  }, [spec, t]);

  function formatExpiryBadge(acct: AccountPublicDto, nowMs: number): { text: string; tone: 'emerald' | 'indigo' | 'coral' | 'slate' } {
    if (acct.authMode === 'api_key') return { text: t('accountsMulti.badge.vaultEncrypted'), tone: 'indigo' };
    if (acct.status === 'banned') return { text: t('accountsMulti.badge.bannedSkipped'), tone: 'coral' };
    if (acct.status === 'revoked') return { text: t('accountsMulti.badge.tokenRevoked'), tone: 'coral' };
    if (acct.status === 'unverified') return { text: t('accountsMulti.badge.unverified'), tone: 'slate' };
    if (!acct.expiryTimestamp || acct.expiryTimestamp <= 0) return { text: t('accountsMulti.badge.credValid'), tone: 'emerald' };
    const diffMin = Math.round((acct.expiryTimestamp * 1000 - nowMs) / 60000);
    if (diffMin >= 1440) return { text: t('accountsMulti.badge.tokenValidDays', { days: Math.round(diffMin / 1440) }), tone: 'emerald' };
    if (diffMin > 5) return { text: t('accountsMulti.badge.tokenValidMins', { mins: diffMin }), tone: 'emerald' };
    return { text: t('accountsMulti.badge.rtAutoRenew'), tone: 'emerald' };
  }

  function localizeBucketLabel(b: AccountQuotaBucket): string {
    switch (b.key) {
      case 'codex:5h':
        return t('accountsMulti.quota.bucketCodex5h');
      case 'codex:weekly':
        return t('accountsMulti.quota.bucketCodexWeekly');
      case 'claude:5h':
        return t('accountsMulti.quota.bucketClaude5h');
      case 'claude:weekly':
        return t('accountsMulti.quota.bucketClaudeWeekly');
      case 'cursor:plan':
        return t('accountsMulti.quota.bucketCursorPlan');
      case 'cursor:on_demand':
        return t('accountsMulti.quota.bucketCursorOnDemand');
      case 'zed-prompts':
        return t('accountsMulti.quota.bucketZedPrompts');
      case 'trae-fast':
        return t('accountsMulti.quota.bucketTraeFast');
      case 'trae-extra':
        return t('accountsMulti.quota.bucketTraeExtra');
      case 'trae-slow':
        return t('accountsMulti.quota.bucketTraeSlow');
      case 'cb-status':
        return t('accountsMulti.quota.bucketCbStatus');
      default: {
        const translated = translateBackend(b.label);
        if (locale !== 'zh-CN' && containsCjk(translated) && b.key.startsWith('cb-pkg-')) {
          return b.key === 'cb-pkg-0'
            ? t('accountsMulti.quota.bucketCbBasePkg')
            : t('accountsMulti.quota.bucketCbBonusPkg');
        }
        return translated;
      }
    }
  }

  function localizeQuotaPlanLabel(planLabel?: string | null, planTier?: string | null): string {
    if (!planLabel) return '';
    if (locale === 'zh-CN') return planLabel;
    if (activePlatform === 'codebuddy' && planTier?.toUpperCase() === 'ENTERPRISE' && containsCjk(planLabel)) {
      const m = planLabel.match(/\(([^)]+)\)/);
      const base = t('accountsMulti.quota.codebuddyEnterprise');
      return m?.[1] ? `${base} (${m[1]})` : base;
    }
    return translateBackend(planLabel);
  }

  function localizeBucketReset(b: AccountQuotaBucket, fetchedAtIso?: string | null): { text: string; title?: string } {
    const rawDisp = formatQuotaBucketResetLabel(b, fetchedAtIso, clockNowMs, locale);
    if (b.period === 'unlimited' && !b.resetAt) {
      return { text: t('accountsMulti.quota.unlimited'), title: rawDisp.title };
    }
    if (b.key === 'trae-extra' && !b.resetAt) {
      return { text: t('accountsMulti.quota.bonusPack'), title: rawDisp.title };
    }
    if (locale !== 'zh-CN' && containsCjk(rawDisp.text)) {
      return { text: translateBackend(rawDisp.text), title: rawDisp.title };
    }
    return rawDisp;
  }

  const currentPool = poolMap.get(activePlatform) ?? { totalCount: 0, activeEmail: null, cooldownRemainingSecs: 0, accounts: [] };
  const accounts = currentPool.accounts;
  const seat = data.seats.find(s => s.id === spec.seatId);
  const seatPort = seat?.localPort ?? 17892;

  const [launchOnSwitch, setLaunchOnSwitch] = useState(false);
  const [closeRunningIde, setCloseRunningIde] = useState(true);
  const [syncSeatNode, setSyncSeatNode] = useState(true);
  const [isolatedGeminiHome, setIsolatedGeminiHome] = useState(true);
  const [kiroRegion, setKiroRegion] = useState('us-east-1');
  const [kiroStartUrl, setKiroStartUrl] = useState('');
  const [regionEdition, setRegionEdition] = useState<'intl' | 'cn'>('intl');
  const [cliGroupExpanded, setCliGroupExpanded] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [clockNowMs, setClockNowMs] = useState<number>(() => Date.now());
  const [capturing, setCapturing] = useState(false);

  useEffect(() => {
    const timer = window.setInterval(() => setClockNowMs(Date.now()), 30000);
    return () => window.clearInterval(timer);
  }, []);
  const [refreshingAll, setRefreshingAll] = useState(false);
  const [switchingSeatNode, setSwitchingSeatNode] = useState(false);
  const [switchBanner, setSwitchBanner] = useState<{
    tone: 'ok' | 'warn' | 'error';
    title: string;
    detail?: string;
    steps: AccountSwitchStep[];
  } | null>(null);

  // 加密凭据按需抽屉
  const [openVaultId, setOpenVaultId] = useState<string | null>(null);
  const [vaultSecrets, setVaultSecrets] = useState<AccountSecretsDto | null>(null);
  const [loadingVault, setLoadingVault] = useState(false);
  const [revealApiKey, setRevealApiKey] = useState(false);
  const [revealPwd, setRevealPwd] = useState(false);
  const autoHideTimerRef = useRef<number | null>(null);
  const vaultReqSeqRef = useRef(0);
  const openVaultIdRef = useRef<string | null>(null);
  const activePlatformRef = useRef<AccountPlatformId>(activePlatform);
  const oauthSessionRef = useRef<{ platform: AccountPlatformId; sessionId: string } | null>(null);

  // 编辑账号弹窗（通用备注、档位、API Key、Base URL、默认模型）
  const [editTarget, setEditTarget] = useState<AccountPublicDto | null>(null);
  const [editLabel, setEditLabel] = useState('');
  const [editPlanTier, setEditPlanTier] = useState('');
  const [editMembershipExpires, setEditMembershipExpires] = useState('');
  const [editApiKey, setEditApiKey] = useState('');
  const [editApiBaseUrl, setEditApiBaseUrl] = useState('');
  const [editModelOverride, setEditModelOverride] = useState('');
  const [editClaudeAuthEnv, setEditClaudeAuthEnv] = useState<'ANTHROPIC_API_KEY' | 'ANTHROPIC_AUTH_TOKEN'>('ANTHROPIC_API_KEY');
  const [editSaving, setEditSaving] = useState(false);

  // OAuth / Device Code 弹窗
  const [oauthOpen, setOauthOpen] = useState(false);
  const [oauthMode, setOauthMode] = useState<'oauth' | 'device_code'>('oauth');
  const [oauthNodeId, setOauthNodeId] = useState('');
  const [oauthLabel, setOauthLabel] = useState('');
  const [oauthSessionId, setOauthSessionId] = useState<string | null>(null);
  const [oauthAuthUrl, setOauthAuthUrl] = useState('');
  const [oauthRedirectUri, setOauthRedirectUri] = useState('');
  const [oauthUserCode, setOauthUserCode] = useState('');
  const [oauthStatusText, setOauthStatusText] = useState('');
  const [oauthStatusTone, setOauthStatusTone] = useState<'idle' | 'pending' | 'exchanging' | 'error'>('idle');
  const [oauthManualInput, setOauthManualInput] = useState('');
  const [oauthBusy, setOauthBusy] = useState(false);

  // API Key 添加弹窗
  const [apiKeyOpen, setApiKeyOpen] = useState(false);
  const [akName, setAkName] = useState('');
  const [akKey, setAkKey] = useState('');
  const [akBaseUrl, setAkBaseUrl] = useState('');
  const [akModel, setAkModel] = useState('');
  const [akClaudeAuthEnv, setAkClaudeAuthEnv] = useState<'ANTHROPIC_API_KEY' | 'ANTHROPIC_AUTH_TOKEN'>('ANTHROPIC_API_KEY');
  const [akNodeId, setAkNodeId] = useState('');
  const [akSaving, setAkSaving] = useState(false);

  // 跨平台全局多选复选框状态 & 统一导出弹窗状态
  const [selectedAccountIds, setSelectedAccountIds] = useState<Set<string>>(new Set());
  const [exportOpen, setExportOpen] = useState(false);
  const [exportSingleId, setExportSingleId] = useState<string | null>(null);
  const lastClickedIdxRef = useRef<number | null>(null);
  const shiftKeyDownRef = useRef(false);
  const selectAllRef = useRef<HTMLInputElement | null>(null);
  const importFileInputRef = useRef<HTMLInputElement | null>(null);

  const allExistingAccountIds = useMemo(() => {
    const ids = new Set<string>();
    for (const a of data.accountPool?.accounts ?? []) ids.add(a.id);
    for (const p of data.platformPools ?? []) {
      for (const a of p.accounts ?? []) ids.add(a.id);
    }
    return ids;
  }, [data.accountPool, data.platformPools]);

  // 自动清理已被删除的选中 ID，避免悬空计数
  useEffect(() => {
    setSelectedAccountIds(prev => {
      let changed = false;
      for (const id of prev) {
        if (!allExistingAccountIds.has(id)) {
          changed = true;
          break;
        }
      }
      if (!changed) return prev;
      const next = new Set<string>();
      for (const id of prev) {
        if (allExistingAccountIds.has(id)) next.add(id);
      }
      return next;
    });
  }, [allExistingAccountIds]);

  const exportInitialSelectedIds = useMemo(
    () => (exportSingleId ? [exportSingleId] : Array.from(selectedAccountIds)),
    [exportSingleId, selectedAccountIds]
  );

  function openExportModal(opts?: { singleAccountId?: string }) {
    setExportSingleId(opts?.singleAccountId ?? null);
    setExportOpen(true);
  }

  // 批量导入弹窗
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState('');
  const [importPassphrase, setImportPassphrase] = useState('');
  const [importNodeId, setImportNodeId] = useState('');
  const [importLabelPrefix, setImportLabelPrefix] = useState('');
  const [importSkipVerify, setImportSkipVerify] = useState(false);
  const [importPreview, setImportPreview] = useState<AccountImportPreviewResponse | null>(null);
  const [importResults, setImportResults] = useState<Array<{ lineNumber: number; platform?: string; ok: boolean; email?: string | null; message: string }> | null>(null);
  const [importing, setImporting] = useState(false);

  useEffect(() => {
    openVaultIdRef.current = openVaultId;
  }, [openVaultId]);

  useEffect(() => {
    activePlatformRef.current = activePlatform;
  }, [activePlatform]);

  useEffect(() => {
    oauthSessionRef.current = oauthSessionId
      ? { platform: activePlatform, sessionId: oauthSessionId }
      : null;
  }, [activePlatform, oauthSessionId]);

  // 组件卸载时回收保险箱定时器并取消未完成的 OAuth 会话
  useEffect(() => {
    return () => {
      if (autoHideTimerRef.current !== null) {
        window.clearTimeout(autoHideTimerRef.current);
        autoHideTimerRef.current = null;
      }
      const pending = oauthSessionRef.current;
      if (pending && pending.platform !== 'antigravity') {
        void api.cancelPlatformOAuth(pending.platform, pending.sessionId).catch(() => {});
      }
    };
  }, []);

  // 仅在切换平台时重置局部弹窗、抽屉与横幅（并取消遗留 OAuth 会话），避免席位绑定节点变更误清切号横幅
  useEffect(() => {
    const pending = oauthSessionRef.current;
    if (pending && pending.platform !== activePlatform && pending.platform !== 'antigravity') {
      void api.cancelPlatformOAuth(pending.platform, pending.sessionId).catch(() => {});
    }
    closeVaultDrawer();
    setSwitchBanner(null);
    setEditTarget(null);
    setOauthOpen(false);
    setOauthSessionId(null);
    setOauthAuthUrl('');
    setOauthRedirectUri('');
    setOauthUserCode('');
    setOauthStatusText('');
    setOauthStatusTone('idle');
    setOauthManualInput('');
    setImportPreview(null);
    setImportResults(null);
    setImportPassphrase('');
    lastClickedIdxRef.current = null;
  }, [activePlatform]);

  // 同步当前席位默认线路到各弹窗默认选项
  useEffect(() => {
    setOauthNodeId(seat?.boundNodeId ?? '');
    setAkNodeId(seat?.boundNodeId ?? '');
    setImportNodeId(seat?.boundNodeId ?? '');
  }, [activePlatform, seat?.boundNodeId]);

  const seatRouteHealth = useMemo(
    () => evaluateSeatRouteHealth(seat, data.nodes),
    [seat, data.nodes]
  );

  const nodeOptions: SelectOption[] = useMemo(() => {
    const sn = seatRouteHealth.seatNode;
    const followLabel = sn
      ? t('accountsMulti.node.followSeatDefaultWithNode', {
          name: spec.name,
          node: translateNodeName(sn.name),
          status: seatRouteHealth.hasOfflineAlert
            ? t('accountsAgy.node.statusOfflineShort')
            : sn.status === 'online'
              ? t('accountsAgy.node.statusOnlineShort')
              : t('accountsAgy.node.statusUnverifiedShort')
        })
      : t('accountsMulti.node.followSeatDefault', { name: spec.name });
    const followDotColor = sn
      ? seatRouteHealth.hasOfflineAlert
        ? '#F27973'
        : sn.status === 'online'
          ? '#34D399'
          : '#94A3B8'
      : undefined;
    const base: SelectOption[] = [{ value: '', label: followLabel, dotColor: followDotColor }];
    for (const n of data.nodes) {
      const displayName = translateNodeName(n.name);
      const score = n.purity?.score != null
        ? t('accountsMulti.node.purityScoreSuffix', { grade: n.purity.grade, score: n.purity.score })
        : '';
      const ip = n.protocol === 'DIRECT_PHYSICAL'
        ? ` (${privacyMode ? t('accountsMulti.node.directExitMasked') : t('accountsMulti.node.directExit')})`
        : isConcreteIp(n.exitIp)
          ? ` (${maskIp(n.exitIp, privacyMode)})`
          : '';
      const offlineTag =
        n.protocol !== 'DIRECT_PHYSICAL' && (!n.enabled || n.status === 'offline')
          ? ` · ${t('accountsAgy.node.statusOfflineShort')}`
          : '';
      base.push({
        value: n.id,
        label: `${displayName}${offlineTag}${score}${ip}`,
        dotColor: n.status === 'online' ? '#34D399' : n.status === 'offline' ? '#F27973' : '#94A3B8'
      });
    }
    return base;
  }, [data.nodes, privacyMode, spec.name, seatRouteHealth, t, translateNodeName]);

  const ipUsageCount = useMemo(() => {
    const counts = new Map<string, number>();
    const nodeMap = new Map(data.nodes.map(n => [n.id, n]));
    for (const a of accounts) {
      const nid = a.boundNodeId || seat?.boundNodeId || '';
      const node = nodeMap.get(nid);
      const ip = node?.exitIp;
      if (node && node.protocol !== 'DIRECT_PHYSICAL' && isConcreteIp(ip)) {
        counts.set(ip, (counts.get(ip) ?? 0) + 1);
      }
    }
    return counts;
  }, [accounts, data.nodes, seat?.boundNodeId]);

  const visibleSelectedCount = useMemo(
    () => accounts.filter(a => selectedAccountIds.has(a.id)).length,
    [accounts, selectedAccountIds]
  );
  const allVisibleSelected = accounts.length > 0 && visibleSelectedCount === accounts.length;
  const someVisibleSelected = visibleSelectedCount > 0 && visibleSelectedCount < accounts.length;

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected, activePlatform]);

  function handleToggleSelectCard(acctId: string, idx: number, checked: boolean) {
    const shiftKey = shiftKeyDownRef.current;
    shiftKeyDownRef.current = false;
    setSelectedAccountIds(prev => {
      const next = new Set(prev);
      if (shiftKey && lastClickedIdxRef.current !== null && lastClickedIdxRef.current < accounts.length) {
        const start = Math.min(lastClickedIdxRef.current, idx);
        const end = Math.max(lastClickedIdxRef.current, idx);
        for (let i = start; i <= end; i++) {
          const id = accounts[i]?.id;
          if (!id) continue;
          if (checked) next.add(id);
          else next.delete(id);
        }
      } else {
        if (checked) next.add(acctId);
        else next.delete(acctId);
      }
      return next;
    });
    lastClickedIdxRef.current = idx;
  }

  function closeImportModal() {
    setImportOpen(false);
    setImportPassphrase('');
  }

  function handleToggleSelectAllVisible() {
    setSelectedAccountIds(prev => {
      const next = new Set(prev);
      if (allVisibleSelected) {
        for (const a of accounts) next.delete(a.id);
      } else {
        for (const a of accounts) next.add(a.id);
      }
      return next;
    });
  }

  function handleSelectOnlyValidVisible() {
    setSelectedAccountIds(prev => {
      const next = new Set(prev);
      for (const a of accounts) {
        if (a.status !== 'revoked' && a.status !== 'banned') {
          next.add(a.id);
        } else {
          next.delete(a.id);
        }
      }
      return next;
    });
  }

  function handleClearSelection() {
    setSelectedAccountIds(new Set());
    lastClickedIdxRef.current = null;
  }

  function handleReadImportFile(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const content = typeof reader.result === 'string' ? reader.result : '';
      if (content) {
        setImportText(content);
        setImportResults(null);
        onToast(t('accountsMulti.toast.fileLoaded', { name: file.name }));
      }
    };
    reader.readAsText(file, 'utf-8');
    e.target.value = '';
  }

  // 导入文本防抖预览（含 .aphbak 口令与平台切页竞态保护）
  useEffect(() => {
    if (!importOpen || activePlatform === 'antigravity') return;
    if (!importText.trim()) {
      setImportPreview(null);
      return;
    }
    let alive = true;
    const targetPlatform = activePlatform;
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.previewPlatformImport(targetPlatform, importText, importPassphrase || undefined);
        if (!alive || activePlatformRef.current !== targetPlatform) return;
        setImportPreview(res);
      } catch {
        if (!alive) return;
        setImportPreview(null);
      }
    }, 220);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [importOpen, importText, importPassphrase, activePlatform]);

  // OAuth / Device Code 状态轮询（防重叠请求 + 终态清理）
  useEffect(() => {
    if (!oauthOpen || !oauthSessionId || activePlatform === 'antigravity') return;
    let inFlight = false;
    let settled = false;
    const targetPlatform = activePlatform;
    const timer = window.setInterval(async () => {
      if (inFlight || settled) return;
      inFlight = true;
      try {
        const st = await api.getPlatformOAuthStatus(targetPlatform, oauthSessionId);
        if (settled || activePlatformRef.current !== targetPlatform) return;
        if (st.message) setOauthStatusText(maskSensitiveText(translateBackend(st.message), privacyMode));
        if (st.status === 'exchanging') {
          setOauthStatusTone('exchanging');
        } else if (st.status === 'completed') {
          settled = true;
          setOauthSessionId(null);
          setOauthAuthUrl('');
          setOauthRedirectUri('');
          setOauthUserCode('');
          setOauthManualInput('');
          setOauthStatusTone('idle');
          setOauthOpen(false);
          await onReload();
          onToast(
            maskSensitiveText(
              st.message
                ? translateBackend(st.message)
                : t('accountsMulti.toast.oauthSuccess', { name: spec.name, email: st.account?.email ?? '' }),
              privacyMode
            )
          );
        } else if (st.status === 'error') {
          settled = true;
          setOauthStatusTone('error');
          setOauthSessionId(null);
          setOauthUserCode('');
          if (st.message) onToast(maskSensitiveText(translateBackend(st.message), privacyMode));
        } else if (st.status === 'cancelled') {
          settled = true;
          setOauthStatusTone('idle');
          setOauthSessionId(null);
          setOauthUserCode('');
        }
      } catch {} finally {
        inFlight = false;
      }
    }, 1500);
    return () => {
      settled = true;
      window.clearInterval(timer);
    };
  }, [oauthOpen, oauthSessionId, activePlatform, onReload, onToast, spec.name, privacyMode, t, translateBackend]);

  function handleSelectPlatform(pid: AccountPlatformId) {
    setActivePlatform(pid);
    const targetSpec = PLATFORM_SPECS.find(s => s.id === pid);
    if (targetSpec && onSelectSeat) {
      onSelectSeat(targetSpec.seatId);
    }
  }

  function closeVaultDrawer() {
    vaultReqSeqRef.current++;
    openVaultIdRef.current = null;
    if (autoHideTimerRef.current !== null) {
      window.clearTimeout(autoHideTimerRef.current);
      autoHideTimerRef.current = null;
    }
    setOpenVaultId(null);
    setVaultSecrets(null);
    setLoadingVault(false);
    setRevealApiKey(false);
    setRevealPwd(false);
  }

  async function handleToggleVault(acct: AccountPublicDto) {
    if (openVaultId === acct.id) {
      closeVaultDrawer();
      return;
    }
    closeVaultDrawer();
    const seq = ++vaultReqSeqRef.current;
    const targetPlatform = activePlatform;
    openVaultIdRef.current = acct.id;
    setOpenVaultId(acct.id);
    setLoadingVault(true);
    try {
      const sec = await api.queryPlatformAccountSecrets(targetPlatform, acct.id);
      if (vaultReqSeqRef.current !== seq || openVaultIdRef.current !== acct.id || activePlatformRef.current !== targetPlatform) {
        return;
      }
      setVaultSecrets(sec);
      autoHideTimerRef.current = window.setTimeout(closeVaultDrawer, 30000);
    } catch (err) {
      if (vaultReqSeqRef.current !== seq) return;
      closeVaultDrawer();
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.readSecretsFailed'));
    } finally {
      if (vaultReqSeqRef.current === seq) {
        setLoadingVault(false);
      }
    }
  }

  async function copyText(text: string | null | undefined, label: string) {
    if (!text) return;
    await navigator.clipboard?.writeText(text);
    onToast(t('accountsMulti.toast.copiedItem', { label }));
  }

  async function handleCaptureLocal() {
    if (capturing) return;
    setCapturing(true);
    try {
      const res = await api.captureLocalPlatformAccount(activePlatform);
      await onReload();
      onToast(t('accountsMulti.toast.capturedLocal', { name: spec.name, email: maskEmail(res.account.email, privacyMode) }));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.captureLocalFailed', { name: spec.name }));
    } finally {
      setCapturing(false);
    }
  }

  async function handleRefreshOne(acct: AccountPublicDto) {
    setBusyId(acct.id);
    try {
      const res = await api.refreshPlatformAccount(activePlatform, acct.id);
      await onReload();
      onToast(
        res.message
          ? t('accountsMulti.toast.refreshOneMessage', {
              email: maskEmail(res.account.email, privacyMode),
              message: maskSensitiveText(translateBackend(res.message), privacyMode)
            })
          : t('accountsMulti.toast.refreshOneSynced', {
              node: translateNodeName(res.nodeName),
              email: maskEmail(res.account.email, privacyMode)
            })
      );
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.refreshFailed'));
    } finally {
      setBusyId(null);
    }
  }

  async function handleRefreshAll() {
    if (refreshingAll || accounts.length === 0) return;
    const targetPlatform = activePlatform;
    const targetName = spec.name;
    const snapshot = [...accounts];
    setRefreshingAll(true);
    let okCnt = 0;
    let errCnt = 0;
    let skippedBanned = 0;
    try {
      for (const a of snapshot) {
        if (activePlatformRef.current !== targetPlatform) break;
        if (a.status === 'banned') {
          skippedBanned++;
          continue;
        }
        try {
          await api.refreshPlatformAccount(targetPlatform, a.id);
          okCnt++;
        } catch {
          errCnt++;
        }
      }
      await onReload();
      const skipTxt = skippedBanned > 0 ? tp('accountsMulti.toast.refreshAllSkipped', skippedBanned) : '';
      onToast(t('accountsMulti.toast.refreshAllDone', { name: targetName, ok: okCnt, err: errCnt, skipped: skipTxt }));
    } finally {
      setRefreshingAll(false);
    }
  }

  async function handleQuickSwitchSeatToRecommended() {
    const targetNode = seatRouteHealth.recommendedOnlineNode;
    if (!seat || !targetNode || switchingSeatNode) return;
    setSwitchingSeatNode(true);
    try {
      await api.updateSeat(seat.id, { boundNodeId: targetNode.id, relayNodeId: '' });
      await onReload();
      onToast(
        t('accountsAgy.routeAlert.switchedSeatToast', {
          node: translateNodeName(targetNode.name)
        })
      );
    } catch (err) {
      onToast(
        err instanceof Error
          ? maskSensitiveText(translateBackend(err.message), privacyMode)
          : t('accountsAgy.toast.boundNodeUpdateFailed')
      );
    } finally {
      setSwitchingSeatNode(false);
    }
  }

  async function handleSwitch(acct: AccountPublicDto, opts?: { launchTerminal?: boolean; isolatedHome?: boolean; closeRunningApp?: boolean }) {
    const targetPlatform = activePlatform;
    const targetName = spec.name;
    const willLaunch = opts?.launchTerminal ?? launchOnSwitch;
    let forceSwitch = false;
    const routeRisk = evaluateAccountRouteRisk(acct, seat, data.nodes);
    if (routeRisk.needsPreSwitchConfirm && routeRisk.effectiveNode) {
      const nodeLabel = translateNodeName(routeRisk.effectiveNode.name);
      const ep = formatNodeEndpoint(routeRisk.effectiveNode, privacyMode);
      const nodeDisplay = ep ? `${nodeLabel} (${ep})` : nodeLabel;
      const tip = routeRisk.isExplicitNode
        ? t('accountsAgy.confirm.offlineExclusiveNode', { node: nodeDisplay })
        : t('accountsAgy.confirm.offlineSeatNoFallback', { node: nodeDisplay });
      if (!window.confirm(tip)) {
        setSwitchBanner({
          tone: 'error',
          title: t('accountsMulti.banner.switchFailedTitle', {
            name: targetName,
            email: maskEmail(acct.email, privacyMode)
          }),
          detail: tip,
          steps: []
        });
        return;
      }
      forceSwitch = true;
    }

    setBusyId(acct.id);
    try {
      const res = await api.switchPlatformAccount(targetPlatform, acct.id, {
        syncSeatNode,
        launchTerminal: willLaunch,
        isolatedHome: opts?.isolatedHome ?? (willLaunch && Boolean(spec.supportsIsolatedHome) && isolatedGeminiHome),
        closeRunningApp: opts?.closeRunningApp ?? (Boolean(spec.supportsCloseIde) && closeRunningIde),
        forceSwitch
      });
      if (activePlatformRef.current === targetPlatform) {
        const hasWarn = Boolean(res.failoverFrom || res.warning || res.steps.some(st => !st.ok));
        setSwitchBanner({
          tone: hasWarn ? 'warn' : 'ok',
          title: t('accountsMulti.banner.switchedTitle', {
            name: targetName,
            email: maskEmail(res.switchedEmail, privacyMode),
            node: translateNodeName(res.nodeName)
          }),
          detail: res.warning ? maskSensitiveText(translateBackend(res.warning), privacyMode) : undefined,
          steps: res.steps
        });
      }
      await onReload();
      onToast(maskSensitiveText(translateBackend(res.message), privacyMode));
    } catch (err) {
      await onReload();
      const errMsg = err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.switchFailed');
      if (activePlatformRef.current === targetPlatform) {
        setSwitchBanner({
          tone: 'error',
          title: t('accountsMulti.banner.switchFailedTitle', {
            name: targetName,
            email: maskEmail(acct.email, privacyMode)
          }),
          detail: errMsg,
          steps: []
        });
      }
      onToast(errMsg);
    } finally {
      setBusyId(null);
    }
  }

  function openEditModal(acct: AccountPublicDto) {
    setEditTarget(acct);
    setEditLabel(acct.label ?? '');
    setEditPlanTier(acct.planTier ?? '');
    setEditMembershipExpires(acct.membershipExpiresAt ?? '');
    setEditApiKey('');
    setEditApiBaseUrl(acct.providerMeta?.api_base_url ?? '');
    setEditModelOverride(acct.providerMeta?.model_override ?? '');
    setEditClaudeAuthEnv(
      acct.providerMeta?.claude_auth_env === 'ANTHROPIC_AUTH_TOKEN'
        ? 'ANTHROPIC_AUTH_TOKEN'
        : 'ANTHROPIC_API_KEY'
    );
  }

  async function handleUpdateMembershipExpiry(acct: AccountPublicDto, nextDate: string | null) {
    setBusyId(acct.id);
    try {
      await api.updatePlatformAccount(
        activePlatform,
        acct.id,
        nextDate
          ? { membershipExpiresAt: nextDate }
          : { clearMembershipExpiresAt: true }
      );
      await onReload();
      onToast(nextDate ? t('accountsMulti.toast.membershipUpdated') : t('accountsMulti.toast.membershipCleared'));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.membershipSaveFailed'));
      throw err;
    } finally {
      setBusyId(null);
    }
  }

  async function handleSaveEdit() {
    if (!editTarget || editSaving) return;
    setEditSaving(true);
    try {
      const prevExp = (editTarget.membershipExpiresAt ?? '').trim();
      const trimmedExp = editMembershipExpires.trim();
      const expChanged = trimmedExp !== prevExp;
      const payload: Parameters<typeof api.updatePlatformAccount>[2] = {
        label: editLabel.trim(),
        planTier: editPlanTier.trim() || undefined,
        membershipExpiresAt: expChanged && trimmedExp ? trimmedExp : undefined,
        clearMembershipExpiresAt: expChanged && !trimmedExp ? true : undefined
      };
      if (editTarget.authMode === 'api_key' || spec.supportsApiKey) {
        if (editApiKey.trim()) payload.apiKey = editApiKey.trim();
        payload.apiBaseUrl = editApiBaseUrl.trim();
        if (activePlatform === 'claude' || activePlatform === 'codex' || activePlatform === 'gemini-cli' || spec.group === 'cli_api') {
          payload.modelOverride = editModelOverride.trim();
        }
        if (activePlatform === 'claude') {
          payload.claudeAuthEnv = editClaudeAuthEnv;
        }
      }
      await api.updatePlatformAccount(activePlatform, editTarget.id, payload);
      await onReload();
      setEditTarget(null);
      onToast(t('accountsMulti.toast.accountUpdated'));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.saveEditFailed'));
    } finally {
      setEditSaving(false);
    }
  }

  async function handleUpdateBoundNode(acct: AccountPublicDto, nodeId: string) {
    setBusyId(acct.id);
    try {
      await api.updatePlatformAccount(
        activePlatform,
        acct.id,
        nodeId ? { boundNodeId: nodeId } : { clearBoundNode: true }
      );
      await onReload();
      onToast(nodeId ? t('accountsMulti.toast.boundNodeUpdated') : t('accountsMulti.toast.boundNodeReset', { name: spec.name }));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.boundNodeFailed'));
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(acct: AccountPublicDto) {
    if (!window.confirm(t('accountsMulti.confirm.deleteAccount', { name: spec.name, email: maskEmail(acct.email, privacyMode) }))) {
      return;
    }
    setBusyId(acct.id);
    try {
      await api.deletePlatformAccount(activePlatform, acct.id);
      if (openVaultId === acct.id) closeVaultDrawer();
      await onReload();
      onToast(t('accountsMulti.toast.accountDeleted'));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.deleteFailed'));
    } finally {
      setBusyId(null);
    }
  }

  async function handleStartOAuth(mode: 'oauth' | 'device_code', openBrowser: boolean) {
    setOauthBusy(true);
    setOauthMode(mode);
    setOauthStatusTone('pending');
    try {
      const res = await api.startPlatformOAuth(activePlatform, {
        boundNodeId: oauthNodeId || undefined,
        label: oauthLabel.trim() || undefined,
        openBrowser,
        mode,
        region: activePlatform === 'kiro'
          ? (kiroRegion.trim() || 'us-east-1')
          : spec.supportsRegionEdition
            ? regionEdition
            : undefined,
        startUrl: activePlatform === 'kiro' ? (kiroStartUrl.trim() || undefined) : undefined
      });
      setOauthSessionId(res.sessionId);
      setOauthAuthUrl(res.authUrl);
      setOauthRedirectUri(res.redirectUri ?? '');
      setOauthUserCode(res.userCode ?? '');
      setOauthStatusText(
        maskSensitiveText(
          res.message ? translateBackend(res.message) : t('accountsMulti.oauth.listenerReady'),
          privacyMode
        )
      );
      setOauthStatusTone('pending');
      if (mode === 'device_code' && res.userCode) {
        void navigator.clipboard?.writeText(res.userCode).then(() => {
          onToast(t('accountsMulti.toast.deviceCodeCopied'));
        }).catch(() => {});
      }
    } catch (err) {
      const msg = err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.startOAuthFailed');
      setOauthStatusText(msg);
      setOauthStatusTone('error');
      setOauthUserCode('');
      onToast(msg);
    } finally {
      setOauthBusy(false);
    }
  }

  async function handleCloseOAuthModal() {
    if (oauthSessionId) {
      try {
        await api.cancelPlatformOAuth(activePlatform, oauthSessionId);
      } catch {}
    }
    setOauthSessionId(null);
    setOauthAuthUrl('');
    setOauthRedirectUri('');
    setOauthUserCode('');
    setOauthStatusText('');
    setOauthStatusTone('idle');
    setOauthManualInput('');
    setOauthOpen(false);
  }

  async function handleSubmitManualCallback() {
    if (!oauthSessionId || !oauthManualInput.trim()) return;
    setOauthBusy(true);
    setOauthStatusTone('exchanging');
    try {
      const res = await api.submitPlatformOAuthManual(activePlatform, oauthSessionId, oauthManualInput.trim());
      setOauthSessionId(null);
      setOauthManualInput('');
      setOauthOpen(false);
      await onReload();
      onToast(t('accountsMulti.toast.oauthSuccess', { name: spec.name, email: maskEmail(res.account.email, privacyMode) }));
    } catch (err) {
      const msg = err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.manualCallbackFailed');
      setOauthStatusText(msg);
      setOauthStatusTone('error');
      onToast(msg);
    } finally {
      setOauthBusy(false);
    }
  }

  async function handleSaveApiKey() {
    if (!akKey.trim() || akSaving) return;
    setAkSaving(true);
    try {
      const res = await api.addPlatformApiKey(activePlatform, {
        name: akName.trim() || undefined,
        apiKey: akKey.trim(),
        apiBaseUrl: akBaseUrl.trim() || undefined,
        modelOverride: akModel.trim() || undefined,
        claudeAuthEnv: activePlatform === 'claude' ? akClaudeAuthEnv : undefined,
        boundNodeId: akNodeId || undefined
      });
      await onReload();
      setApiKeyOpen(false);
      setAkName('');
      setAkKey('');
      setAkBaseUrl('');
      setAkModel('');
      setAkClaudeAuthEnv('ANTHROPIC_API_KEY');
      onToast(t('accountsMulti.toast.apiKeySaved', { name: spec.name, email: maskEmail(res.account.email, privacyMode) }));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.apiKeySaveFailed'));
    } finally {
      setAkSaving(false);
    }
  }

  async function handleSubmitImport() {
    if (!importText.trim() || importing) return;
    setImporting(true);
    setImportResults(null);
    try {
      const res = await api.importPlatformAccounts(activePlatform, {
        rawText: importText,
        boundNodeId: importNodeId || undefined,
        labelPrefix: importLabelPrefix.trim() || undefined,
        skipVerify: importSkipVerify,
        passphrase: importPassphrase || undefined
      });
      await onReload();
      if (res.failedCount === 0 && res.importedCount > 0) {
        setImportOpen(false);
        setImportText('');
        setImportPassphrase('');
        setImportPreview(null);
      } else {
        setImportResults(res.results ?? []);
      }
      const importedPlats = res.importedPlatforms ?? [];
      const hasOtherPlatform = importedPlats.some(p => p !== activePlatform);
      const platHint = res.crossPlatform && (importedPlats.length > 1 || hasOtherPlatform)
        ? tp('accountsMulti.toast.importCrossPlatformHint', importedPlats.length)
        : '';
      onToast(t('accountsMulti.toast.importDone', { ok: res.importedCount, fail: res.failedCount, hint: platHint }));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(translateBackend(err.message), privacyMode) : t('accountsMulti.toast.importFailed'));
    } finally {
      setImporting(false);
    }
  }

  const tierDistribution = useMemo(() => {
    const counts = new Map<string, number>();
    for (const a of accounts) {
      const t = (a.planTier || a.quota?.planTier || (a.authMode === 'api_key' ? 'API KEY' : '')).trim().toUpperCase();
      if (!t) continue;
      counts.set(t, (counts.get(t) ?? 0) + 1);
    }
    return Array.from(counts.entries());
  }, [accounts]);

  const refreshIntervalMin = data.preferences?.accountQuotaRefreshMinutes ?? 5;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
      {/* 三区分组平台切换栏（核心平台 7 + 扩展 IDE 4 + 可折叠 CLI 密钥池 9，覆盖全部 22 款席位） */}
      <div className="platform-switcher-bar" role="tablist" aria-label={t('accountsMulti.switcher.ariaLabel')}>
        {(['core', 'extended'] as const).map(grp => (
          <div key={grp} className="plat-switch-row">
            <span className="plat-row-label">
              {grp === 'core' ? t('accountsMulti.switcher.coreGroup') : t('accountsMulti.switcher.extendedGroup')}
            </span>
            {PLATFORM_SPECS.filter(p => p.group === grp).map(p => {
              const pPool = poolMap.get(p.id);
              const cnt = pPool?.totalCount ?? 0;
              const isSel = activePlatform === p.id;
              const hasAlert = Boolean(
                (pPool?.cooldownRemainingSecs ?? 0) > 0 ||
                (pPool?.accounts ?? []).some(a => a.status === 'revoked' || a.status === 'banned' || Boolean(a.lastError))
              );
              return (
                <button
                  key={p.id}
                  type="button"
                  role="tab"
                  aria-selected={isSel}
                  className={`plat-switch-pill ${isSel ? 'active' : ''} ${hasAlert ? 'has-alert' : ''}`}
                  onClick={() => handleSelectPlatform(p.id)}
                >
                  <span className="plat-switch-ico">
                    <SeatBrandIcon seatId={p.seatId} size={16} />
                  </span>
                  <span>{p.pillLabel}</span>
                  <span className="plat-switch-cnt mono">{cnt}</span>
                  {hasAlert && <span className="plat-alert-dot" title={t('accountsMulti.switcher.alertTooltip')} />}
                </button>
              );
            })}
          </div>
        ))}
        {(() => {
          const cliSpecs = PLATFORM_SPECS.filter(p => p.group === 'cli_api');
          const cliTotalAccounts = cliSpecs.reduce((sum, p) => sum + (poolMap.get(p.id)?.totalCount ?? 0), 0);
          const visibleCli = cliGroupExpanded
            ? cliSpecs
            : cliSpecs.filter(p => (poolMap.get(p.id)?.totalCount ?? 0) > 0 || activePlatform === p.id);
          return (
            <div className="plat-switch-row">
              <span className="plat-row-label">{t('accountsMulti.switcher.cliGroup')}</span>
              {visibleCli.map(p => {
                const cnt = poolMap.get(p.id)?.totalCount ?? 0;
                const isSel = activePlatform === p.id;
                return (
                  <button
                    key={p.id}
                    type="button"
                    role="tab"
                    aria-selected={isSel}
                    className={`plat-switch-pill ${isSel ? 'active' : ''}`}
                    onClick={() => handleSelectPlatform(p.id)}
                  >
                    <span className="plat-switch-ico">
                      <SeatBrandIcon seatId={p.seatId} size={16} />
                    </span>
                    <span>{p.pillLabel}</span>
                    <span className="plat-switch-cnt mono">{cnt}</span>
                  </button>
                );
              })}
              <button
                type="button"
                className="plat-switch-pill"
                style={{ borderStyle: 'dashed' }}
                onClick={() => setCliGroupExpanded(v => !v)}
              >
                <span>
                  {cliGroupExpanded
                    ? t('accountsMulti.switcher.collapseCli')
                    : cliTotalAccounts > 0
                      ? t('accountsMulti.switcher.moreCliWithProfiles', {
                          count: cliSpecs.length,
                          profiles: tp('accountsMulti.switcher.profileCount', cliTotalAccounts)
                        })
                      : t('accountsMulti.switcher.moreCli', { count: cliSpecs.length })}
                </span>
              </button>
            </div>
          );
        })()}
      </div>

      {/* Antigravity 直接复用已深度打磨的现有池组件（共享跨平台多选集与统一导出弹窗） */}
      {activePlatform === 'antigravity' ? (
        <AntigravityAccountPool
          data={data}
          privacyMode={privacyMode}
          selectedAccountIds={selectedAccountIds}
          onChangeSelectedAccountIds={setSelectedAccountIds}
          onOpenExport={openExportModal}
          focusVerifyTarget={focusVerifyTarget}
          onReload={onReload}
          onOpenNodes={onOpenNodes}
          onOpenTakeover={onOpenTakeover}
          onOpenSettings={onOpenSettings}
          onToast={onToast}
        />
      ) : (
        <div className="agy-pool-root">
          {/* 顶部平台摘要与专属操作条（与 Antigravity 池共用同一套卡片视觉规范） */}
          <div className="agy-pool-summary">
            <div className="agy-pool-kpis">
              <div className="agy-kpi">
                <span className="agy-kpi-label">{t('accountsMulti.summary.activeAccount')}</span>
                <span className="agy-kpi-val">
                  {currentPool.activeEmail ? (
                    <>
                      <span className="dot-live" />
                      <span>{maskEmail(currentPool.activeEmail, privacyMode)}</span>
                    </>
                  ) : (
                    <span style={{ color: 'var(--text-muted)' }}>{t('accountsMulti.summary.noLocalLogin')}</span>
                  )}
                </span>
              </div>
              {tierDistribution.length > 0 ? (
                <div className="agy-kpi">
                  <span className="agy-kpi-label">{t('accountsMulti.summary.tierDistribution')}</span>
                  <span className="agy-kpi-val" style={{ gap: 5, flexWrap: 'wrap' }}>
                    {tierDistribution.map(([tier, cnt]) => (
                      <span key={tier} style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                        <TierBadge tier={tier} provider={activePlatform} size="sm" />
                        <span className="mono" style={{ fontSize: 11, color: 'var(--text-secondary)' }}>×{cnt}</span>
                      </span>
                    ))}
                  </span>
                </div>
              ) : (
                <div className="agy-kpi">
                  <span className="agy-kpi-label">{t('accountsMulti.summary.localCredPath')}</span>
                  <span className="agy-kpi-val mono" style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                    {platformText.credPathHint}
                  </span>
                </div>
              )}
              <div className="agy-kpi">
                <span className="agy-kpi-label">{t('accountsMulti.summary.oauthRoute')}</span>
                <span className="agy-kpi-val" style={{ color: (currentPool.cooldownRemainingSecs ?? 0) > 0 ? 'var(--accent-amber-text)' : 'var(--accent-indigo)' }}>
                  {(currentPool.cooldownRemainingSecs ?? 0) > 0
                    ? t('accountsMulti.summary.cooldownRemaining', { mins: Math.ceil((currentPool.cooldownRemainingSecs ?? 0) / 60) })
                    : t('accountsMulti.summary.dedicatedNodeDirect')}
                </span>
              </div>
            </div>

            <div className="agy-pool-toolbar-actions">
              {spec.supportsOAuth !== false && (
                <button
                  type="button"
                  className="btn-pill btn-primary btn-sm"
                  onClick={() => {
                    setOauthMode(spec.primaryAuthMode);
                    setOauthOpen(true);
                  }}
                >
                  {platformText.oauthBtnLabel}
                </button>
              )}
              {spec.supportsDeviceCode && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  onClick={() => {
                    setOauthMode('device_code');
                    setOauthOpen(true);
                  }}
                >
                  {t('accountsMulti.toolbar.deviceCodeBtn')}
                </button>
              )}
              {spec.supportsApiKey && (
                <button
                  type="button"
                  className={`btn-pill ${spec.supportsOAuth === false ? 'btn-primary' : 'btn-soft'} btn-sm`}
                  onClick={() => {
                    setAkBaseUrl(spec.apiKeyDefaultBaseUrl);
                    setApiKeyOpen(true);
                  }}
                >
                  {t('accountsMulti.toolbar.addApiKeyBtn')}
                </button>
              )}
              <button
                type="button"
                className="btn-pill btn-emerald-soft btn-sm"
                onClick={() => {
                  setImportResults(null);
                  setImportOpen(true);
                }}
              >
                {t('accountsMulti.toolbar.importBtn')}
              </button>
              <button
                type="button"
                className={`btn-pill ${selectedAccountIds.size > 0 ? 'btn-primary' : 'btn-soft'} btn-sm`}
                disabled={allExistingAccountIds.size === 0}
                title={t('accountsMulti.toolbar.exportTitle')}
                onClick={() => openExportModal()}
              >
                {selectedAccountIds.size > 0
                  ? t('accountsMulti.toolbar.exportSelectedBtn', { count: selectedAccountIds.size })
                  : t('accountsMulti.toolbar.exportBtn')}
              </button>
              <button
                type="button"
                className="btn-pill btn-soft btn-sm"
                disabled={capturing}
                onClick={() => void handleCaptureLocal()}
              >
                {capturing
                  ? t('accountsMulti.toolbar.capturing')
                  : spec.supportsOAuth === false
                    ? t('accountsMulti.toolbar.captureEnvBtn')
                    : t('accountsMulti.toolbar.captureLocalBtn')}
              </button>
              {accounts.some(a => a.authMode !== 'api_key') && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={refreshingAll}
                  onClick={() => void handleRefreshAll()}
                >
                  {refreshingAll ? t('accountsMulti.toolbar.refreshingAll') : t('accountsMulti.toolbar.refreshAllBtn')}
                </button>
              )}
              {onOpenSettings && (() => {
                const smartRealtime = data.preferences?.accountQuotaSmartRealtime !== false && refreshIntervalMin > 0;
                const refreshAll = Boolean(data.preferences?.accountQuotaRefreshAll);
                const inactiveMins = data.preferences?.inactiveAccountQuotaRefreshMinutes ?? 0;
                const fmtShort = (m: number) => (
                  m >= 1440 && m % 1440 === 0
                    ? t('accountsMulti.autoRefresh.shortDays', { count: m / 1440 })
                    : m >= 60 && m % 60 === 0
                      ? t('accountsMulti.autoRefresh.shortHours', { count: m / 60 })
                      : t('accountsMulti.autoRefresh.shortMins', { count: m })
                );
                const activeShort = smartRealtime
                  ? t('accountsMulti.autoRefresh.smartRealtime')
                  : (refreshIntervalMin > 0
                      ? t('accountsMulti.autoRefresh.shortMins', { count: refreshIntervalMin })
                      : t('accountsMulti.autoRefresh.offShort'));
                const activeFull = smartRealtime
                  ? t('accountsMulti.autoRefresh.smartNearRealtimeIdle', { mins: refreshIntervalMin })
                  : (refreshIntervalMin > 0
                      ? t('accountsMulti.autoRefresh.everyMinutes', { mins: refreshIntervalMin })
                      : t('accountsMulti.autoRefresh.disabled'));
                const label = refreshAll
                  ? (refreshIntervalMin > 0
                      ? t('accountsMulti.autoRefresh.allScope', {
                          mode: smartRealtime
                            ? t('accountsMulti.autoRefresh.smartRealtime')
                            : t('accountsMulti.autoRefresh.minutesLabel', { mins: refreshIntervalMin })
                        })
                      : t('accountsMulti.autoRefresh.disabled'))
                  : inactiveMins > 0
                    ? t('accountsMulti.autoRefresh.activeAndStandby', { active: activeShort, standby: fmtShort(inactiveMins) })
                    : (smartRealtime
                        ? t('accountsMulti.autoRefresh.smartRealtime')
                        : (refreshIntervalMin > 0
                            ? t('accountsMulti.autoRefresh.minutesLabel', { mins: refreshIntervalMin })
                            : t('accountsMulti.autoRefresh.disabled')));
                const standbyDesc = refreshAll
                  ? (refreshIntervalMin > 0
                      ? t('accountsMulti.autoRefresh.everyMinutesPatrol', { mins: refreshIntervalMin })
                      : t('accountsMulti.autoRefresh.disabled'))
                  : inactiveMins > 0
                    ? t('accountsMulti.autoRefresh.everyShort', { interval: fmtShort(inactiveMins) })
                    : t('accountsMulti.autoRefresh.keepAlive7dOnly');
                return (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    title={t('accountsMulti.autoRefresh.tooltip', { active: activeFull, standby: standbyDesc })}
                    onClick={onOpenSettings}
                  >
                    {t('accountsMulti.autoRefresh.btnLabel', { label })}
                  </button>
                );
              })()}
            </div>
          </div>

          {/* 切号行为开关条（按 IDE / CLI / 区域平台特性自适应） */}
          <div className="agy-policy-bar">
            <div className="agy-policy-toggles">
              {spec.supportsRegionEdition && (
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 7 }}>
                  <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>{t('accountsMulti.policy.regionEditionLabel')}</span>
                  <div className="region-seg" role="group" aria-label={t('accountsMulti.policy.regionEditionAria')}>
                    <button
                      type="button"
                      className={`region-opt ${regionEdition === 'intl' ? 'active' : ''}`}
                      onClick={() => setRegionEdition('intl')}
                    >
                      {t('accountsMulti.policy.regionIntl', { domain: activePlatform === 'trae' ? 'trae.ai' : 'codebuddy.ai' })}
                    </button>
                    <button
                      type="button"
                      className={`region-opt ${regionEdition === 'cn' ? 'active' : ''}`}
                      onClick={() => setRegionEdition('cn')}
                    >
                      {t('accountsMulti.policy.regionCn', { domain: activePlatform === 'trae' ? 'trae.cn' : 'codebuddy.cn' })}
                    </button>
                  </div>
                </div>
              )}
              {spec.supportsCloseIde && (
                <label className="agy-inline-switch">
                  <input
                    type="checkbox"
                    checked={closeRunningIde}
                    onChange={e => setCloseRunningIde(e.target.checked)}
                  />
                  <span>{t('accountsMulti.policy.closeRunningIde', { name: spec.name })}</span>
                </label>
              )}
              <label className="agy-inline-switch">
                <input
                  type="checkbox"
                  checked={launchOnSwitch}
                  onChange={e => setLaunchOnSwitch(e.target.checked)}
                />
                <span>
                  {spec.isIde
                    ? t('accountsMulti.policy.launchIdeOnSwitch', { port: seatPort, name: spec.name })
                    : t('accountsMulti.policy.launchCliOnSwitch', { port: seatPort })}
                </span>
              </label>
              <label className="agy-inline-switch">
                <input
                  type="checkbox"
                  checked={syncSeatNode}
                  onChange={e => setSyncSeatNode(e.target.checked)}
                />
                <span>{t('accountsMulti.policy.syncSeatNode', { name: spec.name })}</span>
              </label>
              {spec.supportsIsolatedHome && (
                <label className="agy-inline-switch">
                  <input
                    type="checkbox"
                    checked={isolatedGeminiHome}
                    onChange={e => setIsolatedGeminiHome(e.target.checked)}
                  />
                  <span>{platformText.isolatedHomeLabel ?? t('accountsMulti.policy.isolatedHomeFallback')}</span>
                </label>
              )}
            </div>
          </div>

          {accounts.length > 0 && (
            <div className={`agy-bulk-select-bar ${selectedAccountIds.size > 0 ? 'has-selection' : ''}`}>
              <div className="agy-bulk-left">
                <label className="agy-bulk-check-label" title={t('accountsMulti.bulk.selectAllTitle')}>
                  <input
                    ref={selectAllRef}
                    type="checkbox"
                    className="agy-select-check-input"
                    checked={allVisibleSelected}
                    onChange={handleToggleSelectAllVisible}
                  />
                  <span>{t('accountsMulti.bulk.selectAllVisible', { count: accounts.length })}</span>
                </label>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={handleSelectOnlyValidVisible}
                >
                  {t('accountsMulti.bulk.selectOnlyValid')}
                </button>
                {selectedAccountIds.size > 0 && (
                  <span className="agy-pill indigo mono">
                    {selectedAccountIds.size > visibleSelectedCount
                      ? tp('accountsMulti.bulk.crossPlatformSelected', selectedAccountIds.size, { visible: visibleSelectedCount })
                      : tp('accountsMulti.bulk.selectedCount', selectedAccountIds.size)}
                  </span>
                )}
              </div>
              <div className="agy-bulk-right">
                {selectedAccountIds.size > 0 ? (
                  <>
                    <button
                      type="button"
                      className="btn-pill btn-primary btn-xs"
                      onClick={() => openExportModal()}
                    >
                      {t('accountsMulti.toolbar.exportSelectedBtn', { count: selectedAccountIds.size })}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      onClick={handleClearSelection}
                    >
                      {t('accountsMulti.bulk.clearSelection')}
                    </button>
                  </>
                ) : (
                  <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                    {t('accountsMulti.bulk.hint')}
                  </span>
                )}
              </div>
            </div>
          )}

          {seatRouteHealth.hasOfflineAlert && (
            <div className="agy-route-offline-alert" role="alert">
              <div className="agy-route-offline-body">
                <div className="agy-route-offline-head">
                  <span className="agy-route-offline-badge">{t('accountsAgy.routeAlert.badge')}</span>
                  <strong>
                    {seatRouteHealth.hasRelayIssue
                      ? t('accountsAgy.routeAlert.relayOfflineTitle', {
                          node: seatRouteHealth.relayNode
                            ? translateNodeName(seatRouteHealth.relayNode.name)
                            : (seat?.relayNodeId ?? '')
                        })
                      : t('accountsAgy.routeAlert.seatOfflineTitle', {
                          node: seatRouteHealth.seatNode
                            ? translateNodeName(seatRouteHealth.seatNode.name)
                            : '',
                          endpoint: formatNodeEndpoint(seatRouteHealth.seatNode, privacyMode)
                            ? ` (${formatNodeEndpoint(seatRouteHealth.seatNode, privacyMode)})`
                            : ''
                        })}
                  </strong>
                </div>
                <div className="agy-route-offline-desc">
                  {seatRouteHealth.recommendedOnlineNode
                    ? t('accountsAgy.routeAlert.descWithFallback', {
                        fallback: translateNodeName(seatRouteHealth.recommendedOnlineNode.name)
                      })
                    : t('accountsAgy.routeAlert.descNoFallback')}
                </div>
              </div>
              <div className="agy-route-offline-actions">
                {seatRouteHealth.recommendedOnlineNode && (
                  <button
                    type="button"
                    className="btn-pill btn-amber-solid btn-xs"
                    disabled={switchingSeatNode}
                    onClick={() => void handleQuickSwitchSeatToRecommended()}
                  >
                    {switchingSeatNode
                      ? t('accountsAgy.routeAlert.switchingBtn')
                      : t('accountsAgy.routeAlert.switchToNodeBtn', {
                          node: translateNodeName(seatRouteHealth.recommendedOnlineNode.name)
                        })}
                  </button>
                )}
                {onOpenTakeover && (
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={onOpenTakeover}>
                    {t('accountsAgy.routeAlert.configRelayBtn')}
                  </button>
                )}
                {onOpenNodes && (
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={onOpenNodes}>
                    {t('accountsAgy.routeAlert.openNodesBtn')}
                  </button>
                )}
              </div>
            </div>
          )}

          {switchBanner && (
            <div
              className={`agy-switch-banner ${switchBanner.tone === 'error' ? 'is-error' : switchBanner.tone === 'warn' ? 'is-warn' : ''}`}
              role={switchBanner.tone === 'error' ? 'alert' : 'status'}
            >
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
                <strong style={{ fontSize: 12.5 }}>{switchBanner.title}</strong>
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                  {switchBanner.tone === 'error' && onOpenNodes && (
                    <button type="button" className="btn-pill btn-soft btn-xs" onClick={onOpenNodes}>
                      {t('accountsAgy.routeAlert.openNodesBtn')}
                    </button>
                  )}
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setSwitchBanner(null)}>
                    {t('common.actions.hide')}
                  </button>
                </div>
              </div>
              {switchBanner.detail && (
                <div style={{ fontSize: 12, lineHeight: 1.5 }}>{switchBanner.detail}</div>
              )}
              {switchBanner.steps.length > 0 && (
                <div className="agy-step-chips">
                  {switchBanner.steps.map((s, idx) => (
                    <span key={idx} className={`agy-step-chip ${s.ok ? 'ok' : 'err'}`}>
                      {s.ok ? '✓' : '✕'} {maskSensitiveText(translateBackend(s.detail), privacyMode)}
                    </span>
                  ))}
                </div>
              )}
            </div>
          )}

          {/* 空状态或账号卡片网格 */}
          {accounts.length === 0 ? (
            <div className="nordic-card agy-empty-state">
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 9, fontSize: 15, fontWeight: 700 }}>
                <SeatBrandIcon seatId={spec.seatId} size={22} />
                <span>{t('accountsMulti.empty.title', { name: spec.name })}</span>
              </div>
              <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', maxWidth: 580, lineHeight: 1.6 }}>
                {spec.supportsOAuth === false ? (
                  <>
                    {t('accountsMulti.empty.cliDescBefore')}
                    <strong style={{ color: 'var(--text-primary)' }}>{spec.name}</strong>
                    {t('accountsMulti.empty.cliDescMid')}
                    <code className="mono">{platformText.credPathHint}</code>
                    {t('accountsMulti.empty.cliDescAfter')}
                  </>
                ) : (
                  <>
                    {t('accountsMulti.empty.oauthDescBefore')}
                    <code className="mono">{platformText.credPathHint}</code>
                    {t('accountsMulti.empty.oauthDescMid')}
                    {spec.supportsDeviceCode ? t('accountsMulti.empty.oauthDescDeviceCode') : ''}
                    {spec.supportsApiKey ? t('accountsMulti.empty.oauthDescApiKey') : ''}
                    {t('accountsMulti.empty.oauthDescAfter')}
                  </>
                )}
              </div>
              <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'center', marginTop: 6 }}>
                {spec.supportsOAuth === false ? (
                  <>
                    <button
                      type="button"
                      className="btn-pill btn-primary btn-sm"
                      onClick={() => {
                        setAkBaseUrl(spec.apiKeyDefaultBaseUrl);
                        setApiKeyOpen(true);
                      }}
                    >
                      {t('accountsMulti.empty.addFirstApiKeyBtn')}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      disabled={capturing}
                      onClick={() => void handleCaptureLocal()}
                    >
                      {capturing ? t('accountsMulti.toolbar.capturing') : t('accountsMulti.toolbar.captureEnvBtn')}
                    </button>
                  </>
                ) : (
                  <>
                    <button type="button" className="btn-pill btn-primary btn-sm" onClick={() => void handleCaptureLocal()}>
                      {t('accountsMulti.empty.captureLocalAccountBtn')}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      onClick={() => {
                        setOauthMode(spec.primaryAuthMode);
                        setOauthOpen(true);
                      }}
                    >
                      {platformText.oauthBtnLabel}
                    </button>
                  </>
                )}
                {spec.supportsDeviceCode && (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => {
                      setOauthMode('device_code');
                      setOauthOpen(true);
                    }}
                  >
                    {t('accountsMulti.toolbar.deviceCodeBtn')}
                  </button>
                )}
                {spec.supportsApiKey && spec.supportsOAuth !== false && (
                  <button
                    type="button"
                    className="btn-pill btn-emerald-soft btn-sm"
                    onClick={() => {
                      setAkBaseUrl(spec.apiKeyDefaultBaseUrl);
                      setApiKeyOpen(true);
                    }}
                  >
                    {t('accountsMulti.toolbar.addApiKeyBtn')}
                  </button>
                )}
              </div>
            </div>
          ) : (
            <div className="agy-account-grid">
              {accounts.map((acct, idx) => {
                const expBadge = formatExpiryBadge(acct, clockNowMs);
                const isApiKey = acct.authMode === 'api_key';
                const effectiveNodeId = acct.boundNodeId || seat?.boundNodeId || '';
                const boundNode = data.nodes.find(n => n.id === effectiveNodeId);
                const sharedIpCount = boundNode?.exitIp ? (ipUsageCount.get(boundNode.exitIp) ?? 0) : 0;
                const isBusy = busyId === acct.id;
                const isVaultOpen = openVaultId === acct.id;
                const hasVault = Boolean(acct.hasApiKey || acct.hasPassword || acct.hasTotp || acct.hasRecoveryEmail);
                const initial = (acct.email?.[0] || spec.shortCode[0]).toUpperCase();
                const syncRel = formatRelativeSync(acct.quota?.fetchedAt ?? acct.lastRefreshedAt, clockNowMs);
                const buckets = activePlatform === 'gemini-cli'
                  ? normalizeAgyQuotaBuckets(acct.quota).buckets
                  : (acct.quota?.buckets ?? []);
                const hasBlockedByWeekly = buckets.some(b => b.blockedByWeekly);
                const isBanned = acct.status === 'banned';
                const metaAccountId =
                  acct.providerMeta?.chatgpt_account_id ||
                  acct.providerMeta?.org_uuid ||
                  acct.providerMeta?.auth_id ||
                  acct.providerMeta?.github_login ||
                  acct.providerMeta?.idc_region ||
                  '';
                const localizedPlanLabel = localizeQuotaPlanLabel(acct.quota?.planLabel, acct.quota?.planTier);
                const localizedLastError = acct.lastError ? maskSensitiveText(translateBackend(acct.lastError), privacyMode) : '';

                const isSelected = selectedAccountIds.has(acct.id);

                return (
                  <div
                    key={acct.id}
                    className={`agy-account-card ${acct.isActive ? 'is-active' : ''} ${acct.status === 'revoked' ? 'is-revoked' : ''} ${isBanned ? 'is-banned' : ''} ${isSelected ? 'is-selected' : ''}`}
                  >
                    <div className="agy-card-head">
                      <div className="agy-card-id">
                        <label
                          className="agy-select-check-wrap"
                          title={t('accountsMulti.card.selectExportTitle')}
                          onClick={e => e.stopPropagation()}
                        >
                          <input
                            type="checkbox"
                            className="agy-select-check-input"
                            checked={isSelected}
                            aria-label={t('accountsMulti.card.selectExportAria', { email: maskEmail(acct.email, privacyMode) })}
                            onClick={e => {
                              shiftKeyDownRef.current = e.shiftKey;
                            }}
                            onChange={e => handleToggleSelectCard(acct.id, idx, e.target.checked)}
                          />
                        </label>
                        <div className="agy-avatar" style={{ background: isBanned ? 'linear-gradient(135deg,#E11D48,#9F1239)' : AVATAR_GRADIENTS[idx % AVATAR_GRADIENTS.length] }}>
                          {initial}
                        </div>
                        <div style={{ minWidth: 0 }}>
                          <div className="agy-email-line">
                            <div className="agy-email" title={maskEmail(acct.email, privacyMode)}>
                              {maskEmail(acct.email, privacyMode)}
                            </div>
                            <TierBadge tier={acct.planTier || acct.quota?.planTier || (isApiKey ? 'API KEY' : undefined)} provider={activePlatform} size="sm" />
                          </div>
                          <div className="agy-meta-row">
                            {isBanned && <span className="agy-pill coral">{t('accountsMulti.card.bannedPill')}</span>}
                            {acct.isActive && !isBanned && <span className="agy-pill emerald">{t('accountsMulti.card.activePill')}</span>}
                            {spec.supportsRegionEdition && (
                              <span className={`agy-pill ${acct.providerMeta?.region_edition === 'cn' ? 'coral' : 'sky'}`}>
                                {acct.providerMeta?.region_edition === 'cn'
                                  ? t('accountsMulti.card.regionCnPill')
                                  : t('accountsMulti.card.regionIntlPill')}
                              </span>
                            )}
                            <span className="agy-pill slate">
                              {acct.source === 'device_code'
                                ? 'Device Code'
                                : acct.source === 'api_key'
                                  ? t('accountsMulti.card.sourceApiKey')
                                  : acct.source === 'oauth'
                                    ? (activePlatform === 'zed' ? 'RSA-OAEP' : 'OAuth')
                                    : acct.source === 'local'
                                      ? t('accountsMulti.card.sourceLocal')
                                      : t('accountsMulti.card.sourceImport')}
                            </span>
                            {acct.label && <span className="agy-label-txt">{acct.label}</span>}
                            {syncRel && <span className="mono" style={{ fontSize: 10, color: 'var(--text-muted)' }}>{syncRel}</span>}
                          </div>
                        </div>
                      </div>
                      <span className={`agy-pill ${expBadge.tone} mono`}>{expBadge.text}</span>
                    </div>

                    {isBanned && (
                      <div className="agy-ban-alert">
                        ⛔ {localizedLastError || t('accountsMulti.card.bannedFallback')}
                      </div>
                    )}

                    {/* API Key 模式结构化档案卡片 OR 官方实时配额网格 */}
                    {isApiKey ? (
                      <div className="acc-quota-box">
                        <div className="acc-quota-head">
                          <span>{t('accountsMulti.card.apiKeyVaultHead')}</span>
                          <span className="mono">{acct.providerMeta?.model_override || t('accountsMulti.card.defaultModel')}</span>
                        </div>
                        <div style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 11.5 }}>
                          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                            <span style={{ color: 'var(--text-muted)' }}>Base URL</span>
                            <span className="mono" style={{ color: 'var(--text-primary)' }}>
                              {maskUrlHost(acct.providerMeta?.api_base_url || spec.apiKeyDefaultBaseUrl, privacyMode)}
                            </span>
                          </div>
                          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                            <span style={{ color: 'var(--text-muted)' }}>{t('accountsMulti.card.keyStatusLabel')}</span>
                            <span className="mono" style={{ color: 'var(--accent-emerald-text)' }}>
                              {t('accountsMulti.card.apiKeyVaultStored')}
                            </span>
                          </div>
                        </div>
                      </div>
                    ) : buckets.length > 0 ? (
                      <div className={`acc-quota-box ${hasBlockedByWeekly ? 'is-crit' : ''}`}>
                        <div className="acc-quota-head">
                          <span>
                            {hasBlockedByWeekly
                              ? t('accountsMulti.quota.weeklyBlockedBanner')
                              : `${localizedPlanLabel ? `${localizedPlanLabel} · ` : ''}${platformText.quotaHeadPrefix}`}
                          </span>
                          {metaAccountId ? (
                            <span className="mono">{maskGeneric(metaAccountId.slice(0, 12), privacyMode)}</span>
                          ) : syncRel ? (
                            <span className="mono">{syncRel}</span>
                          ) : null}
                        </div>
                        <div className={`acc-quota-grid ${buckets.length === 3 ? 'cols-3' : ''}`}>
                          {buckets.slice(0, 4).map(b => {
                            const isBlocked = Boolean(b.blockedByWeekly);
                            const isUnlimited = b.period === 'unlimited';
                            const resetDisp = localizeBucketReset(b, acct.quota?.fetchedAt);
                            return (
                              <div key={b.key} className={`q-cell ${isBlocked ? 'is-blocked' : ''}`}>
                                <div className="q-metric-top">
                                  <span className="q-name">{localizeBucketLabel(b)}</span>
                                  <span className={`q-pct ${isBlocked ? 'neutral' : b.tone}`}>
                                    {isBlocked ? '—' : isUnlimited ? '∞' : `${b.remainingPercent}%`}
                                  </span>
                                </div>
                                <div className="q-track">
                                  {!isBlocked && (
                                    <div
                                      className={`q-fill ${b.tone}`}
                                      style={{ width: `${isUnlimited ? 100 : Math.max(2, Math.min(100, b.remainingPercent))}%` }}
                                    />
                                  )}
                                </div>
                                <div className="q-sub">
                                  <span style={isBlocked ? { color: 'var(--accent-coral-text)' } : undefined}>
                                    {isBlocked
                                      ? t('accountsMulti.quota.blockedBy7d')
                                      : isUnlimited
                                        ? t('accountsMulti.quota.unlimited')
                                        : b.period === 'weekly'
                                          ? t('accountsMulti.quota.weeklyRemaining')
                                          : t('accountsMulti.quota.remaining')}
                                  </span>
                                  {!isBlocked && (
                                    <span className="mono" title={resetDisp.title}>
                                      {resetDisp.text}
                                    </span>
                                  )}
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      </div>
                    ) : null}

                    {/* 专属出口线路绑定 */}
                    <div className="agy-binding-row">
                      <span className="agy-binding-label">{t('accountsMulti.card.boundNodeLabel')}</span>
                      <div style={{ flex: 1, minWidth: 0, maxWidth: 340 }}>
                        <CustomSelect
                          size="sm"
                          value={acct.boundNodeId ?? ''}
                          options={nodeOptions}
                          onChange={v => void handleUpdateBoundNode(acct, v)}
                          ariaLabel={t('accountsMulti.card.boundNodeAria')}
                        />
                      </div>
                    </div>

                    {/* 会员到期时间（支持行内快捷设置与临期提醒） */}
                    <MembershipExpiryRow
                      value={acct.membershipExpiresAt}
                      nowMs={clockNowMs}
                      locale={locale}
                      disabled={isBusy}
                      labels={{
                        label: t('accountsMulti.card.membershipLabel'),
                        unset: t('accountsMulti.card.membershipUnset'),
                        setBtn: t('accountsMulti.card.membershipSetBtn'),
                        editBtn: t('accountsMulti.card.membershipEditBtn'),
                        quick1m: t('accountsMulti.card.membershipQuick1m'),
                        quick1y: t('accountsMulti.card.membershipQuick1y'),
                        clearBtn: t('accountsMulti.card.membershipClearBtn'),
                        saveBtn: t('accountsMulti.card.membershipSaveBtn'),
                        cancelAria: t('common.actions.cancel'),
                        dateAria: t('accountsMulti.card.membershipDateAria')
                      }}
                      onSave={nextDate => handleUpdateMembershipExpiry(acct, nextDate)}
                    />

                    {(() => {
                      const risk = evaluateAccountRouteRisk(acct, seat, data.nodes);
                      if (!risk.isOfflineOrDisabled || !risk.effectiveNode) return null;
                      const ep = formatNodeEndpoint(risk.effectiveNode, privacyMode);
                      const nodeWithEp = ep
                        ? `${translateNodeName(risk.effectiveNode.name)} (${ep})`
                        : translateNodeName(risk.effectiveNode.name);
                      return (
                        <div className={`agy-err-banner ${risk.needsPreSwitchConfirm ? 'is-crit' : ''}`}>
                          <span className="agy-err-badge">
                            {t('accountsAgy.card.offlineNodeBadge')}
                          </span>
                          <span>
                            {risk.isExplicitNode
                              ? t('accountsAgy.card.offlineExclusiveWarn', { node: nodeWithEp })
                              : risk.willAutoFailover && risk.recommendedOnlineNode
                                ? t('accountsAgy.card.offlineFollowFailoverWarn', {
                                    node: nodeWithEp,
                                    fallback: translateNodeName(risk.recommendedOnlineNode.name)
                                  })
                                : t('accountsAgy.card.offlineFollowNoFallbackWarn', { node: nodeWithEp })}
                          </span>
                        </div>
                      );
                    })()}

                    {sharedIpCount >= 2 && boundNode?.exitIp && (
                      <div className="agy-ip-warn">
                        {tp('accountsMulti.card.sharedIpWarning', sharedIpCount, {
                          name: spec.name,
                          ip: maskIp(boundNode.exitIp, privacyMode)
                        })}
                      </div>
                    )}

                    {!isBanned && localizedLastError && (
                      <div className={`agy-err-banner ${acct.status === 'revoked' ? 'is-crit' : ''}`} title={localizedLastError}>
                        <span className="agy-err-badge">
                          {acct.status === 'revoked' ? t('accountsMulti.card.errBadgeRevoked') : t('accountsMulti.card.errBadgeHint')}
                        </span>
                        <span>{localizedLastError}</span>
                      </div>
                    )}

                    {/* 加密凭据抽屉（含 API Key / 密码 / 辅邮 / 2FA） */}
                    {hasVault && isVaultOpen && (
                      <div className="acc-vault-panel">
                        {loadingVault || !vaultSecrets || vaultSecrets.id !== acct.id ? (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>{t('accountsMulti.vault.decrypting')}</div>
                        ) : (
                          <>
                            {vaultSecrets.apiKey && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsMulti.vault.apiKey')}</span>
                                  <span className="vault-v mono">
                                    {maskApiKeyValue(vaultSecrets.apiKey, revealApiKey, privacyMode)}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  {!privacyMode && (
                                    <button type="button" className="vault-tiny-btn" onClick={() => setRevealApiKey(v => !v)}>
                                      {revealApiKey ? t('accountsMulti.vault.hide') : t('accountsMulti.vault.show')}
                                    </button>
                                  )}
                                  <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.apiKey, t('accountsMulti.vault.apiKey'))}>
                                    {t('common.actions.copy')}
                                  </button>
                                </div>
                              </div>
                            )}
                            {vaultSecrets.password && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsMulti.vault.password')}</span>
                                  <span className="vault-v mono">{revealPwd && !privacyMode ? vaultSecrets.password : '••••••••••••'}</span>
                                </div>
                                <div className="vault-actions">
                                  {!privacyMode && (
                                    <button type="button" className="vault-tiny-btn" onClick={() => setRevealPwd(v => !v)}>
                                      {revealPwd ? t('accountsMulti.vault.hide') : t('accountsMulti.vault.show')}
                                    </button>
                                  )}
                                  <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.password, t('accountsMulti.vault.password'))}>
                                    {t('common.actions.copy')}
                                  </button>
                                </div>
                              </div>
                            )}
                            {vaultSecrets.recoveryEmail && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsMulti.vault.recoveryEmail')}</span>
                                  <span className="vault-v mono">{maskEmail(vaultSecrets.recoveryEmail, privacyMode)}</span>
                                </div>
                                <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.recoveryEmail, t('accountsMulti.vault.recoveryEmail'))}>
                                  {t('common.actions.copy')}
                                </button>
                              </div>
                            )}
                            {vaultSecrets.totpCode && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsMulti.vault.totpCode')}</span>
                                  <span className="vault-v mono" style={{ color: 'var(--accent-emerald-text)', fontWeight: 700 }}>
                                    {privacyMode ? '••• •••' : vaultSecrets.totpCode}
                                  </span>
                                </div>
                                <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.totpCode, t('accountsMulti.vault.totpCopyLabel'))}>
                                  {t('common.actions.copy')}
                                </button>
                              </div>
                            )}
                            <div className="vault-foot">
                              <span>{t('accountsMulti.vault.footerHint')}</span>
                              <button type="button" className="vault-tiny-btn" onClick={closeVaultDrawer}>{t('common.actions.hide')}</button>
                            </div>
                          </>
                        )}
                      </div>
                    )}

                    <div className="agy-card-footer">
                      {isBanned ? (
                        <button type="button" className="btn-pill btn-soft btn-xs" disabled style={{ opacity: 0.5 }}>
                          {t('accountsMulti.card.bannedSwitchDisabled')}
                        </button>
                      ) : acct.isActive ? (
                        <button
                          type="button"
                          className="btn-pill btn-emerald-soft btn-xs"
                          disabled={isBusy}
                          onClick={() =>
                            void handleSwitch(acct, {
                              launchTerminal: true,
                              isolatedHome: spec.supportsIsolatedHome && isolatedGeminiHome
                            })
                          }
                        >
                          {isBusy
                            ? t('accountsMulti.card.launching')
                            : spec.supportsIsolatedHome && isolatedGeminiHome
                              ? activePlatform === 'copilot'
                                ? t('accountsMulti.card.launchIsolatedVscode', { port: seatPort })
                                : t('accountsMulti.card.launchIsolatedDir', { port: seatPort })
                              : spec.isIde
                                ? t('accountsMulti.card.restartIdeRouted', { name: spec.name, port: seatPort })
                                : t('accountsMulti.card.launchCliTerminal', { port: seatPort })}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn-pill btn-primary btn-xs"
                          disabled={isBusy || acct.status === 'revoked'}
                          onClick={() => void handleSwitch(acct)}
                        >
                          {isBusy
                            ? t('accountsMulti.card.switching')
                            : isApiKey
                              ? t('accountsMulti.card.switchToApiKey')
                              : t('accountsMulti.card.switchToLocalActive')}
                        </button>
                      )}
                      <div style={{ display: 'flex', gap: 5, flexWrap: 'wrap' }}>
                        {!acct.isActive && !isBanned && (
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-xs"
                            disabled={isBusy || acct.status === 'revoked'}
                            onClick={() =>
                              void handleSwitch(acct, {
                                launchTerminal: true,
                                isolatedHome: spec.supportsIsolatedHome && isolatedGeminiHome
                              })
                            }
                          >
                            {spec.isIde ? t('accountsMulti.card.switchAndLaunchIde') : t('accountsMulti.card.switchAndOpenTerminal')}
                          </button>
                        )}
                        {hasVault && (
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-xs"
                            onClick={() => void handleToggleVault(acct)}
                          >
                            {isVaultOpen ? t('accountsMulti.card.hideSecrets') : t('accountsMulti.card.showSecrets')}
                          </button>
                        )}
                        {!isApiKey && (
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-xs"
                            disabled={isBusy}
                            title={t('accountsMulti.card.refreshOneTitle')}
                            onClick={() => void handleRefreshOne(acct)}
                          >
                            ↻
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          title={t('accountsMulti.card.exportOneTitle')}
                          onClick={() => openExportModal({ singleAccountId: acct.id })}
                        >
                          {t('accountsMulti.card.exportBtn')}
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => openEditModal(acct)}
                        >
                          {t('accountsMulti.card.editBtn')}
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-danger-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => void handleDelete(acct)}
                        >
                          {t('accountsMulti.card.deleteShortBtn')}
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* 弹窗 1：OAuth PKCE / Codex Device Code 授权 */}
          {oauthOpen && (
            <div className="agy-modal-backdrop" onClick={() => void handleCloseOAuthModal()}>
              <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
                <div className="agy-modal-head">
                  <div>
                    <div className="agy-modal-title">
                      {oauthMode === 'device_code'
                        ? t('accountsMulti.oauth.titleDeviceCode', { name: spec.name })
                        : activePlatform === 'cursor'
                          ? t('accountsMulti.oauth.titleCursor')
                          : activePlatform === 'codebuddy'
                            ? t('accountsMulti.oauth.titleCodebuddy')
                            : activePlatform === 'zed'
                              ? t('accountsMulti.oauth.titleZed')
                              : t('accountsMulti.oauth.titleDefault', { name: spec.name })}
                    </div>
                    <div className="agy-modal-sub">
                      {oauthMode === 'device_code'
                        ? activePlatform === 'codex'
                          ? t('accountsMulti.oauth.subDeviceCodeCodex')
                          : t('accountsMulti.oauth.subDeviceCodeOther')
                        : activePlatform === 'cursor' || activePlatform === 'codebuddy'
                          ? t('accountsMulti.oauth.subPortlessPoll')
                          : activePlatform === 'zed'
                            ? t('accountsMulti.oauth.subZedRsa')
                            : t('accountsMulti.oauth.subDefault')}
                    </div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => void handleCloseOAuthModal()}>
                    {t('common.actions.close')}
                  </button>
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.oauth.stepNodeLabel')}</label>
                  <CustomSelect
                    size="sm"
                    value={oauthNodeId}
                    options={nodeOptions}
                    onChange={setOauthNodeId}
                    ariaLabel={t('accountsMulti.oauth.stepNodeAria')}
                  />
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.oauth.stepNoteLabel')}</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder={t('accountsMulti.oauth.stepNotePlaceholder')}
                    value={oauthLabel}
                    onChange={e => setOauthLabel(e.target.value)}
                  />
                </div>

                {activePlatform === 'kiro' && (
                  <div style={{ display: 'grid', gridTemplateColumns: '140px minmax(0,1fr)', gap: 8 }}>
                    <div className="agy-field">
                      <label className="agy-field-label">{t('accountsMulti.oauth.kiroRegionLabel')}</label>
                      <input
                        type="text"
                        className="nordic-input mono"
                        placeholder="us-east-1"
                        value={kiroRegion}
                        onChange={e => setKiroRegion(e.target.value)}
                      />
                    </div>
                    <div className="agy-field">
                      <label className="agy-field-label">{t('accountsMulti.oauth.kiroStartUrlLabel')}</label>
                      <input
                        type="text"
                        className="nordic-input mono"
                        placeholder="https://view.awsapps.com/start"
                        value={kiroStartUrl}
                        onChange={e => setKiroStartUrl(e.target.value)}
                      />
                    </div>
                  </div>
                )}

                {spec.supportsRegionEdition && (
                  <div className="agy-field">
                    <label className="agy-field-label">{t('accountsMulti.oauth.stepRegionLabel')}</label>
                    <div className="region-seg" role="group" aria-label={t('accountsMulti.oauth.stepRegionAria')}>
                      <button
                        type="button"
                        className={`region-opt ${regionEdition === 'intl' ? 'active' : ''}`}
                        onClick={() => setRegionEdition('intl')}
                      >
                        {activePlatform === 'trae'
                          ? t('accountsMulti.oauth.regionIntlTrae')
                          : t('accountsMulti.oauth.regionIntlCodebuddy')}
                      </button>
                      <button
                        type="button"
                        className={`region-opt ${regionEdition === 'cn' ? 'active' : ''}`}
                        onClick={() => setRegionEdition('cn')}
                      >
                        {activePlatform === 'trae'
                          ? t('accountsMulti.oauth.regionCnTrae')
                          : t('accountsMulti.oauth.regionCnCodebuddy')}
                      </button>
                    </div>
                  </div>
                )}

                {activePlatform === 'zed' && oauthUserCode && (
                  <div className="device-code-banner" style={{ borderColor: 'rgba(56,189,248,0.42)' }}>
                    <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>{t('accountsMulti.oauth.zedFingerprintHint')}</span>
                    <div className="mono zed-fp-code">{oauthUserCode}</div>
                  </div>
                )}

                {oauthMode === 'device_code' && oauthUserCode && (
                  <div className="device-code-banner">
                    <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>{t('accountsMulti.oauth.deviceCodePrompt')}</span>
                    <div className="device-code-digits mono">{oauthUserCode}</div>
                    <span className="mono" style={{ fontSize: 11, color: 'var(--text-muted)' }}>{oauthAuthUrl}</span>
                  </div>
                )}

                <div className="agy-oauth-box">
                  <div style={{ display: 'flex', gap: 8 }}>
                    <button
                      type="button"
                      className="btn-pill btn-primary btn-sm"
                      style={{ flex: 1, justifyContent: 'center' }}
                      disabled={oauthBusy}
                      onClick={() => void handleStartOAuth(oauthMode, true)}
                    >
                      {oauthMode === 'device_code'
                        ? (oauthUserCode
                            ? t('accountsMulti.oauth.btnRefreshDeviceCode')
                            : t('accountsMulti.oauth.btnGetDeviceCode', { pill: spec.pillLabel }))
                        : activePlatform === 'cursor'
                          ? t('accountsMulti.oauth.btnOpenCursor')
                          : activePlatform === 'codebuddy'
                            ? t('accountsMulti.oauth.btnOpenCodebuddy')
                            : t('accountsMulti.oauth.btnStartDefault')}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      disabled={oauthBusy}
                      onClick={() => {
                        if (oauthMode === 'device_code' && oauthUserCode) {
                          void copyText(oauthUserCode, t('accountsMulti.oauth.copyDeviceCodeLabel'));
                        } else if (oauthAuthUrl) {
                          void copyText(oauthAuthUrl, t('accountsMulti.oauth.copyAuthUrlLabel'));
                        } else {
                          void handleStartOAuth(oauthMode, false);
                        }
                      }}
                    >
                      {oauthMode === 'device_code'
                        ? (oauthUserCode ? t('accountsMulti.oauth.btnCopyDeviceCode') : t('accountsMulti.oauth.btnOnlyDeviceCode'))
                        : (oauthAuthUrl ? t('accountsMulti.oauth.btnCopyAuthUrl') : t('accountsMulti.oauth.btnGenerateLink'))}
                    </button>
                  </div>

                  {oauthRedirectUri && oauthMode === 'oauth' && activePlatform !== 'cursor' && activePlatform !== 'codebuddy' && (
                    <div className="mono" style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                      {t('accountsMulti.oauth.redirectUriPrefix', { uri: oauthRedirectUri })}
                    </div>
                  )}

                  {oauthStatusText && (
                    <div
                      style={{
                        fontSize: 11.5,
                        lineHeight: 1.5,
                        color:
                          oauthStatusTone === 'error'
                            ? 'var(--accent-coral-text)'
                            : oauthStatusTone === 'exchanging'
                              ? 'var(--accent-emerald-text)'
                              : 'var(--text-secondary)'
                      }}
                    >
                      {oauthStatusText}
                    </div>
                  )}

                  {oauthSessionId && oauthMode === 'oauth' && activePlatform !== 'cursor' && activePlatform !== 'codebuddy' && (
                    <div className="agy-field" style={{ marginTop: 4 }}>
                      <label className="agy-field-label">{t('accountsMulti.oauth.manualFallbackLabel')}</label>
                      <div style={{ display: 'flex', gap: 6 }}>
                        <input
                          type="text"
                          className="nordic-input mono"
                          style={{ flex: 1, fontSize: 11.5 }}
                          placeholder={
                            activePlatform === 'zed'
                              ? 'http://127.0.0.1:.../ ?user_id=...&access_token=...'
                              : activePlatform === 'windsurf'
                                ? 'http://127.0.0.1:.../windsurf-auth-callback?state=...&token=...'
                                : 'http://localhost:.../callback?state=...&code=...'
                          }
                          value={oauthManualInput}
                          onChange={e => setOauthManualInput(e.target.value)}
                        />
                        <button
                          type="button"
                          className="btn-pill btn-emerald-soft btn-sm"
                          disabled={oauthBusy || !oauthManualInput.trim()}
                          onClick={() => void handleSubmitManualCallback()}
                        >
                          {t('accountsMulti.oauth.btnSubmitManual')}
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}

          {/* 弹窗 2：添加 API Key / 自定义中转 */}
          {apiKeyOpen && (
            <div className="agy-modal-backdrop" onClick={() => setApiKeyOpen(false)}>
              <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
                <div className="agy-modal-head">
                  <div>
                    <div className="agy-modal-title">{t('accountsMulti.apiKeyModal.title', { name: spec.name })}</div>
                    <div className="agy-modal-sub">
                      {t('accountsMulti.apiKeyModal.subtitle')}
                    </div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setApiKeyOpen(false)}>
                    {t('common.actions.close')}
                  </button>
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.apiKeyModal.nameLabel')}</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder={t('accountsMulti.apiKeyModal.namePlaceholder', { name: spec.name })}
                    value={akName}
                    onChange={e => setAkName(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.apiKeyModal.keyLabel')}</label>
                  <input
                    type="password"
                    className="nordic-input mono"
                    placeholder={spec.apiKeyPlaceholder}
                    value={akKey}
                    onChange={e => setAkKey(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.apiKeyModal.baseUrlLabel')}</label>
                  <input
                    type="text"
                    className="nordic-input mono"
                    placeholder={spec.apiKeyDefaultBaseUrl}
                    value={akBaseUrl}
                    onChange={e => setAkBaseUrl(e.target.value)}
                  />
                </div>
                {(activePlatform === 'claude' || activePlatform === 'codex' || activePlatform === 'gemini-cli' || spec.group === 'cli_api') && (
                  <div className="agy-field">
                    <label className="agy-field-label">
                      {activePlatform === 'claude'
                        ? t('accountsMulti.apiKeyModal.modelLabelClaude')
                        : activePlatform === 'codex'
                          ? t('accountsMulti.apiKeyModal.modelLabelCodex')
                          : activePlatform === 'gemini-cli'
                            ? t('accountsMulti.apiKeyModal.modelLabelGemini')
                            : t('accountsMulti.apiKeyModal.modelLabelCli')}
                    </label>
                    <input
                      type="text"
                      className="nordic-input mono"
                      placeholder={
                        activePlatform === 'claude'
                          ? t('accountsMulti.apiKeyModal.modelPhClaude')
                          : activePlatform === 'codex'
                            ? t('accountsMulti.apiKeyModal.modelPhCodex')
                            : activePlatform === 'gemini-cli'
                              ? t('accountsMulti.apiKeyModal.modelPhGemini')
                              : t('accountsMulti.apiKeyModal.modelPhCli')
                      }
                      value={akModel}
                      onChange={e => setAkModel(e.target.value)}
                    />
                  </div>
                )}
                {activePlatform === 'claude' && (
                  <div className="agy-field">
                    <label className="agy-field-label">{t('accountsMulti.apiKeyModal.claudeAuthEnvLabel')}</label>
                    <div style={{ display: 'flex', gap: 8 }}>
                      <button
                        type="button"
                        className={`btn-pill btn-xs ${akClaudeAuthEnv === 'ANTHROPIC_API_KEY' ? 'btn-primary' : 'btn-soft'}`}
                        onClick={() => setAkClaudeAuthEnv('ANTHROPIC_API_KEY')}
                      >
                        {t('accountsMulti.apiKeyModal.claudeAuthApiKey')}
                      </button>
                      <button
                        type="button"
                        className={`btn-pill btn-xs ${akClaudeAuthEnv === 'ANTHROPIC_AUTH_TOKEN' ? 'btn-primary' : 'btn-soft'}`}
                        onClick={() => setAkClaudeAuthEnv('ANTHROPIC_AUTH_TOKEN')}
                      >
                        {t('accountsMulti.apiKeyModal.claudeAuthToken')}
                      </button>
                    </div>
                  </div>
                )}
                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.apiKeyModal.boundNodeLabel')}</label>
                  <CustomSelect
                    size="sm"
                    value={akNodeId}
                    options={nodeOptions}
                    onChange={setAkNodeId}
                    ariaLabel={t('accountsMulti.apiKeyModal.boundNodeAria')}
                  />
                </div>
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setApiKeyOpen(false)}>
                    {t('common.actions.cancel')}
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={akSaving || !akKey.trim()}
                    onClick={() => void handleSaveApiKey()}
                  >
                    {akSaving ? t('accountsMulti.apiKeyModal.saving') : t('accountsMulti.apiKeyModal.saveBtn')}
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* 弹窗 3：批量导入 JSON / RT / API Key */}
          {importOpen && (
            <div className="agy-modal-backdrop" onClick={closeImportModal}>
              <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
                <div className="agy-modal-head">
                  <div>
                    <div className="agy-modal-title">{t('accountsMulti.importModal.title', { name: spec.name })}</div>
                    <div className="agy-modal-sub">{platformText.importHint}</div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={closeImportModal}>
                    {t('common.actions.close')}
                  </button>
                </div>
                <div className="agy-field">
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                    <label className="agy-field-label">{t('accountsMulti.importModal.contentLabel')}</label>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                      <input
                        ref={importFileInputRef}
                        type="file"
                        accept=".json,.txt,.aphbak,.csv"
                        style={{ display: 'none' }}
                        onChange={handleReadImportFile}
                      />
                      <button
                        type="button"
                        className="vault-tiny-btn"
                        onClick={() => importFileInputRef.current?.click()}
                      >
                        {t('accountsMulti.importModal.readFileBtn')}
                      </button>
                      {importPreview && !importPreview.requiresPassphrase && (
                        <span className="agy-pill emerald">
                          {t('accountsMulti.importModal.previewValid', { valid: importPreview.validCount, total: importPreview.total })}
                          {importPreview.isBundle && (importPreview.platforms?.length ?? 0) > 1
                            ? tp('accountsMulti.importModal.previewCrossPlatforms', importPreview.platforms!.length)
                            : ''}
                        </span>
                      )}
                    </div>
                  </div>
                  <textarea
                    className="nordic-textarea mono"
                    rows={5}
                    placeholder={`${platformText.importHint}\n${t('accountsMulti.importModal.textareaExtraHint')}`}
                    value={importText}
                    onChange={e => setImportText(e.target.value)}
                  />
                </div>
                {(importPreview?.requiresPassphrase || importPreview?.encryptedBackup || importText.includes('aph-accounts-encrypted-v1')) && (
                  <div className="agy-passphrase-box">
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                      <label className="agy-field-label" style={{ color: 'var(--accent-indigo)' }}>
                        {t('accountsMulti.importModal.passphraseLabel')}
                      </label>
                      {importPreview?.encryptedBackup && !importPreview.requiresPassphrase && (
                        <span className="agy-pill emerald">{t('accountsMulti.importModal.decryptSuccess')}</span>
                      )}
                    </div>
                    <input
                      type="password"
                      className="nordic-input mono"
                      placeholder={t('accountsMulti.importModal.passphrasePlaceholder')}
                      value={importPassphrase}
                      onChange={e => setImportPassphrase(e.target.value)}
                    />
                    {importPreview?.decryptError && (
                      <div style={{ fontSize: 11.5, color: 'var(--accent-coral-text)' }}>
                        {maskSensitiveText(translateBackend(importPreview.decryptError), privacyMode)}
                      </div>
                    )}
                  </div>
                )}
                {importPreview && importPreview.items.length > 0 && (
                  <div className="agy-parse-preview">
                    {importPreview.items.slice(0, 5).map(item => (
                      <div key={item.lineNumber} className="agy-parse-row">
                        <span className="mono" style={{ fontSize: 11.5, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                          {item.platformName && <span className="agy-pill slate">{translateBackend(item.platformName)}</span>}
                          <span>#{item.lineNumber} {item.email ? maskEmail(item.email, privacyMode) : t('accountsMulti.importModal.emailDetecting')}</span>
                        </span>
                        <span style={{ display: 'flex', gap: 4, flexShrink: 0 }}>
                          {item.hasRefreshToken ? (
                            <span className="agy-pill emerald">RT ✓</span>
                          ) : item.hasAccessToken ? (
                            <span className="agy-pill emerald">Token ✓</span>
                          ) : item.hasApiKey ? (
                            <span className="agy-pill indigo">Key ✓</span>
                          ) : (
                            <span className="agy-pill coral">{t('accountsMulti.importModal.tagMissingCred')}</span>
                          )}
                          {item.hasPassword && <span className="agy-pill indigo">{t('accountsMulti.importModal.tagPassword')}</span>}
                          {item.hasTotp && <span className="agy-pill emerald">2FA ✓</span>}
                        </span>
                      </div>
                    ))}
                    {importPreview.items.length > 5 && (
                      <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                        {tp('accountsMulti.importModal.moreItemsPending', importPreview.items.length - 5)}
                      </div>
                    )}
                  </div>
                )}
                <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
                  <div className="agy-field">
                    <label className="agy-field-label">{t('accountsMulti.importModal.boundNodeLabel')}</label>
                    <CustomSelect size="sm" value={importNodeId} options={nodeOptions} onChange={setImportNodeId} ariaLabel={t('accountsMulti.importModal.boundNodeAria')} />
                  </div>
                  <div className="agy-field">
                    <label className="agy-field-label">{t('accountsMulti.importModal.labelPrefixLabel')}</label>
                    <input
                      type="text"
                      className="nordic-input"
                      placeholder={t('accountsMulti.importModal.labelPrefixPlaceholder')}
                      value={importLabelPrefix}
                      onChange={e => setImportLabelPrefix(e.target.value)}
                    />
                  </div>
                </div>
                <label className="agy-check-label">
                  <input type="checkbox" checked={importSkipVerify} onChange={e => setImportSkipVerify(e.target.checked)} />
                  <span>{t('accountsMulti.importModal.skipVerifyLabel')}</span>
                </label>
                {importResults && importResults.some(r => !r.ok) && (
                  <div className="agy-import-errors">
                    {importResults.filter(r => !r.ok).map(r => (
                      <div key={r.lineNumber} style={{ fontSize: 11.5 }}>
                        {r.email
                          ? t('accountsMulti.importModal.errorRowWithEmail', {
                              line: r.lineNumber,
                              email: maskEmail(r.email, privacyMode),
                              message: maskSensitiveText(translateBackend(r.message), privacyMode)
                            })
                          : t('accountsMulti.importModal.errorRowNoEmail', {
                              line: r.lineNumber,
                              message: maskSensitiveText(translateBackend(r.message), privacyMode)
                            })}
                      </div>
                    ))}
                  </div>
                )}
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={closeImportModal}>
                    {t('common.actions.cancel')}
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={importing || !importText.trim()}
                    onClick={() => void handleSubmitImport()}
                  >
                    {importing ? t('accountsMulti.importModal.importing') : t('accountsMulti.importModal.submitBtn')}
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* 弹窗 4：编辑账号备注 / 套餐档位 / API Key 与中转参数 */}
          {editTarget && (
            <div className="agy-modal-backdrop" onClick={() => setEditTarget(null)}>
              <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
                <div className="agy-modal-head">
                  <div>
                    <div className="agy-modal-title">{t('accountsMulti.editModal.title', { name: spec.name })}</div>
                    <div className="agy-modal-sub">{maskEmail(editTarget.email, privacyMode)}</div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setEditTarget(null)}>
                    {t('common.actions.close')}
                  </button>
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.editModal.noteLabel')}</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder={t('accountsMulti.editModal.notePlaceholder')}
                    value={editLabel}
                    onChange={e => setEditLabel(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">{t('accountsMulti.editModal.planTierLabel')}</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder={t('accountsMulti.editModal.planTierPlaceholder')}
                    value={editPlanTier}
                    onChange={e => setEditPlanTier(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                    <label className="agy-field-label">{t('accountsMulti.editModal.membershipLabel')}</label>
                    <div style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                      <button
                        type="button"
                        className="vault-tiny-btn"
                        onClick={() => setEditMembershipExpires(shiftMembershipDateByMonths(editMembershipExpires, 1))}
                      >
                        {t('accountsMulti.card.membershipQuick1m')}
                      </button>
                      <button
                        type="button"
                        className="vault-tiny-btn"
                        onClick={() => setEditMembershipExpires(shiftMembershipDateByMonths(editMembershipExpires, 12))}
                      >
                        {t('accountsMulti.card.membershipQuick1y')}
                      </button>
                      {editMembershipExpires && (
                        <button
                          type="button"
                          className="vault-tiny-btn is-danger"
                          onClick={() => setEditMembershipExpires('')}
                        >
                          {t('accountsMulti.editModal.membershipClear')}
                        </button>
                      )}
                    </div>
                  </div>
                  <input
                    type="date"
                    className="nordic-input mono"
                    value={editMembershipExpires}
                    onChange={e => setEditMembershipExpires(e.target.value)}
                  />
                </div>
                {(editTarget.authMode === 'api_key' || spec.supportsApiKey) && (
                  <>
                    <div className="agy-field">
                      <label className="agy-field-label">{t('accountsMulti.editModal.apiKeyLabel')}</label>
                      <input
                        type="password"
                        className="nordic-input mono"
                        placeholder={t('accountsMulti.editModal.apiKeyPlaceholder')}
                        value={editApiKey}
                        onChange={e => setEditApiKey(e.target.value)}
                      />
                    </div>
                    <div className="agy-field">
                      <label className="agy-field-label">{t('accountsMulti.editModal.baseUrlLabel')}</label>
                      <input
                        type="text"
                        className="nordic-input mono"
                        placeholder={spec.apiKeyDefaultBaseUrl}
                        value={editApiBaseUrl}
                        onChange={e => setEditApiBaseUrl(e.target.value)}
                      />
                    </div>
                    {(activePlatform === 'claude' || activePlatform === 'codex' || activePlatform === 'gemini-cli' || spec.group === 'cli_api') && (
                      <div className="agy-field">
                        <label className="agy-field-label">{t('accountsMulti.editModal.modelLabel')}</label>
                        <input
                          type="text"
                          className="nordic-input mono"
                          placeholder={t('accountsMulti.editModal.modelPlaceholder')}
                          value={editModelOverride}
                          onChange={e => setEditModelOverride(e.target.value)}
                        />
                      </div>
                    )}
                    {activePlatform === 'claude' && (
                      <div className="agy-field">
                        <label className="agy-field-label">{t('accountsMulti.editModal.claudeAuthEnvLabel')}</label>
                        <div style={{ display: 'flex', gap: 8 }}>
                          <button
                            type="button"
                            className={`btn-pill btn-xs ${editClaudeAuthEnv === 'ANTHROPIC_API_KEY' ? 'btn-primary' : 'btn-soft'}`}
                            onClick={() => setEditClaudeAuthEnv('ANTHROPIC_API_KEY')}
                          >
                            {t('accountsMulti.editModal.claudeAuthStandard')}
                          </button>
                          <button
                            type="button"
                            className={`btn-pill btn-xs ${editClaudeAuthEnv === 'ANTHROPIC_AUTH_TOKEN' ? 'btn-primary' : 'btn-soft'}`}
                            onClick={() => setEditClaudeAuthEnv('ANTHROPIC_AUTH_TOKEN')}
                          >
                            {t('accountsMulti.apiKeyModal.claudeAuthToken')}
                          </button>
                        </div>
                      </div>
                    )}
                  </>
                )}
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setEditTarget(null)}>
                    {t('common.actions.cancel')}
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={editSaving}
                    onClick={() => void handleSaveEdit()}
                  >
                    {editSaving ? t('accountsMulti.apiKeyModal.saving') : t('accountsMulti.editModal.saveBtn')}
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>
      )}

      {/* 全平台统一账号导出弹窗（支持跨平台多选集、单卡快捷导出与 4 种格式） */}
      <AccountExportModal
        open={exportOpen}
        onClose={() => {
          setExportOpen(false);
          setExportSingleId(null);
        }}
        data={data}
        currentPlatform={activePlatform}
        currentPlatformName={spec.name}
        initialSelectedIds={exportInitialSelectedIds}
        singleCardMode={Boolean(exportSingleId)}
        privacyMode={privacyMode}
        onToast={onToast}
      />
    </div>
  );
};
