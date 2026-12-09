import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccountImportPreviewResponse,
  AccountPlatformId,
  AccountPublicDto,
  AccountSecretsDto,
  AccountSwitchStep,
  OverviewResponse,
  api,
  formatQuotaBucketResetLabel,
  normalizeAgyQuotaBuckets,
  seatIdToAccountPlatform
} from '../api';
import { AccountExportModal } from './AccountExportModal';
import { AgyVerifyFocusTarget, AntigravityAccountPool } from './AntigravityAccountPool';
import { CustomSelect, SelectOption } from './CustomSelect';
import { SeatBrandIcon } from './Icons';
import { TierBadge } from './TierBadge';
import { maskApiKeyValue, maskEmail, maskGeneric, maskIp, maskSensitiveText, maskUrlHost } from '../privacy';

interface Props {
  data: OverviewResponse;
  selectedSeatId?: string;
  onSelectSeat?: (seatId: string) => void;
  privacyMode?: boolean;
  focusVerifyTarget?: AgyVerifyFocusTarget | null;
  onReload: () => Promise<void>;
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
  credPathHint: string;
  primaryAuthMode: 'oauth' | 'device_code';
  oauthBtnLabel: string;
  supportsDeviceCode: boolean;
  supportsApiKey: boolean;
  supportsIsolatedHome: boolean;
  isolatedHomeLabel?: string;
  importHint: string;
  apiKeyDefaultBaseUrl: string;
  apiKeyPlaceholder: string;
  quotaHeadPrefix: string;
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
    credPathHint: '系统凭据管理器 / jetski-standalone-oauth-token',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ OAuth 授权',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'Google Cloud Code · 官方分组配额'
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
    credPathHint: '~/.codex/auth.json',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ OAuth PKCE (:1455)',
    supportsDeviceCode: true,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 ~/.codex/auth.json、cockpit-tools JSON、纯 OpenAI API Key (sk-...) 或 email----password----2fa----rt',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-proj-...',
    quotaHeadPrefix: '官方 wham/usage 实时配额'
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
    credPathHint: '~/.claude/.credentials.json / settings.json',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ OAuth PKCE 授权',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 ~/.claude/.credentials.json、sk-ant-... API Key、BaseURL|sk-ant-... 或带密码/2FA 的分隔行',
    apiKeyDefaultBaseUrl: 'https://api.anthropic.com',
    apiKeyPlaceholder: 'sk-ant-api03-...',
    quotaHeadPrefix: '官方 /api/oauth/usage 实时配额'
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
    credPathHint: '~/.gemini/oauth_creds.json',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ Google OAuth 授权',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: true,
    isolatedHomeLabel: '启动终端时使用独立 GEMINI_CLI_HOME（不覆盖全局 ~/.gemini）',
    importHint: '支持 ~/.gemini/oauth_creds.json、1// Refresh Token、AIza... Gemini API Key 或分隔凭据行',
    apiKeyDefaultBaseUrl: 'https://generativelanguage.googleapis.com',
    apiKeyPlaceholder: 'AIzaSy...',
    quotaHeadPrefix: '官方分组配额'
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
    credPathHint: 'Cursor/User/globalStorage/state.vscdb',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ Deep-Control PKCE 授权',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '支持 Cursor JWT Access Token (eyJ...)、cockpit-tools 导出 JSON 或含 cursorAuth/accessToken 的 JSON',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'Cursor DashboardService · 官方周期配额'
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
    credPathHint: 'github-copilot/hosts.json',
    primaryAuthMode: 'device_code',
    oauthBtnLabel: '⌘ GitHub Device Flow 授权',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: true,
    isolatedHomeLabel: '启动 VS Code 时使用独立 --user-data-dir 隔离目录（防 SecretStorage 串号）',
    importHint: '支持 github-copilot/hosts.json、apps.json 或纯 gho_ / ghu_ GitHub Token 逐行导入',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'GitHub Copilot · 官方 copilot_internal/user'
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
    credPathHint: '~/.aws/sso/cache/kiro-auth-token.json',
    primaryAuthMode: 'device_code',
    oauthBtnLabel: '⌘ AWS Builder ID / IDC 授权',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '支持 ~/.aws/sso/cache/kiro-auth-token.json 或含 accessToken/refreshToken/region 的 JSON',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'AWS CodeWhisperer / Kiro · getUsageLimits'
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
    credPathHint: 'Windsurf/User/globalStorage/state.vscdb',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ 浏览器 OAuth 环回登录',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 Windsurf sk-ws-... API Key、windsurfAuthStatus JSON 或 cockpit-tools 导出 JSON',
    apiKeyDefaultBaseUrl: 'https://server.self-serve.windsurf.com',
    apiKeyPlaceholder: 'sk-ws-01-...',
    quotaHeadPrefix: 'Windsurf SeatManagement · GetPlanStatus'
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
    credPathHint: 'Windows Credential Manager (zed:url=https://zed.dev)',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '🔐 RSA-OAEP 官方浏览器登录',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '支持含 user_id 与 access_token 的 JSON（或 Zed 导出 JSON）',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'Zed Cloud · /client/users/me'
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
    credPathHint: 'Trae/User/globalStorage/storage.json',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ OAuth 环回登录',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '支持 Trae Token JSON（可选带 region_edition: intl/cn）或 storage.json iCubeAuthInfo 片段',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'Trae Pay · 官方快速请求配额'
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
    credPathHint: 'CodeBuddy/.../state.vscdb & ~/.codebuddy/auth.json',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '⊕ 官方浏览器无端口轮询登录',
    supportsDeviceCode: false,
    supportsApiKey: false,
    supportsIsolatedHome: false,
    importHint: '支持 CodeBuddy accessToken/refreshToken JSON（可选带 region_edition: intl/cn）',
    apiKeyDefaultBaseUrl: '',
    apiKeyPlaceholder: '',
    quotaHeadPrefix: 'CodeBuddy · /v2/billing 资源包配额'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 XAI_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、BaseURL|API_KEY、纯 xai-... 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.x.ai/v1',
    apiKeyPlaceholder: 'xai-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 OPENAI_API_KEY / ANTHROPIC_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 OPENCLAW_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 HERMES_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 PI_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 MINIMAX_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.minimax.chat/v1',
    apiKeyPlaceholder: 'eyJ... / sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 MOONSHOT_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 sk-... 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.moonshot.cn/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 DEEPSEEK_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 sk-... 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.deepseek.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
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
    credPathHint: 'Vault 加密档案 → 终端按需注入 OMP_API_KEY',
    primaryAuthMode: 'oauth',
    oauthBtnLabel: '',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: false,
    importHint: '支持 名称|BaseURL|API_KEY、纯 API Key 逐行或 JSON 数组导入',
    apiKeyDefaultBaseUrl: 'https://api.openai.com/v1',
    apiKeyPlaceholder: 'sk-...',
    quotaHeadPrefix: 'API Key 加密档案'
  }
];

