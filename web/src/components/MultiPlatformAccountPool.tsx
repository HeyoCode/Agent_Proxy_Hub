import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccountImportPreviewItem,
  AccountPlatformId,
  AccountPublicDto,
  AccountSecretsDto,
  AccountSwitchStep,
  OverviewResponse,
  api,
  normalizeAgyQuotaBuckets,
  seatIdToAccountPlatform
} from '../api';
import { AntigravityAccountPool } from './AntigravityAccountPool';
import { CustomSelect, SelectOption } from './CustomSelect';
import { SeatBrandIcon } from './Icons';
import { TierBadge } from './TierBadge';
import { maskEmail, maskIp } from '../privacy';

interface Props {
  data: OverviewResponse;
  selectedSeatId?: string;
  onSelectSeat?: (seatId: string) => void;
  privacyMode?: boolean;
  onReload: () => Promise<void>;
  onOpenSettings?: () => void;
  onToast: (msg: string) => void;
}

interface PlatformMetaSpec {
  id: AccountPlatformId;
  shortCode: string;
  name: string;
  seatId: string;
  avatarBg: string;
  credPathHint: string;
  oauthBtnLabel: string;
  supportsDeviceCode: boolean;
  supportsApiKey: boolean;
  supportsIsolatedHome: boolean;
  importHint: string;
  apiKeyDefaultBaseUrl: string;
  apiKeyPlaceholder: string;
  quotaHeadPrefix: string;
}

const PLATFORM_SPECS: PlatformMetaSpec[] = [
  {
    id: 'antigravity',
    shortCode: 'AG',
    name: 'Antigravity',
    seatId: 'agy',
    avatarBg: 'linear-gradient(135deg,#6366F1,#4F46E5)',
    credPathHint: '系统凭据管理器 / jetski-standalone-oauth-token',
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
    shortCode: 'GP',
    name: 'Codex / ChatGPT',
    seatId: 'chatgpt',
    avatarBg: 'linear-gradient(135deg,#10B981,#059669)',
    credPathHint: '~/.codex/auth.json',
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
    shortCode: 'CL',
    name: 'Claude Code',
    seatId: 'claude',
    avatarBg: 'linear-gradient(135deg,#F59E0B,#D97706)',
    credPathHint: '~/.claude/.credentials.json / settings.json',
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
    shortCode: 'GM',
    name: 'Gemini CLI',
    seatId: 'gemini-cli',
    avatarBg: 'linear-gradient(135deg,#3B82F6,#2563EB)',
    credPathHint: '~/.gemini/oauth_creds.json',
    oauthBtnLabel: '⊕ Google OAuth 授权',
    supportsDeviceCode: false,
    supportsApiKey: true,
    supportsIsolatedHome: true,
    importHint: '支持 ~/.gemini/oauth_creds.json、1// Refresh Token、AIza... Gemini API Key 或分隔凭据行',
    apiKeyDefaultBaseUrl: 'https://generativelanguage.googleapis.com',
    apiKeyPlaceholder: 'AIzaSy...',
    quotaHeadPrefix: '官方分组配额'
  }
];

const AVATAR_GRADIENTS = [
  'linear-gradient(135deg,#10B981,#059669)',
  'linear-gradient(135deg,#6C78FF,#4A56E2)',
  'linear-gradient(135deg,#F59E0B,#D97706)',
  'linear-gradient(135deg,#0EA5E9,#2563EB)',
  'linear-gradient(135deg,#8B5CF6,#6366F1)'
];

function formatRelativeSync(iso?: string | null): string | null {
  if (!iso) return null;
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return null;
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 45) return '刚刚同步';
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前同步`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前同步`;
  return `${Math.floor(diffSec / 86400)} 天前同步`;
}