const AVATAR_GRADIENTS = [
  'linear-gradient(135deg,#10B981,#059669)',
  'linear-gradient(135deg,#6C78FF,#4A56E2)',
  'linear-gradient(135deg,#F59E0B,#D97706)',
  'linear-gradient(135deg,#0EA5E9,#2563EB)',
  'linear-gradient(135deg,#8B5CF6,#6366F1)'
];

function formatRelativeSync(iso: string | null | undefined, nowMs: number): string | null {
  if (!iso) return null;
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return null;
  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (diffSec < 45) return '刚刚同步';
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前同步`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前同步`;
  return `${Math.floor(diffSec / 86400)} 天前同步`;
}

function formatExpiryBadge(acct: AccountPublicDto, nowMs: number): { text: string; tone: 'emerald' | 'indigo' | 'coral' | 'slate' } {
  if (acct.authMode === 'api_key') return { text: 'Vault 已加密', tone: 'indigo' };
  if (acct.status === 'banned') return { text: '已封禁 · 已跳过', tone: 'coral' };
  if (acct.status === 'revoked') return { text: 'Token 已失效', tone: 'coral' };
  if (acct.status === 'unverified') return { text: '待验活', tone: 'slate' };
  if (!acct.expiryTimestamp || acct.expiryTimestamp <= 0) return { text: '凭据有效', tone: 'emerald' };
  const diffMin = Math.round((acct.expiryTimestamp * 1000 - nowMs) / 60000);
  if (diffMin >= 1440) return { text: `Token 有效 · ${Math.round(diffMin / 1440)}d`, tone: 'emerald' };
  if (diffMin > 5) return { text: `Token 有效 · ${diffMin}m`, tone: 'emerald' };
  return { text: 'RT 有效 · 切号自动续期', tone: 'emerald' };
}

function maskApiKeyPreview(label?: string): string {
  if (!label) return '已加密托管（点凭据抽屉按需查看）';
  return label;
}

export const MultiPlatformAccountPool: React.FC<Props> = ({
  data,
  selectedSeatId,
  onSelectSeat,
  privacyMode = false,
  focusVerifyTarget,
  onReload,
  onOpenSettings,
  onToast
}) => {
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
  const [switchBanner, setSwitchBanner] = useState<{ title: string; steps: AccountSwitchStep[] } | null>(null);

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

  const nodeOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [{ value: '', label: `跟随 ${spec.name} 席位默认` }];
    for (const n of data.nodes) {
      const score = n.purity?.score != null ? ` · ${n.purity.grade}${n.purity.score}分` : '';
      const ip = n.exitIp && n.exitIp !== '待检测' ? ` (${maskIp(n.exitIp, privacyMode)})` : '';
      base.push({
        value: n.id,
        label: `${n.name}${score}${ip}`,
        dotColor: n.status === 'online' ? '#34D399' : n.status === 'offline' ? '#F27973' : '#94A3B8'
      });
    }
    return base;
  }, [data.nodes, privacyMode, spec.name]);

  const ipUsageCount = useMemo(() => {
    const counts = new Map<string, number>();
    const nodeMap = new Map(data.nodes.map(n => [n.id, n]));
    for (const a of accounts) {
      const nid = a.boundNodeId || seat?.boundNodeId || '';
      const ip = nodeMap.get(nid)?.exitIp;
      if (ip && ip !== '待检测' && ip !== '物理网卡直出') {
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
        onToast(`已载入文件：${file.name}`);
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
        if (st.message) setOauthStatusText(maskSensitiveText(st.message, privacyMode));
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
          onToast(maskSensitiveText(st.message ?? `${spec.name} 授权入库成功：${st.account?.email ?? ''}`, privacyMode));
        } else if (st.status === 'error') {
          settled = true;
          setOauthStatusTone('error');
          setOauthSessionId(null);
          setOauthUserCode('');
          if (st.message) onToast(maskSensitiveText(st.message, privacyMode));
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
  }, [oauthOpen, oauthSessionId, activePlatform, onReload, onToast, spec.name, privacyMode]);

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
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '读取加密凭据失败');
    } finally {
      if (vaultReqSeqRef.current === seq) {
        setLoadingVault(false);
      }
    }
  }

  async function copyText(text: string | null | undefined, label: string) {
    if (!text) return;
    await navigator.clipboard?.writeText(text);
    onToast(`已复制${label}`);
  }

  async function handleCaptureLocal() {
    if (capturing) return;
    setCapturing(true);
    try {
      const res = await api.captureLocalPlatformAccount(activePlatform);
      await onReload();
      onToast(`已捕获本机 ${spec.name} 账号 (${maskEmail(res.account.email, privacyMode)}) 并加密入库`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : `捕获本机 ${spec.name} 账号失败`);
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
          ? `${maskEmail(res.account.email, privacyMode)}：${res.message}`
          : `已通过「${res.nodeName}」同步 ${maskEmail(res.account.email, privacyMode)} 状态与配额`
      );
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? err.message : '刷新账号失败');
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
      const skipTxt = skippedBanned > 0 ? `，已跳过 ${skippedBanned} 个封禁号` : '';
      onToast(`${targetName} 批量检活完成：${okCnt} 个有效，${errCnt} 个异常${skipTxt}`);
    } finally {
      setRefreshingAll(false);
    }
  }

  async function handleSwitch(acct: AccountPublicDto, opts?: { launchTerminal?: boolean; isolatedHome?: boolean; closeRunningApp?: boolean }) {
    const targetPlatform = activePlatform;
    const targetName = spec.name;
    const willLaunch = opts?.launchTerminal ?? launchOnSwitch;
    setBusyId(acct.id);
    try {
      const res = await api.switchPlatformAccount(targetPlatform, acct.id, {
        syncSeatNode,
        launchTerminal: willLaunch,
        isolatedHome: opts?.isolatedHome ?? (willLaunch && Boolean(spec.supportsIsolatedHome) && isolatedGeminiHome),
        closeRunningApp: opts?.closeRunningApp ?? (Boolean(spec.supportsCloseIde) && closeRunningIde)
      });
      if (activePlatformRef.current === targetPlatform) {
        setSwitchBanner({
          title: `已切换 ${targetName} 至 ${maskEmail(res.switchedEmail, privacyMode)}（出口：${res.nodeName}）`,
          steps: res.steps
        });
      }
      await onReload();
      onToast(maskSensitiveText(res.message, privacyMode));
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '切号失败');
    } finally {
      setBusyId(null);
    }
  }

  function openEditModal(acct: AccountPublicDto) {
    setEditTarget(acct);
    setEditLabel(acct.label ?? '');
    setEditPlanTier(acct.planTier ?? '');
    setEditApiKey('');
    setEditApiBaseUrl(acct.providerMeta?.api_base_url ?? '');
    setEditModelOverride(acct.providerMeta?.model_override ?? '');
    setEditClaudeAuthEnv(
      acct.providerMeta?.claude_auth_env === 'ANTHROPIC_AUTH_TOKEN'
        ? 'ANTHROPIC_AUTH_TOKEN'
        : 'ANTHROPIC_API_KEY'
    );
  }

  async function handleSaveEdit() {
    if (!editTarget || editSaving) return;
    setEditSaving(true);
    try {
      const payload: Parameters<typeof api.updatePlatformAccount>[2] = {
        label: editLabel.trim(),
        planTier: editPlanTier.trim() || undefined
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
      onToast('已更新账号配置');
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '保存账号信息失败');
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
      onToast(nodeId ? '已更新账号专属出口线路' : `已改为跟随 ${spec.name} 席位默认线路`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新出口线路失败');
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(acct: AccountPublicDto) {
    if (!window.confirm(`确定从 ${spec.name} 账号池移除 ${maskEmail(acct.email, privacyMode)} 吗？（不影响本机当前凭据）`)) {
      return;
    }
    setBusyId(acct.id);
    try {
      await api.deletePlatformAccount(activePlatform, acct.id);
      if (openVaultId === acct.id) closeVaultDrawer();
      await onReload();
      onToast('已从账号池移除该账号');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '删除账号失败');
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
      setOauthStatusText(maskSensitiveText(res.message ?? '授权监听已就绪...', privacyMode));
      setOauthStatusTone('pending');
      if (mode === 'device_code' && res.userCode) {
        void navigator.clipboard?.writeText(res.userCode).then(() => {
          onToast('已自动复制新设备码到剪贴板');
        }).catch(() => {});
      }
    } catch (err) {
      const msg = err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '启动授权失败';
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
      onToast(`${spec.name} 授权入库成功：${maskEmail(res.account.email, privacyMode)}`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : '手动提交回调失败';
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
      onToast(`已加密入库 ${spec.name} API Key 档案：${maskEmail(res.account.email, privacyMode)}`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '添加 API Key 失败');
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
      const platHint = res.crossPlatform && (res.importedPlatforms?.length ?? 0) > 1
        ? `（跨 ${res.importedPlatforms!.length} 个平台自动还原）`
        : '';
      onToast(`导入完成：成功 ${res.importedCount} 条，失败 ${res.failedCount} 条${platHint}`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '批量导入失败');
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
      <div className="platform-switcher-bar" role="tablist" aria-label="切换多应用账号池平台">
        {(['core', 'extended'] as const).map(grp => (
          <div key={grp} className="plat-switch-row">
            <span className="plat-row-label">{grp === 'core' ? '核心平台' : '扩展 IDE'}</span>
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
                  {hasAlert && <span className="plat-alert-dot" title="该平台存在刷新异常、冷却或失效账号" />}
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
              <span className="plat-row-label">CLI 密钥</span>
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
                    ? '收起 CLI ▴'
                    : `更多 CLI (${cliSpecs.length}${cliTotalAccounts > 0 ? ` · ${cliTotalAccounts}档案` : ''}) ▾`}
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
          onOpenSettings={onOpenSettings}
          onToast={onToast}
        />
      ) : (
        <div className="agy-pool-root">
          {/* 顶部平台摘要与专属操作条（与 Antigravity 池共用同一套卡片视觉规范） */}
          <div className="agy-pool-summary">
            <div className="agy-pool-kpis">
              <div className="agy-kpi">
                <span className="agy-kpi-label">当前本机激活账号</span>
                <span className="agy-kpi-val">
                  {currentPool.activeEmail ? (
                    <>
                      <span className="dot-live" />
                      <span>{maskEmail(currentPool.activeEmail, privacyMode)}</span>
                    </>
                  ) : (
                    <span style={{ color: 'var(--text-muted)' }}>未检测到本机登录态</span>
                  )}
                </span>
              </div>
              {tierDistribution.length > 0 ? (
                <div className="agy-kpi">
                  <span className="agy-kpi-label">账号池订阅分布</span>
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
                  <span className="agy-kpi-label">本机凭据路径</span>
                  <span className="agy-kpi-val mono" style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
                    {spec.credPathHint}
                  </span>
                </div>
              )}
              <div className="agy-kpi">
                <span className="agy-kpi-label">OAuth / 刷 Token 路由</span>
                <span className="agy-kpi-val" style={{ color: (currentPool.cooldownRemainingSecs ?? 0) > 0 ? 'var(--accent-amber-text)' : 'var(--accent-indigo)' }}>
                  {(currentPool.cooldownRemainingSecs ?? 0) > 0
                    ? `429 限流冷却中（剩 ${Math.ceil((currentPool.cooldownRemainingSecs ?? 0) / 60)}m）`
                    : '各号独立绑定节点直出'}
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
                  {spec.oauthBtnLabel}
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
                  ⌘ Device Code 授权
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
                  🔑 添加 API Key / 中转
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
                ⇣ 导入凭据 / JSON
              </button>
              <button
                type="button"
                className={`btn-pill ${selectedAccountIds.size > 0 ? 'btn-primary' : 'btn-soft'} btn-sm`}
                disabled={allExistingAccountIds.size === 0}
                title="导出已勾选账号、当前平台或全部 20 平台加密备份"
                onClick={() => openExportModal()}
              >
                {selectedAccountIds.size > 0 ? `⇡ 导出已选 (${selectedAccountIds.size})` : '⇡ 导出账号'}
              </button>
              <button
                type="button"
                className="btn-pill btn-soft btn-sm"
                disabled={capturing}
                onClick={() => void handleCaptureLocal()}
              >
                {capturing
                  ? '捕获中...'
                  : spec.supportsOAuth === false
                    ? '◎ 捕获当前环境变量'
                    : '◎ 捕获本机当前号'}
              </button>
              {accounts.some(a => a.authMode !== 'api_key') && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={refreshingAll}
                  onClick={() => void handleRefreshAll()}
                >
                  {refreshingAll ? '检活中...' : '↻ 全部检活'}
                </button>
              )}
              {onOpenSettings && (() => {
                const smartRealtime = data.preferences?.accountQuotaSmartRealtime !== false && refreshIntervalMin > 0;
                const refreshAll = Boolean(data.preferences?.accountQuotaRefreshAll);
                const inactiveMins = data.preferences?.inactiveAccountQuotaRefreshMinutes ?? 0;
                const fmtShort = (m: number) => (m >= 1440 && m % 1440 === 0 ? `${m / 1440}天` : m >= 60 && m % 60 === 0 ? `${m / 60}h` : `${m}m`);
                const activeShort = smartRealtime ? '智能实时' : (refreshIntervalMin > 0 ? `${refreshIntervalMin}m` : '关');
                const activeFull = smartRealtime ? `智能准实时(空闲${refreshIntervalMin}m)` : (refreshIntervalMin > 0 ? `每 ${refreshIntervalMin} 分钟` : '已关闭');
                const label = refreshAll
                  ? (refreshIntervalMin > 0 ? `${smartRealtime ? '智能实时' : `${refreshIntervalMin}分钟`}(全部)` : '已关闭')
                  : inactiveMins > 0
                    ? `${activeShort} / 待命${fmtShort(inactiveMins)}`
                    : (smartRealtime ? '智能实时' : (refreshIntervalMin > 0 ? `${refreshIntervalMin}分钟` : '已关闭'));
                const standbyDesc = refreshAll
                  ? (refreshIntervalMin > 0 ? `每 ${refreshIntervalMin} 分钟常规巡检` : '已关闭')
                  : inactiveMins > 0
                    ? `每 ${fmtShort(inactiveMins)}`
                    : '仅 7 天休眠保活';
                return (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    title={`激活号：${activeFull} · 非使用中号：${standbyDesc}（点击前往系统设置调整）`}
                    onClick={onOpenSettings}
                  >
                    ⚙ 自动刷新：{label}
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
                  <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>版本区域:</span>
                  <div className="region-seg" role="group" aria-label="选择国际版或国内版">
                    <button
                      type="button"
                      className={`region-opt ${regionEdition === 'intl' ? 'active' : ''}`}
                      onClick={() => setRegionEdition('intl')}
                    >
                      {activePlatform === 'trae' ? '国际版 · trae.ai' : '国际版 · codebuddy.ai'}
                    </button>
                    <button
                      type="button"
                      className={`region-opt ${regionEdition === 'cn' ? 'active' : ''}`}
                      onClick={() => setRegionEdition('cn')}
                    >
                      {activePlatform === 'trae' ? '国内版 · trae.cn' : '国内版 · codebuddy.cn'}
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
                  <span>切号写入前安全关闭运行中的 {spec.name} 进程（防本地库锁冲突）</span>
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
                    ? `切号同时带 :${seatPort} 专线重启 ${spec.name}`
                    : `切号同时自动新开 :${seatPort} 专线终端（CLI 默认仅原子替换凭据）`}
                </span>
              </label>
              <label className="agy-inline-switch">
                <input
                  type="checkbox"
                  checked={syncSeatNode}
                  onChange={e => setSyncSeatNode(e.target.checked)}
                />
                <span>切号同步切换 {spec.name} 席位绑定出口</span>
              </label>
              {spec.supportsIsolatedHome && (
                <label className="agy-inline-switch">
                  <input
                    type="checkbox"
                    checked={isolatedGeminiHome}
                    onChange={e => setIsolatedGeminiHome(e.target.checked)}
                  />
                  <span>{spec.isolatedHomeLabel ?? '启动时使用独立隔离目录'}</span>
                </label>
              )}
            </div>
          </div>

          {accounts.length > 0 && (
            <div className={`agy-bulk-select-bar ${selectedAccountIds.size > 0 ? 'has-selection' : ''}`}>
              <div className="agy-bulk-left">
                <label className="agy-bulk-check-label" title="全选或取消全选当前平台全部账号（卡片支持 Shift + 点击区间连选）">
                  <input
                    ref={selectAllRef}
                    type="checkbox"
                    className="agy-select-check-input"
                    checked={allVisibleSelected}
                    onChange={handleToggleSelectAllVisible}
                  />
                  <span>全选当前列表 ({accounts.length})</span>
                </label>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={handleSelectOnlyValidVisible}
                >
                  仅选有效号
                </button>
                {selectedAccountIds.size > 0 && (
                  <span className="agy-pill indigo mono">
                    {selectedAccountIds.size > visibleSelectedCount
                      ? `本页 ${visibleSelectedCount} / 跨平台共选 ${selectedAccountIds.size} 个`
                      : `已选 ${selectedAccountIds.size} 个`}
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
                      ⇡ 导出已选 ({selectedAccountIds.size})
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      onClick={handleClearSelection}
                    >
                      清空选择
                    </button>
                  </>
                ) : (
                  <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                    勾选卡片可批量或跨平台导出 · 支持 Shift 连选
                  </span>
                )}
              </div>
            </div>
          )}

          {switchBanner && (
            <div className="agy-switch-banner">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
                <strong style={{ fontSize: 12.5 }}>{switchBanner.title}</strong>
                <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setSwitchBanner(null)}>
                  收起
                </button>
              </div>
              <div className="agy-step-chips">
                {switchBanner.steps.map((s, idx) => (
                  <span key={idx} className={`agy-step-chip ${s.ok ? 'ok' : 'err'}`}>
                    {s.ok ? '✓' : '✕'} {maskSensitiveText(s.detail, privacyMode)}
                  </span>
                ))}
              </div>
            </div>
          )}

          {/* 空状态或账号卡片网格 */}
          {accounts.length === 0 ? (
            <div className="nordic-card agy-empty-state">
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 9, fontSize: 15, fontWeight: 700 }}>
                <SeatBrandIcon seatId={spec.seatId} size={22} />
                <span>{spec.name} 账号池为空</span>
              </div>
              <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', maxWidth: 580, lineHeight: 1.6 }}>
                {spec.supportsOAuth === false ? (
                  <>
                    为 <strong style={{ color: 'var(--text-primary)' }}>{spec.name}</strong> 维护多套加密 API Key / 自定义 Base URL / 模型覆盖与专属出口节点档案（<code className="mono">{spec.credPathHint}</code>）。设为激活后点击「新开专线终端」将通过一次性自毁脚本安全注入环境变量，绝不把明文 Key 写入系统环境或命令行。
                  </>
                ) : (
                  <>
                    支持一键捕获本机已登录凭据（<code className="mono">{spec.credPathHint}</code>）、使用官方 OAuth PKCE
                    {spec.supportsDeviceCode ? ' / Device Code' : ''}
                    {spec.supportsApiKey ? ' / API Key（含自定义中转 Base URL）' : ''} 添加多个账号，为每个账号绑定独立住宅出口并一键安全切换。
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
                      🔑 添加第一个 API Key 档案
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      disabled={capturing}
                      onClick={() => void handleCaptureLocal()}
                    >
                      {capturing ? '捕获中...' : '◎ 捕获当前环境变量'}
                    </button>
                  </>
                ) : (
                  <>
                    <button type="button" className="btn-pill btn-primary btn-sm" onClick={() => void handleCaptureLocal()}>
                      ◎ 捕获本机当前账号
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      onClick={() => {
                        setOauthMode(spec.primaryAuthMode);
                        setOauthOpen(true);
                      }}
                    >
                      {spec.oauthBtnLabel}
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
                    ⌘ Device Code 授权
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
                    🔑 添加 API Key / 中转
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
                          title="勾选导出此账号（按住 Shift 点击支持区间连选）"
                          onClick={e => e.stopPropagation()}
                        >
                          <input
                            type="checkbox"
                            className="agy-select-check-input"
                            checked={isSelected}
                            aria-label={`选择导出账号 ${acct.email}`}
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
                            {isBanned && <span className="agy-pill coral">✕ 已封禁 (BANNED)</span>}
                            {acct.isActive && !isBanned && <span className="agy-pill emerald">● 当前使用中</span>}
                            {spec.supportsRegionEdition && (
                              <span className={`agy-pill ${acct.providerMeta?.region_edition === 'cn' ? 'coral' : 'sky'}`}>
                                {acct.providerMeta?.region_edition === 'cn' ? '国内版 · CN' : '国际版 · INTL'}
                              </span>
                            )}
                            <span className="agy-pill slate">
                              {acct.source === 'device_code'
                                ? 'Device Code'
                                : acct.source === 'api_key'
                                  ? 'API Key 模式'
                                  : acct.source === 'oauth'
                                    ? (activePlatform === 'zed' ? 'RSA-OAEP' : 'OAuth')
                                    : acct.source === 'local'
                                      ? '本机捕获'
                                      : '导入'}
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
                        ⛔ {acct.lastError || '上游返回账号已封禁或暂停 (BANNED / SUSPENDED)，后台刷新与一键切号已锁定保护。'}
                      </div>
                    )}

                    {/* API Key 模式结构化档案卡片 OR 官方实时配额网格 */}
                    {isApiKey ? (
                      <div className="acc-quota-box">
                        <div className="acc-quota-head">
                          <span>API Key 加密档案（切换保留代理接管配置）</span>
                          <span className="mono">{acct.providerMeta?.model_override || '默认模型'}</span>
                        </div>
                        <div style={{ display: 'flex', flexDirection: 'column', gap: 5, fontSize: 11.5 }}>
                          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                            <span style={{ color: 'var(--text-muted)' }}>Base URL</span>
                            <span className="mono" style={{ color: 'var(--text-primary)' }}>
                              {maskUrlHost(acct.providerMeta?.api_base_url || spec.apiKeyDefaultBaseUrl, privacyMode)}
                            </span>
                          </div>
                          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                            <span style={{ color: 'var(--text-muted)' }}>密钥状态</span>
                            <span className="mono" style={{ color: 'var(--accent-emerald-text)' }}>
                              {maskApiKeyPreview()}
                            </span>
                          </div>
                        </div>
                      </div>
                    ) : buckets.length > 0 ? (
                      <div className={`acc-quota-box ${hasBlockedByWeekly ? 'is-crit' : ''}`}>
                        <div className="acc-quota-head">
                          <span>
                            {hasBlockedByWeekly
                              ? '⚠ 周配额已耗尽，已联动阻断 5h 主窗口'
                              : `${acct.quota?.planLabel ? `${acct.quota.planLabel} · ` : ''}${spec.quotaHeadPrefix}`}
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
                            const resetDisp = formatQuotaBucketResetLabel(b, acct.quota?.fetchedAt, clockNowMs);
                            return (
                              <div key={b.key} className={`q-cell ${isBlocked ? 'is-blocked' : ''}`}>
                                <div className="q-metric-top">
                                  <span className="q-name">{b.label}</span>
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
                                    {isBlocked ? '受 7d 上限阻断' : isUnlimited ? '无限制' : b.period === 'weekly' ? '周剩余' : '剩余'}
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
                      <span className="agy-binding-label">专属出口线路</span>
                      <div style={{ flex: 1, minWidth: 0, maxWidth: 340 }}>
                        <CustomSelect
                          size="sm"
                          value={acct.boundNodeId ?? ''}
                          options={nodeOptions}
                          onChange={v => void handleUpdateBoundNode(acct, v)}
                          ariaLabel="选择该账号专属出口线路"
                        />
                      </div>
                    </div>

                    {sharedIpCount >= 2 && boundNode?.exitIp && (
                      <div className="agy-ip-warn">
                        ⚠ 当前有 {sharedIpCount} 个 {spec.name} 账号共用出口 IP {maskIp(boundNode.exitIp, privacyMode)}，建议分配独立住宅节点防关联
                      </div>
                    )}

                    {!isBanned && acct.lastError && (
                      <div className={`agy-err-banner ${acct.status === 'revoked' ? 'is-crit' : ''}`} title={maskSensitiveText(acct.lastError, privacyMode)}>
                        <span className="agy-err-badge">{acct.status === 'revoked' ? 'RT 失效' : '刷新提示'}</span>
                        <span>{maskSensitiveText(acct.lastError, privacyMode)}</span>
                      </div>
                    )}

                    {/* 加密凭据抽屉（含 API Key / 密码 / 辅邮 / 2FA） */}
                    {hasVault && isVaultOpen && (
                      <div className="acc-vault-panel">
                        {loadingVault || !vaultSecrets || vaultSecrets.id !== acct.id ? (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>正在从本地加密保险库按需解密...</div>
                        ) : (
                          <>
                            {vaultSecrets.apiKey && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">API Key</span>
                                  <span className="vault-v mono">
                                    {maskApiKeyValue(vaultSecrets.apiKey, revealApiKey, privacyMode)}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  {!privacyMode && (
                                    <button type="button" className="vault-tiny-btn" onClick={() => setRevealApiKey(v => !v)}>
                                      {revealApiKey ? '隐藏' : '显示'}
                                    </button>
                                  )}
                                  <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.apiKey, 'API Key')}>
                                    复制
                                  </button>
                                </div>
                              </div>
                            )}
                            {vaultSecrets.password && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">账号密码</span>
                                  <span className="vault-v mono">{revealPwd && !privacyMode ? vaultSecrets.password : '••••••••••••'}</span>
                                </div>
                                <div className="vault-actions">
                                  {!privacyMode && (
                                    <button type="button" className="vault-tiny-btn" onClick={() => setRevealPwd(v => !v)}>
                                      {revealPwd ? '隐藏' : '显示'}
                                    </button>
                                  )}
                                  <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.password, '账号密码')}>
                                    复制
                                  </button>
                                </div>
                              </div>
                            )}
                            {vaultSecrets.recoveryEmail && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">辅助邮箱</span>
                                  <span className="vault-v mono">{maskEmail(vaultSecrets.recoveryEmail, privacyMode)}</span>
                                </div>
                                <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.recoveryEmail, '辅助邮箱')}>
                                  复制
                                </button>
                              </div>
                            )}
                            {vaultSecrets.totpCode && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">2FA 动态码</span>
                                  <span className="vault-v mono" style={{ color: 'var(--accent-emerald-text)', fontWeight: 700 }}>
                                    {privacyMode ? '••• •••' : vaultSecrets.totpCode}
                                  </span>
                                </div>
                                <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.totpCode, '2FA 验证码')}>
                                  复制
                                </button>
                              </div>
                            )}
                            <div className="vault-foot">
                              <span>DPAPI / AES 按需解密 · 30s 自动隐藏</span>
                              <button type="button" className="vault-tiny-btn" onClick={closeVaultDrawer}>收起</button>
                            </div>
                          </>
                        )}
                      </div>
                    )}

                    <div className="agy-card-footer">
                      {isBanned ? (
                        <button type="button" className="btn-pill btn-soft btn-xs" disabled style={{ opacity: 0.5 }}>
                          ⇄ 封禁号禁止切号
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
                            ? '启动中...'
                            : spec.supportsIsolatedHome && isolatedGeminiHome
                              ? activePlatform === 'copilot'
                                ? `▶ 独立隔离目录启动 VS Code (:${seatPort})`
                                : `▶ 独立目录启动 (:${seatPort})`
                              : spec.isIde
                                ? `▶ 专线重启 ${spec.name} (:${seatPort})`
                                : `▶ 新开专线终端 (:${seatPort})`}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn-pill btn-primary btn-xs"
                          disabled={isBusy || acct.status === 'revoked'}
                          onClick={() => void handleSwitch(acct)}
                        >
                          {isBusy ? '切换中...' : isApiKey ? '⇄ 切换为 API Key 模式' : '⇄ 切换为本机激活号'}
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
                            {spec.isIde ? '切号+专线启动' : '切号+开终端'}
                          </button>
                        )}
                        {hasVault && (
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-xs"
                            onClick={() => void handleToggleVault(acct)}
                          >
                            {isVaultOpen ? '收起凭据' : '凭据'}
                          </button>
                        )}
                        {!isApiKey && (
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-xs"
                            disabled={isBusy}
                            title="经专属出口刷新 Token 与官方配额"
                            onClick={() => void handleRefreshOne(acct)}
                          >
                            ↻
                          </button>
                        )}
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          title="快捷导出该账号信息或凭据"
                          onClick={() => openExportModal({ singleAccountId: acct.id })}
                        >
                          导出
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => openEditModal(acct)}
                        >
                          编辑
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-danger-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => void handleDelete(acct)}
                        >
                          删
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
                        ? `${spec.name} Device Code 授权`
                        : activePlatform === 'cursor'
                          ? 'Cursor Deep-Control 无端口轮询登录'
                          : activePlatform === 'codebuddy'
                            ? 'CodeBuddy 零端口登录授权'
                            : activePlatform === 'zed'
                              ? 'Zed RSA-OAEP 2048 本地加密握手'
                              : `${spec.name} OAuth 2.0 授权`}
                    </div>
                    <div className="agy-modal-sub">
                      {oauthMode === 'device_code'
                        ? activePlatform === 'codex'
                          ? '无需占用本地 1455 端口，轮询与换码强制经由选定独立出口直出。'
                          : '无需占用本地端口，设备码轮询与令牌交换强制经由选定独立出口直出。'
                        : activePlatform === 'cursor' || activePlatform === 'codebuddy'
                          ? '无需监听本地端口，浏览器完成登录后后台自动经选定出口轮询入库。'
                          : activePlatform === 'zed'
                            ? '本机生成一次性 RSA-2048 密钥对，密文回调在本地解密后立即销毁私钥。'
                            : '换码、拉取邮箱与官方配额强制经由选定独立出口直出，绝不串 IP。'}
                    </div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => void handleCloseOAuthModal()}>
                    关闭
                  </button>
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">① 指定该账号的专属出口线路</label>
                  <CustomSelect
                    size="sm"
                    value={oauthNodeId}
                    options={nodeOptions}
                    onChange={setOauthNodeId}
                    ariaLabel="选择专属出口线路"
                  />
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">② 账号备注（可选）</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder="例如：主力 Pro 美区 / 企业工作空间"
                    value={oauthLabel}
                    onChange={e => setOauthLabel(e.target.value)}
                  />
                </div>

                {activePlatform === 'kiro' && (
                  <div style={{ display: 'grid', gridTemplateColumns: '140px minmax(0,1fr)', gap: 8 }}>
                    <div className="agy-field">
                      <label className="agy-field-label">AWS 区域</label>
                      <input
                        type="text"
                        className="nordic-input mono"
                        placeholder="us-east-1"
                        value={kiroRegion}
                        onChange={e => setKiroRegion(e.target.value)}
                      />
                    </div>
                    <div className="agy-field">
                      <label className="agy-field-label">IAM Identity Center Start URL（留空默认 Builder ID）</label>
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
                    <label className="agy-field-label">③ 服务端点区域</label>
                    <div className="region-seg" role="group" aria-label="选择登录区域">
                      <button
                        type="button"
                        className={`region-opt ${regionEdition === 'intl' ? 'active' : ''}`}
                        onClick={() => setRegionEdition('intl')}
                      >
                        {activePlatform === 'trae' ? '国际版 · trae.ai (SG/US)' : '国际版 · codebuddy.ai'}
                      </button>
                      <button
                        type="button"
                        className={`region-opt ${regionEdition === 'cn' ? 'active' : ''}`}
                        onClick={() => setRegionEdition('cn')}
                      >
                        {activePlatform === 'trae' ? '国内版 · trae.cn (v2 账单)' : '国内版 · codebuddy.cn'}
                      </button>
                    </div>
                  </div>
                )}

                {activePlatform === 'zed' && oauthUserCode && (
                  <div className="device-code-banner" style={{ borderColor: 'rgba(56,189,248,0.42)' }}>
                    <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>RSA-OAEP 2048 临时公钥指纹（收到密文回调后本地解密并销毁私钥）</span>
                    <div className="mono zed-fp-code">{oauthUserCode}</div>
                  </div>
                )}

                {oauthMode === 'device_code' && oauthUserCode && (
                  <div className="device-code-banner">
                    <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>请在浏览器验证页输入以下一次性设备码</span>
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
                        ? (oauthUserCode ? '↗ 重新获取并打开验证页' : `↗ 获取设备码并打开 ${spec.pillLabel} 验证页`)
                        : activePlatform === 'cursor'
                          ? '↗ 生成 Deep-Control 链接并打开浏览器'
                          : activePlatform === 'codebuddy'
                            ? '↗ 生成零端口登录链接并打开浏览器'
                            : '↗ 启动监听并打开浏览器授权'}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      disabled={oauthBusy}
                      onClick={() => {
                        if (oauthMode === 'device_code' && oauthUserCode) {
                          void copyText(oauthUserCode, '设备码');
                        } else if (oauthAuthUrl) {
                          void copyText(oauthAuthUrl, '授权链接');
                        } else {
                          void handleStartOAuth(oauthMode, false);
                        }
                      }}
                    >
                      {oauthMode === 'device_code'
                        ? (oauthUserCode ? '复制设备码' : '仅获取设备码')
                        : (oauthAuthUrl ? '复制授权链接' : '生成链接')}
                    </button>
                  </div>

                  {oauthRedirectUri && oauthMode === 'oauth' && activePlatform !== 'cursor' && activePlatform !== 'codebuddy' && (
                    <div className="mono" style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                      回调地址：{oauthRedirectUri}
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
                      <label className="agy-field-label">外置 / 指纹浏览器兜底：粘贴回调 URL 或授权码</label>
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
                          提交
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
                    <div className="agy-modal-title">添加 {spec.name} API Key / 自定义中转档案</div>
                    <div className="agy-modal-sub">
                      密钥将通过 DPAPI / AES 加密落盘；切号写入本地配置时严格保留代理接管环境变量。
                    </div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setApiKeyOpen(false)}>
                    关闭
                  </button>
                </div>

                <div className="agy-field">
                  <label className="agy-field-label">档案名称（可选）</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder={`例如：${spec.name} 官方 Key / 公司中转`}
                    value={akName}
                    onChange={e => setAkName(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">API Key（必填）</label>
                  <input
                    type="password"
                    className="nordic-input mono"
                    placeholder={spec.apiKeyPlaceholder}
                    value={akKey}
                    onChange={e => setAkKey(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">自定义 Base URL（可选，留空走官方地址）</label>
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
                        ? '默认模型覆盖 ANTHROPIC_MODEL（可选）'
                        : activePlatform === 'codex'
                          ? '默认模型覆盖（可选，同步写入 ~/.codex/config.toml）'
                          : activePlatform === 'gemini-cli'
                            ? '默认模型覆盖 GEMINI_MODEL（可选，同步写入 .gemini/.env）'
                            : '默认模型覆盖 MODEL（可选，按需注入终端环境变量）'}
                    </label>
                    <input
                      type="text"
                      className="nordic-input mono"
                      placeholder={
                        activePlatform === 'claude'
                          ? '例如：claude-sonnet-4-5'
                          : activePlatform === 'codex'
                            ? '例如：gpt-5.4 / o4-mini'
                            : activePlatform === 'gemini-cli'
                              ? '例如：gemini-2.5-pro'
                              : '例如：deepseek-reasoner / kimi-k2 / grok-4'
                      }
                      value={akModel}
                      onChange={e => setAkModel(e.target.value)}
                    />
                  </div>
                )}
                {activePlatform === 'claude' && (
                  <div className="agy-field">
                    <label className="agy-field-label">中转鉴权变量模式（兼容 NewAPI / CRS 等中转）</label>
                    <div style={{ display: 'flex', gap: 8 }}>
                      <button
                        type="button"
                        className={`btn-pill btn-xs ${akClaudeAuthEnv === 'ANTHROPIC_API_KEY' ? 'btn-primary' : 'btn-soft'}`}
                        onClick={() => setAkClaudeAuthEnv('ANTHROPIC_API_KEY')}
                      >
                        ANTHROPIC_API_KEY（官方 / x-api-key）
                      </button>
                      <button
                        type="button"
                        className={`btn-pill btn-xs ${akClaudeAuthEnv === 'ANTHROPIC_AUTH_TOKEN' ? 'btn-primary' : 'btn-soft'}`}
                        onClick={() => setAkClaudeAuthEnv('ANTHROPIC_AUTH_TOKEN')}
                      >
                        ANTHROPIC_AUTH_TOKEN（Bearer 中转）
                      </button>
                    </div>
                  </div>
                )}
                <div className="agy-field">
                  <label className="agy-field-label">绑定专属出口线路</label>
                  <CustomSelect
                    size="sm"
                    value={akNodeId}
                    options={nodeOptions}
                    onChange={setAkNodeId}
                    ariaLabel="API Key 专属出口线路"
                  />
                </div>
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setApiKeyOpen(false)}>
                    取消
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={akSaving || !akKey.trim()}
                    onClick={() => void handleSaveApiKey()}
                  >
                    {akSaving ? '保存中...' : '加密保存入库'}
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
                    <div className="agy-modal-title">导入 {spec.name} 账号凭据 / JSON</div>
                    <div className="agy-modal-sub">{spec.importHint}</div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={closeImportModal}>
                    关闭
                  </button>
                </div>
                <div className="agy-field">
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                    <label className="agy-field-label">粘贴导入内容（支持 APH 跨平台 JSON 与 .aphbak 加密包）</label>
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
                        📂 读取文件
                      </button>
                      {importPreview && !importPreview.requiresPassphrase && (
                        <span className="agy-pill emerald">
                          识别 {importPreview.validCount}/{importPreview.total} 条有效
                          {importPreview.isBundle && (importPreview.platforms?.length ?? 0) > 1
                            ? ` · 跨 ${importPreview.platforms!.length} 平台`
                            : ''}
                        </span>
                      )}
                    </div>
                  </div>
                  <textarea
                    className="nordic-textarea mono"
                    rows={5}
                    placeholder={`${spec.importHint}\n也可直接粘贴或读取 .json / .aphbak 备份文件`}
                    value={importText}
                    onChange={e => setImportText(e.target.value)}
                  />
                </div>
                {(importPreview?.requiresPassphrase || importPreview?.encryptedBackup || importText.includes('aph-accounts-encrypted-v1')) && (
                  <div className="agy-passphrase-box">
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                      <label className="agy-field-label" style={{ color: 'var(--accent-indigo)' }}>
                        🔐 检测到 .aphbak 口令加密备份包，请输入解密口令
                      </label>
                      {importPreview?.encryptedBackup && !importPreview.requiresPassphrase && (
                        <span className="agy-pill emerald">解密成功 ✓</span>
                      )}
                    </div>
                    <input
                      type="password"
                      className="nordic-input mono"
                      placeholder="输入导出该 .aphbak 文件时设置的加密口令"
                      value={importPassphrase}
                      onChange={e => setImportPassphrase(e.target.value)}
                    />
                    {importPreview?.decryptError && (
                      <div style={{ fontSize: 11.5, color: 'var(--accent-coral-text)' }}>
                        {importPreview.decryptError}
                      </div>
                    )}
                  </div>
                )}
                {importPreview && importPreview.items.length > 0 && (
                  <div className="agy-parse-preview">
                    {importPreview.items.slice(0, 5).map(item => (
                      <div key={item.lineNumber} className="agy-parse-row">
                        <span className="mono" style={{ fontSize: 11.5, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                          {item.platformName && <span className="agy-pill slate">{item.platformName}</span>}
                          <span>#{item.lineNumber} {item.email ? maskEmail(item.email, privacyMode) : '(导入识别中)'}</span>
                        </span>
                        <span style={{ display: 'flex', gap: 4, flexShrink: 0 }}>
                          {item.hasRefreshToken ? (
                            <span className="agy-pill emerald">RT ✓</span>
                          ) : item.hasAccessToken ? (
                            <span className="agy-pill emerald">Token ✓</span>
                          ) : item.hasApiKey ? (
                            <span className="agy-pill indigo">Key ✓</span>
                          ) : (
                            <span className="agy-pill coral">缺凭据</span>
                          )}
                          {item.hasPassword && <span className="agy-pill indigo">密码 ✓</span>}
                          {item.hasTotp && <span className="agy-pill emerald">2FA ✓</span>}
                        </span>
                      </div>
                    ))}
                    {importPreview.items.length > 5 && (
                      <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                        ... 另有 {importPreview.items.length - 5} 条待导入
                      </div>
                    )}
                  </div>
                )}
                <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
                  <div className="agy-field">
                    <label className="agy-field-label">统一绑定出口线路</label>
                    <CustomSelect size="sm" value={importNodeId} options={nodeOptions} onChange={setImportNodeId} ariaLabel="导入绑定线路" />
                  </div>
                  <div className="agy-field">
                    <label className="agy-field-label">统一备注前缀（可选）</label>
                    <input
                      type="text"
                      className="nordic-input"
                      placeholder="例如：美区批次 A"
                      value={importLabelPrefix}
                      onChange={e => setImportLabelPrefix(e.target.value)}
                    />
                  </div>
                </div>
                <label className="agy-check-label">
                  <input type="checkbox" checked={importSkipVerify} onChange={e => setImportSkipVerify(e.target.checked)} />
                  <span>跳过联网验活，直接加密入库（稍后可手动点检活）</span>
                </label>
                {importResults && importResults.some(r => !r.ok) && (
                  <div className="agy-import-errors">
                    {importResults.filter(r => !r.ok).map(r => (
                      <div key={r.lineNumber} style={{ fontSize: 11.5 }}>
                        #{r.lineNumber} {r.email ? maskEmail(r.email, privacyMode) : ''}：{maskSensitiveText(r.message, privacyMode)}
                      </div>
                    ))}
                  </div>
                )}
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={closeImportModal}>
                    取消
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={importing || !importText.trim()}
                    onClick={() => void handleSubmitImport()}
                  >
                    {importing ? '导入验活中...' : '开始导入'}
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
                    <div className="agy-modal-title">编辑 {spec.name} 账号信息</div>
                    <div className="agy-modal-sub">{maskEmail(editTarget.email, privacyMode)}</div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setEditTarget(null)}>
                    关闭
                  </button>
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">账号备注</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder="例如：主力美区 / 公司团队号"
                    value={editLabel}
                    onChange={e => setEditLabel(e.target.value)}
                  />
                </div>
                <div className="agy-field">
                  <label className="agy-field-label">套餐档位覆盖（可选）</label>
                  <input
                    type="text"
                    className="nordic-input"
                    placeholder="例如：PRO / MAX / PLUS / API KEY"
                    value={editPlanTier}
                    onChange={e => setEditPlanTier(e.target.value)}
                  />
                </div>
                {(editTarget.authMode === 'api_key' || spec.supportsApiKey) && (
                  <>
                    <div className="agy-field">
                      <label className="agy-field-label">更新 API Key（留空保持原密钥不变）</label>
                      <input
                        type="password"
                        className="nordic-input mono"
                        placeholder="输入新 Key 将覆盖保存；留空则保持不变"
                        value={editApiKey}
                        onChange={e => setEditApiKey(e.target.value)}
                      />
                    </div>
                    <div className="agy-field">
                      <label className="agy-field-label">自定义 Base URL（留空恢复官方地址）</label>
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
                        <label className="agy-field-label">默认模型覆盖（留空清除）</label>
                        <input
                          type="text"
                          className="nordic-input mono"
                          placeholder="例如：claude-sonnet-4-5 / gpt-5.4 / gemini-2.5-pro / deepseek-reasoner"
                          value={editModelOverride}
                          onChange={e => setEditModelOverride(e.target.value)}
                        />
                      </div>
                    )}
                    {activePlatform === 'claude' && (
                      <div className="agy-field">
                        <label className="agy-field-label">中转鉴权变量模式</label>
                        <div style={{ display: 'flex', gap: 8 }}>
                          <button
                            type="button"
                            className={`btn-pill btn-xs ${editClaudeAuthEnv === 'ANTHROPIC_API_KEY' ? 'btn-primary' : 'btn-soft'}`}
                            onClick={() => setEditClaudeAuthEnv('ANTHROPIC_API_KEY')}
                          >
                            ANTHROPIC_API_KEY（标准）
                          </button>
                          <button
                            type="button"
                            className={`btn-pill btn-xs ${editClaudeAuthEnv === 'ANTHROPIC_AUTH_TOKEN' ? 'btn-primary' : 'btn-soft'}`}
                            onClick={() => setEditClaudeAuthEnv('ANTHROPIC_AUTH_TOKEN')}
                          >
                            ANTHROPIC_AUTH_TOKEN（Bearer 中转）
                          </button>
                        </div>
                      </div>
                    )}
                  </>
                )}
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setEditTarget(null)}>
                    取消
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-primary btn-sm"
                    disabled={editSaving}
                    onClick={() => void handleSaveEdit()}
                  >
                    {editSaving ? '保存中...' : '保存修改'}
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