function formatExpiryBadge(acct: AccountPublicDto): { text: string; tone: 'emerald' | 'indigo' | 'coral' | 'slate' } {
  if (acct.authMode === 'api_key') return { text: 'Vault 已加密', tone: 'indigo' };
  if (acct.status === 'revoked') return { text: 'Token 已失效', tone: 'coral' };
  if (acct.status === 'unverified') return { text: '待验活', tone: 'slate' };
  if (!acct.expiryTimestamp || acct.expiryTimestamp <= 0) return { text: 'RT 有效 · 自动续期', tone: 'emerald' };
  const diffMin = Math.round((acct.expiryTimestamp * 1000 - Date.now()) / 60000);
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

  const poolMap = useMemo(() => {
    const map = new Map<string, { totalCount: number; activeEmail?: string | null; accounts: AccountPublicDto[] }>();
    for (const p of data.platformPools ?? []) {
      map.set(p.platform, { totalCount: p.totalCount, activeEmail: p.activeEmail, accounts: p.accounts });
    }
    if (!map.has('antigravity')) {
      const agy = data.accountPool;
      map.set('antigravity', {
        totalCount: agy?.totalCount ?? 0,
        activeEmail: agy?.activeEmail,
        accounts: agy?.accounts ?? []
      });
    }
    return map;
  }, [data.platformPools, data.accountPool]);

  const spec = PLATFORM_SPECS.find(s => s.id === activePlatform) ?? PLATFORM_SPECS[0];
  const currentPool = poolMap.get(activePlatform) ?? { totalCount: 0, activeEmail: null, accounts: [] };
  const accounts = currentPool.accounts;
  const seat = data.seats.find(s => s.id === spec.seatId);
  const seatPort = seat?.localPort ?? 17892;

  const [launchOnSwitch, setLaunchOnSwitch] = useState(false);
  const [syncSeatNode, setSyncSeatNode] = useState(true);
  const [isolatedGeminiHome, setIsolatedGeminiHome] = useState(true);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [capturing, setCapturing] = useState(false);
  const [refreshingAll, setRefreshingAll] = useState(false);
  const [switchBanner, setSwitchBanner] = useState<{ title: string; steps: AccountSwitchStep[] } | null>(null);

  // 加密凭据按需抽屉
  const [openVaultId, setOpenVaultId] = useState<string | null>(null);
  const [vaultSecrets, setVaultSecrets] = useState<AccountSecretsDto | null>(null);
  const [loadingVault, setLoadingVault] = useState(false);
  const [revealApiKey, setRevealApiKey] = useState(false);
  const [revealPwd, setRevealPwd] = useState(false);
  const autoHideTimerRef = useRef<number | null>(null);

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
  const [akNodeId, setAkNodeId] = useState('');
  const [akSaving, setAkSaving] = useState(false);

  // 批量导入弹窗
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState('');
  const [importNodeId, setImportNodeId] = useState('');
  const [importLabelPrefix, setImportLabelPrefix] = useState('');
  const [importSkipVerify, setImportSkipVerify] = useState(false);
  const [importPreview, setImportPreview] = useState<{ total: number; validCount: number; credentialCount: number; items: AccountImportPreviewItem[] } | null>(null);
  const [importResults, setImportResults] = useState<Array<{ lineNumber: number; ok: boolean; email?: string | null; message: string }> | null>(null);
  const [importing, setImporting] = useState(false);

  // 切换平台时重置局部弹窗与抽屉状态
  useEffect(() => {
    closeVaultDrawer();
    setSwitchBanner(null);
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

  // 导入文本防抖预览
  useEffect(() => {
    if (!importOpen || activePlatform === 'antigravity') return;
    if (!importText.trim()) {
      setImportPreview(null);
      return;
    }
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.previewPlatformImport(activePlatform, importText);
        setImportPreview(res);
      } catch {
        setImportPreview(null);
      }
    }, 220);
    return () => window.clearTimeout(timer);
  }, [importOpen, importText, activePlatform]);

  // OAuth / Device Code 状态轮询
  useEffect(() => {
    if (!oauthOpen || !oauthSessionId || activePlatform === 'antigravity') return;
    const timer = window.setInterval(async () => {
      try {
        const st = await api.getPlatformOAuthStatus(activePlatform, oauthSessionId);
        if (st.message) setOauthStatusText(st.message);
        if (st.status === 'exchanging') {
          setOauthStatusTone('exchanging');
        } else if (st.status === 'completed') {
          setOauthSessionId(null);
          setOauthAuthUrl('');
          setOauthUserCode('');
          setOauthStatusTone('idle');
          setOauthOpen(false);
          await onReload();
          onToast(st.message ?? `${spec.name} 授权入库成功：${st.account?.email ?? ''}`);
        } else if (st.status === 'error') {
          setOauthStatusTone('error');
          setOauthSessionId(null);
          if (st.message) onToast(st.message);
        } else if (st.status === 'cancelled') {
          setOauthStatusTone('idle');
          setOauthSessionId(null);
        }
      } catch {}
    }, 1500);
    return () => window.clearInterval(timer);
  }, [oauthOpen, oauthSessionId, activePlatform, onReload, onToast, spec.name]);

  function handleSelectPlatform(pid: AccountPlatformId) {
    setActivePlatform(pid);
    const targetSpec = PLATFORM_SPECS.find(s => s.id === pid);
    if (targetSpec && onSelectSeat) {
      onSelectSeat(targetSpec.seatId);
    }
  }

  function closeVaultDrawer() {
    if (autoHideTimerRef.current !== null) {
      window.clearTimeout(autoHideTimerRef.current);
      autoHideTimerRef.current = null;
    }
    setOpenVaultId(null);
    setVaultSecrets(null);
    setRevealApiKey(false);
    setRevealPwd(false);
  }

  async function handleToggleVault(acct: AccountPublicDto) {
    if (openVaultId === acct.id) {
      closeVaultDrawer();
      return;
    }
    closeVaultDrawer();
    setOpenVaultId(acct.id);
    setLoadingVault(true);
    try {
      const sec = await api.queryPlatformAccountSecrets(activePlatform, acct.id);
      setVaultSecrets(sec);
      autoHideTimerRef.current = window.setTimeout(closeVaultDrawer, 30000);
    } catch (err) {
      closeVaultDrawer();
      onToast(err instanceof Error ? err.message : '读取加密凭据失败');
    } finally {
      setLoadingVault(false);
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
      onToast(`已通过「${res.nodeName}」同步 ${maskEmail(res.account.email, privacyMode)} 状态与配额`);
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? err.message : '刷新账号失败');
    } finally {
      setBusyId(null);
    }
  }

  async function handleRefreshAll() {
    if (refreshingAll || accounts.length === 0) return;
    setRefreshingAll(true);
    let okCnt = 0;
    let errCnt = 0;
    try {
      for (const a of accounts) {
        try {
          await api.refreshPlatformAccount(activePlatform, a.id);
          okCnt++;
        } catch {
          errCnt++;
        }
      }
      await onReload();
      onToast(`${spec.name} 批量检活完成：${okCnt} 个有效，${errCnt} 个异常`);
    } finally {
      setRefreshingAll(false);
    }
  }

  async function handleSwitch(acct: AccountPublicDto, opts?: { launchTerminal?: boolean; isolatedHome?: boolean }) {
    setBusyId(acct.id);
    try {
      const res = await api.switchPlatformAccount(activePlatform, acct.id, {
        syncSeatNode,
        launchTerminal: opts?.launchTerminal ?? launchOnSwitch,
        isolatedHome: opts?.isolatedHome ?? false
      });
      setSwitchBanner({
        title: `已切换 ${spec.name} 至 ${maskEmail(res.switchedEmail, privacyMode)}（出口：${res.nodeName}）`,
        steps: res.steps
      });
      await onReload();
      onToast(res.message);
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? err.message : '切号失败');
    } finally {
      setBusyId(null);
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
        mode
      });
      setOauthSessionId(res.sessionId);
      setOauthAuthUrl(res.authUrl);
      setOauthRedirectUri(res.redirectUri);
      setOauthUserCode(res.userCode ?? '');
      setOauthStatusText(res.message ?? '授权监听已就绪...');
      setOauthStatusTone('pending');
    } catch (err) {
      const msg = err instanceof Error ? err.message : '启动授权失败';
      setOauthStatusText(msg);
      setOauthStatusTone('error');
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
        boundNodeId: akNodeId || undefined
      });
      await onReload();
      setApiKeyOpen(false);
      setAkName('');
      setAkKey('');
      setAkBaseUrl('');
      setAkModel('');
      onToast(`已加密入库 ${spec.name} API Key 档案：${res.account.email}`);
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
        skipVerify: importSkipVerify
      });
      await onReload();
      if (res.failedCount === 0 && res.importedCount > 0) {
        setImportOpen(false);
        setImportText('');
        setImportPreview(null);
      } else {
        setImportResults(res.results ?? []);
      }
      onToast(`导入完成：成功 ${res.importedCount} 条，失败 ${res.failedCount} 条`);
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
      {/* 单行平台切换栏（仅展示已上线可用的真实平台） */}
      <div className="platform-switcher-bar" role="tablist" aria-label="切换多应用账号池平台">
        {PLATFORM_SPECS.map(p => {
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
              <span>{p.name}</span>
              <span className="plat-switch-cnt mono">{cnt}</span>
            </button>
          );
        })}
      </div>

      {/* Antigravity 直接复用已深度打磨的现有池组件（零回归） */}
      {activePlatform === 'antigravity' ? (
        <AntigravityAccountPool
          data={data}
          privacyMode={privacyMode}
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
                <span className="agy-kpi-val" style={{ color: 'var(--accent-indigo)' }}>
                  各号独立绑定节点直出
                </span>
              </div>
            </div>

            <div className="agy-pool-toolbar-actions">
              <button
                type="button"
                className="btn-pill btn-primary btn-sm"
                onClick={() => {
                  setOauthMode('oauth');
                  setOauthOpen(true);
                }}
              >
                {spec.oauthBtnLabel}
              </button>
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
                  className="btn-pill btn-soft btn-sm"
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
                className="btn-pill btn-soft btn-sm"
                disabled={capturing}
                onClick={() => void handleCaptureLocal()}
              >
                {capturing ? '捕获中...' : '◎ 捕获本机当前号'}
              </button>
              {accounts.length > 0 && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={refreshingAll}
                  onClick={() => void handleRefreshAll()}
                >
                  {refreshingAll ? '检活中...' : '↻ 全部检活'}
                </button>
              )}
              {onOpenSettings && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  title="前往系统设置调整账号配额自动刷新频率或 WebDAV 同步"
                  onClick={onOpenSettings}
                >
                  ⚙ 自动刷新：{refreshIntervalMin > 0 ? `${refreshIntervalMin}分钟` : '已关闭'}
                </button>
              )}
            </div>
          </div>

          {/* CLI 切号行为开关条 */}
          <div className="agy-policy-bar">
            <div className="agy-policy-toggles">
              <label className="agy-inline-switch">
                <input
                  type="checkbox"
                  checked={launchOnSwitch}
                  onChange={e => setLaunchOnSwitch(e.target.checked)}
                />
                <span>切号同时自动新开 :{seatPort} 专线终端（CLI 默认仅原子替换凭据）</span>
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
                  <span>启动终端时使用独立 GEMINI_CLI_HOME（不覆盖全局 ~/.gemini）</span>
                </label>
              )}
            </div>
          </div>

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
                    {s.ok ? '✓' : '✕'} {s.detail}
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
                支持一键捕获本机已登录凭据（<code className="mono">{spec.credPathHint}</code>）、使用官方 OAuth PKCE
                {spec.supportsDeviceCode ? ' / Device Code' : ''}
                {spec.supportsApiKey ? ' / API Key（含自定义中转 Base URL）' : ''} 添加多个账号，为每个账号绑定独立住宅出口并一键安全切换。
              </div>
              <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'center', marginTop: 6 }}>
                <button type="button" className="btn-pill btn-primary btn-sm" onClick={() => void handleCaptureLocal()}>
                  ◎ 捕获本机当前账号
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  onClick={() => {
                    setOauthMode('oauth');
                    setOauthOpen(true);
                  }}
                >
                  {spec.oauthBtnLabel}
                </button>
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
                const expBadge = formatExpiryBadge(acct);
                const isApiKey = acct.authMode === 'api_key';
                const effectiveNodeId = acct.boundNodeId || seat?.boundNodeId || '';
                const boundNode = data.nodes.find(n => n.id === effectiveNodeId);
                const sharedIpCount = boundNode?.exitIp ? (ipUsageCount.get(boundNode.exitIp) ?? 0) : 0;
                const isBusy = busyId === acct.id;
                const isVaultOpen = openVaultId === acct.id;
                const hasVault = Boolean(acct.hasApiKey || acct.hasPassword || acct.hasTotp || acct.hasRecoveryEmail);
                const initial = (acct.email?.[0] || spec.shortCode[0]).toUpperCase();
                const syncRel = formatRelativeSync(acct.quota?.fetchedAt ?? acct.lastRefreshedAt);
                const buckets = activePlatform === 'gemini-cli'
                  ? normalizeAgyQuotaBuckets(acct.quota).buckets
                  : (acct.quota?.buckets ?? []);
                const hasBlockedByWeekly = buckets.some(b => b.blockedByWeekly);
                const metaAccountId = acct.providerMeta?.chatgpt_account_id || acct.providerMeta?.org_uuid || '';

                return (
                  <div
                    key={acct.id}
                    className={`agy-account-card ${acct.isActive ? 'is-active' : ''} ${acct.status === 'revoked' ? 'is-revoked' : ''}`}
                  >
                    <div className="agy-card-head">
                      <div className="agy-card-id">
                        <div className="agy-avatar" style={{ background: AVATAR_GRADIENTS[idx % AVATAR_GRADIENTS.length] }}>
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
                            {acct.isActive && <span className="agy-pill emerald">● 当前使用中</span>}
                            <span className="agy-pill slate">
                              {acct.source === 'device_code'
                                ? 'Device Code'
                                : acct.source === 'api_key'
                                  ? 'API Key 模式'
                                  : acct.source === 'oauth'
                                    ? 'OAuth PKCE'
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
                              {acct.providerMeta?.api_base_url || spec.apiKeyDefaultBaseUrl}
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
                            <span className="mono">{metaAccountId.slice(0, 12)}</span>
                          ) : syncRel ? (
                            <span className="mono">{syncRel}</span>
                          ) : null}
                        </div>
                        <div className={`acc-quota-grid ${buckets.length === 3 ? 'cols-3' : ''}`}>
                          {buckets.slice(0, 4).map(b => {
                            const isBlocked = Boolean(b.blockedByWeekly);
                            return (
                              <div key={b.key} className={`q-cell ${isBlocked ? 'is-blocked' : ''}`}>
                                <div className="q-metric-top">
                                  <span className="q-name">{b.label}</span>
                                  <span className={`q-pct ${isBlocked ? 'neutral' : b.tone}`}>
                                    {isBlocked ? '—' : `${b.remainingPercent}%`}
                                  </span>
                                </div>
                                <div className="q-track">
                                  {!isBlocked && (
                                    <div
                                      className={`q-fill ${b.tone}`}
                                      style={{ width: `${Math.max(2, Math.min(100, b.remainingPercent))}%` }}
                                    />
                                  )}
                                </div>
                                <div className="q-sub">
                                  <span style={isBlocked ? { color: 'var(--accent-coral-text)' } : undefined}>
                                    {isBlocked ? '受 7d 上限阻断' : b.period === 'weekly' ? '周剩余' : '剩余'}
                                  </span>
                                  {!isBlocked && <span className="mono">{b.resetHint ?? '实时'}</span>}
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
                      <div style={{ flex: 1, minWidth: 0, maxWidth: 250 }}>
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

                    {/* 加密凭据抽屉（含 API Key / 密码 / 2FA） */}
                    {hasVault && isVaultOpen && (
                      <div className="acc-vault-panel">
                        {loadingVault ? (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>正在从本地加密保险库按需解密...</div>
                        ) : vaultSecrets ? (
                          <>
                            {vaultSecrets.apiKey && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">API Key</span>
                                  <span className="vault-v mono">
                                    {revealApiKey ? vaultSecrets.apiKey : `${vaultSecrets.apiKey.slice(0, 10)}••••••••${vaultSecrets.apiKey.slice(-4)}`}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  <button type="button" className="vault-tiny-btn" onClick={() => setRevealApiKey(v => !v)}>
                                    {revealApiKey ? '隐藏' : '显示'}
                                  </button>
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
                                  <span className="vault-v mono">{revealPwd ? vaultSecrets.password : '••••••••••••'}</span>
                                </div>
                                <div className="vault-actions">
                                  <button type="button" className="vault-tiny-btn" onClick={() => setRevealPwd(v => !v)}>
                                    {revealPwd ? '隐藏' : '显示'}
                                  </button>
                                  <button type="button" className="vault-tiny-btn" onClick={() => void copyText(vaultSecrets.password, '账号密码')}>
                                    复制
                                  </button>
                                </div>
                              </div>
                            )}
                            {vaultSecrets.totpCode && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">2FA 动态码</span>
                                  <span className="vault-v mono" style={{ color: 'var(--accent-emerald-text)', fontWeight: 700 }}>
                                    {vaultSecrets.totpCode}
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
                        ) : null}
                      </div>
                    )}

                    <div className="agy-card-footer">
                      {acct.isActive ? (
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
                              ? `▶ 独立目录启动 (:${seatPort})`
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
                        {!acct.isActive && (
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
                            切号+开终端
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
                        : `${spec.name} OAuth 2.0 PKCE 授权`}
                    </div>
                    <div className="agy-modal-sub">
                      {oauthMode === 'device_code'
                        ? '无需占用本地 1455 端口，轮询与换码强制经由选定独立出口直出。'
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
                    placeholder="例如：主力 Plus 美区 / 团队工作空间"
                    value={oauthLabel}
                    onChange={e => setOauthLabel(e.target.value)}
                  />
                </div>

                {oauthMode === 'device_code' && oauthUserCode && (
                  <div className="device-code-banner">
                    <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>请在浏览器验证页输入以下 8 位一次性设备码</span>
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
                      onClick={() => {
                        if (oauthMode === 'device_code' && oauthUserCode) {
                          void copyText(oauthUserCode, '8 位设备码');
                        }
                        void handleStartOAuth(oauthMode, true);
                      }}
                    >
                      {oauthMode === 'device_code'
                        ? (oauthUserCode ? '↗ 重新获取并打开验证页' : '↗ 获取设备码并打开 OpenAI 验证页')
                        : '↗ 启动监听并打开浏览器授权'}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm"
                      disabled={oauthBusy}
                      onClick={() => {
                        if (oauthMode === 'device_code' && oauthUserCode) {
                          void copyText(oauthUserCode, '8 位设备码');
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

                  {oauthRedirectUri && oauthMode === 'oauth' && (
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

                  {oauthSessionId && oauthMode === 'oauth' && (
                    <div className="agy-field" style={{ marginTop: 4 }}>
                      <label className="agy-field-label">外置 / 指纹浏览器兜底：粘贴回调 URL 或授权码</label>
                      <div style={{ display: 'flex', gap: 6 }}>
                        <input
                          type="text"
                          className="nordic-input mono"
                          style={{ flex: 1, fontSize: 11.5 }}
                          placeholder="http://localhost:.../callback?state=...&code=..."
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
                {activePlatform === 'claude' && (
                  <div className="agy-field">
                    <label className="agy-field-label">默认模型覆盖 ANTHROPIC_MODEL（可选）</label>
                    <input
                      type="text"
                      className="nordic-input mono"
                      placeholder="例如：claude-sonnet-4-5"
                      value={akModel}
                      onChange={e => setAkModel(e.target.value)}
                    />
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
            <div className="agy-modal-backdrop" onClick={() => setImportOpen(false)}>
              <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
                <div className="agy-modal-head">
                  <div>
                    <div className="agy-modal-title">导入 {spec.name} 账号凭据 / JSON</div>
                    <div className="agy-modal-sub">{spec.importHint}</div>
                  </div>
                  <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setImportOpen(false)}>
                    关闭
                  </button>
                </div>
                <div className="agy-field">
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                    <label className="agy-field-label">粘贴导入内容</label>
                    {importPreview && (
                      <span className="agy-pill emerald">
                        识别 {importPreview.validCount}/{importPreview.total} 条有效
                      </span>
                    )}
                  </div>
                  <textarea
                    className="nordic-textarea mono"
                    rows={5}
                    placeholder={spec.importHint}
                    value={importText}
                    onChange={e => setImportText(e.target.value)}
                  />
                </div>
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
                        #{r.lineNumber} {r.email ?? ''}：{r.message}
                      </div>
                    ))}
                  </div>
                )}
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8 }}>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setImportOpen(false)}>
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
        </div>
      )}
    </div>
  );
};
