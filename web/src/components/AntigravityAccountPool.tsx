import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccountImportPreviewResponse,
  AccountPublicDto,
  AccountSecretsDto,
  AccountSwitchStep,
  OverviewResponse,
  api,
  formatCompactTokens,
  formatQuotaBucketResetLabel,
  normalizeAgyQuotaBuckets
} from '../api';
import { AccountExportModal } from './AccountExportModal';
import { CustomSelect, SelectOption } from './CustomSelect';
import { TierBadge } from './TierBadge';
import { maskEmail, maskIp, maskSensitiveText } from '../privacy';

export interface AgyVerifyFocusTarget {
  accountId?: string;
  openVault?: boolean;
  filterVerify?: boolean;
  seq: number;
}

interface Props {
  data: OverviewResponse;
  privacyMode?: boolean;
  selectedAccountIds?: Set<string>;
  onChangeSelectedAccountIds?: React.Dispatch<React.SetStateAction<Set<string>>>;
  onOpenExport?: (opts?: { singleAccountId?: string }) => void;
  focusVerifyTarget?: AgyVerifyFocusTarget | null;
  onReload: () => Promise<void>;
  onOpenSettings?: () => void;
  onToast: (msg: string) => void;
}

const AVATAR_GRADIENTS = [
  'linear-gradient(135deg,#10B981,#059669)',
  'linear-gradient(135deg,#6C78FF,#4A56E2)',
  'linear-gradient(135deg,#0EA5E9,#2563EB)',
  'linear-gradient(135deg,#8B5CF6,#6366F1)',
  'linear-gradient(135deg,#F59E0B,#D97706)'
];

function formatTotpDisplay(code?: string | null): string {
  if (!code || code.length !== 6) return code ?? '—';
  return `${code.slice(0, 3)} ${code.slice(3)}`;
}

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

function formatExpiryLabel(
  expiryTimestamp: number,
  status: string,
  nowMs: number
): { text: string; tone: 'emerald' | 'amber' | 'coral' | 'slate' } {
  if (status === 'verify_required') return { text: '需完成验证', tone: 'amber' };
  if (status === 'region_blocked') return { text: '节点地区受限', tone: 'amber' };
  if (status === 'banned') return { text: '账号已封禁', tone: 'coral' };
  if (status === 'revoked') return { text: 'RT 已失效', tone: 'coral' };
  if (status === 'unverified') return { text: '待验活', tone: 'slate' };
  if (!expiryTimestamp || expiryTimestamp <= 0) return { text: 'RT 有效', tone: 'emerald' };
  const diffMin = Math.round((expiryTimestamp * 1000 - nowMs) / 60000);
  if (diffMin > 5) return { text: `Token 有效 · ${diffMin}m`, tone: 'emerald' };
  return { text: 'RT 有效 · 切号自动续期', tone: 'emerald' };
}

export const AntigravityAccountPool: React.FC<Props> = ({
  data,
  privacyMode = false,
  selectedAccountIds: controlledSelectedIds,
  onChangeSelectedAccountIds,
  onOpenExport,
  focusVerifyTarget,
  onReload,
  onOpenSettings,
  onToast
}) => {
  const accounts = data.accountPool?.accounts ?? [];
  const totalAllPlatformAccounts = useMemo(() => {
    const ids = new Set<string>();
    for (const a of data.accountPool?.accounts ?? []) ids.add(a.id);
    for (const p of data.platformPools ?? []) {
      for (const a of p.accounts ?? []) ids.add(a.id);
    }
    return ids.size;
  }, [data.accountPool, data.platformPools]);

  // 多选复选框状态（优先受父层 MultiPlatformAccountPool 跨平台托管，独立挂载时自带回退状态）
  const [localSelectedIds, setLocalSelectedIds] = useState<Set<string>>(new Set());
  const selectedIds = controlledSelectedIds ?? localSelectedIds;
  const setSelectedIds = onChangeSelectedAccountIds ?? setLocalSelectedIds;
  const lastClickedIdxRef = useRef<number | null>(null);
  const shiftKeyDownRef = useRef(false);
  const selectAllRef = useRef<HTMLInputElement | null>(null);

  // 独立挂载时的本地导出弹窗状态
  const [localExportOpen, setLocalExportOpen] = useState(false);
  const [localExportSingleId, setLocalExportSingleId] = useState<string | null>(null);
  const localExportInitialIds = useMemo(
    () => (localExportSingleId ? [localExportSingleId] : Array.from(selectedIds)),
    [localExportSingleId, selectedIds]
  );

  function triggerExport(opts?: { singleAccountId?: string }) {
    if (onOpenExport) {
      onOpenExport(opts);
    } else {
      setLocalExportSingleId(opts?.singleAccountId ?? null);
      setLocalExportOpen(true);
    }
  }
  const activeAcctObj = accounts.find(a => a.isActive) ?? null;
  const activeEmailTop = data.accountPool?.activeEmail ?? activeAcctObj?.email ?? null;
  const agySeat = data.seats.find(s => s.id === 'agy');
  const agyPort = agySeat?.localPort ?? 17893;
  const agyQuotaTelemetry = data.quotaSummary?.activeAgents?.find(a => a.seatId === 'agy');

  const tierDistribution = useMemo(() => {
    const counts = new Map<string, number>();
    for (const a of accounts) {
      const t = (a.planTier || a.quota?.planTier || '').trim().toUpperCase();
      if (!t) continue;
      counts.set(t, (counts.get(t) ?? 0) + 1);
    }
    return Array.from(counts.entries());
  }, [accounts]);

  const [autoRestart, setAutoRestart] = useState(true);
  const [resetUsageAnchor, setResetUsageAnchor] = useState(false);
  const [searchText, setSearchText] = useState('');
  const [statusFilter, setStatusFilter] = useState<'all' | 'valid' | 'verify' | 'revoked'>('all');

  const [busyId, setBusyId] = useState<string | null>(null);
  const [clockNowMs, setClockNowMs] = useState<number>(() => Date.now());
  const [verifyingIds, setVerifyingIds] = useState<Set<string>>(new Set());

  // 每 30 秒推动一次本地相对时钟，使已启动倒计时与「X 分钟前同步」实时顺滑推进（零网络请求）
  useEffect(() => {
    const timer = window.setInterval(() => setClockNowMs(Date.now()), 30000);
    return () => window.clearInterval(timer);
  }, []);
  const [vaultHideSeconds, setVaultHideSeconds] = useState<number>(30);
  const [capturingLocal, setCapturingLocal] = useState(false);
  const [refreshingAll, setRefreshingAll] = useState(false);
  const [switchBanner, setSwitchBanner] = useState<{ title: string; steps: AccountSwitchStep[] } | null>(null);
  const handledFocusSeqRef = useRef<number>(0);

  // 折叠加密凭据抽屉状态（单次按需解密 + 30 秒自动收起 + TOTP 实时倒计时）
  const [openVaultId, setOpenVaultId] = useState<string | null>(null);
  const [vaultSecrets, setVaultSecrets] = useState<AccountSecretsDto | null>(null);
  const [loadingVault, setLoadingVault] = useState(false);
  const [revealPassword, setRevealPassword] = useState(false);
  const [revealTotpSecret, setRevealTotpSecret] = useState(false);
  const [totpRemain, setTotpRemain] = useState<number>(0);
  const autoHideTimerRef = useRef<number | null>(null);

  // 弹窗 1：Google OAuth 2.0 授权
  const [oauthOpen, setOauthOpen] = useState(false);
  const [oauthNodeId, setOauthNodeId] = useState<string>(agySeat?.boundNodeId ?? '');
  const [oauthLabel, setOauthLabel] = useState('');
  const [oauthSessionId, setOauthSessionId] = useState<string | null>(null);
  const [oauthAuthUrl, setOauthAuthUrl] = useState<string>('');
  const [oauthRedirectUri, setOauthRedirectUri] = useState<string>('');
  const [oauthStatusText, setOauthStatusText] = useState<string>('');
  const [oauthStatusTone, setOauthStatusTone] = useState<'idle' | 'pending' | 'exchanging' | 'error'>('idle');
  const [oauthManualInput, setOauthManualInput] = useState('');
  const [oauthBusy, setOauthBusy] = useState(false);

  // 弹窗 2：批量 / 单条导入 RT + 密码 + 辅邮 + 2FA + .aphbak 解密
  const [rtOpen, setRtOpen] = useState(false);
  const [rtText, setRtText] = useState('');
  const [rtPassphrase, setRtPassphrase] = useState('');
  const [rtNodeId, setRtNodeId] = useState<string>(agySeat?.boundNodeId ?? '');
  const [rtLabelPrefix, setRtLabelPrefix] = useState('');
  const [rtSkipVerify, setRtSkipVerify] = useState(false);
  const [rtPreview, setRtPreview] = useState<AccountImportPreviewResponse | null>(null);
  const [rtImportResults, setRtImportResults] = useState<Array<{
    lineNumber: number;
    platform?: string;
    ok: boolean;
    email?: string | null;
    message: string;
  }> | null>(null);
  const [rtImporting, setRtImporting] = useState(false);
  const rtFileInputRef = useRef<HTMLInputElement | null>(null);

  // 弹窗 3：编辑单账号备注与密码 / 辅邮 / 2FA 凭据
  const [editAccount, setEditAccount] = useState<AccountPublicDto | null>(null);
  const [editLabel, setEditLabel] = useState('');
  const [editPlanTier, setEditPlanTier] = useState('');
  const [editPassword, setEditPassword] = useState('');
  const [editClearPassword, setEditClearPassword] = useState(false);
  const [editRecovery, setEditRecovery] = useState('');
  const [editClearRecovery, setEditClearRecovery] = useState(false);
  const [editTotp, setEditTotp] = useState('');
  const [editClearTotp, setEditClearTotp] = useState(false);
  const [savingEdit, setSavingEdit] = useState(false);

  // 节点选项（专属出口选择器）
  const nodeOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      { value: '', label: '跟随 Antigravity 席位默认' }
    ];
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
  }, [data.nodes, privacyMode]);

  // 检测多账号共享同一出口 IP 的风控撞车预警
  const ipUsageCount = useMemo(() => {
    const counts = new Map<string, number>();
    const nodeMap = new Map(data.nodes.map(n => [n.id, n]));
    for (const a of accounts) {
      const nid = a.boundNodeId || agySeat?.boundNodeId || '';
      const ip = nodeMap.get(nid)?.exitIp;
      if (ip && ip !== '待检测' && ip !== '物理网卡直出') {
        counts.set(ip, (counts.get(ip) ?? 0) + 1);
      }
    }
    return counts;
  }, [accounts, data.nodes, agySeat?.boundNodeId]);

  const verifyPendingCount = useMemo(
    () => accounts.filter(a => a.status === 'verify_required' || a.status === 'region_blocked').length,
    [accounts]
  );

  const filteredAccounts = useMemo(() => {
    const kw = searchText.trim().toLowerCase();
    return accounts.filter(a => {
      if (
        statusFilter === 'valid' &&
        (a.status === 'revoked' || a.status === 'banned' || a.status === 'verify_required' || a.status === 'region_blocked')
      ) {
        return false;
      }
      if (statusFilter === 'verify' && a.status !== 'verify_required' && a.status !== 'region_blocked') {
        return false;
      }
      if (statusFilter === 'revoked' && a.status !== 'revoked' && a.status !== 'banned') {
        return false;
      }
      if (!kw) return true;
      return `${a.email} ${a.label ?? ''} ${a.displayName ?? ''}`.toLowerCase().includes(kw);
    });
  }, [accounts, searchText, statusFilter]);

  const visibleSelectedCount = useMemo(
    () => filteredAccounts.filter(a => selectedIds.has(a.id)).length,
    [filteredAccounts, selectedIds]
  );
  const allVisibleSelected = filteredAccounts.length > 0 && visibleSelectedCount === filteredAccounts.length;
  const someVisibleSelected = visibleSelectedCount > 0 && visibleSelectedCount < filteredAccounts.length;

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected]);

  function handleToggleSelectCard(acctId: string, idx: number, checked: boolean) {
    const shiftKey = shiftKeyDownRef.current;
    shiftKeyDownRef.current = false;
    setSelectedIds(prev => {
      const next = new Set(prev);
      if (shiftKey && lastClickedIdxRef.current !== null && lastClickedIdxRef.current < filteredAccounts.length) {
        const start = Math.min(lastClickedIdxRef.current, idx);
        const end = Math.max(lastClickedIdxRef.current, idx);
        for (let i = start; i <= end; i++) {
          const id = filteredAccounts[i]?.id;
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

  function closeRtModal() {
    setRtOpen(false);
    setRtPassphrase('');
  }

  function handleToggleSelectAllVisible() {
    setSelectedIds(prev => {
      const next = new Set(prev);
      if (allVisibleSelected) {
        for (const a of filteredAccounts) next.delete(a.id);
      } else {
        for (const a of filteredAccounts) next.add(a.id);
      }
      return next;
    });
  }

  function handleSelectOnlyValidVisible() {
    setSelectedIds(prev => {
      const next = new Set(prev);
      for (const a of filteredAccounts) {
        if (
          a.status !== 'revoked' &&
          a.status !== 'banned' &&
          a.status !== 'verify_required' &&
          a.status !== 'region_blocked'
        ) {
          next.add(a.id);
        } else {
          next.delete(a.id);
        }
      }
      return next;
    });
  }

  function handleClearSelection() {
    setSelectedIds(new Set());
    lastClickedIdxRef.current = null;
  }

  function handleReadRtImportFile(e: React.ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const content = typeof reader.result === 'string' ? reader.result : '';
      if (content) {
        setRtText(content);
        setRtImportResults(null);
        onToast(`已载入文件：${file.name}`);
      }
    };
    reader.readAsText(file, 'utf-8');
    e.target.value = '';
  }

  // 实时预览 RT / 密码 / 2FA / .aphbak 导入文本（防抖 220ms）
  useEffect(() => {
    if (!rtOpen) return;
    if (!rtText.trim()) {
      setRtPreview(null);
      return;
    }
    let alive = true;
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.previewAgyImport(rtText, rtPassphrase || undefined);
        if (alive) setRtPreview(res);
      } catch {
        if (alive) setRtPreview(null);
      }
    }, 220);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [rtOpen, rtText, rtPassphrase]);

  // 展开凭据抽屉时的 1s TOTP 倒计时（归零自动静默续刷验证码）
  const vaultReqSeqRef = useRef(0);
  const openVaultIdRef = useRef<string | null>(null);

  useEffect(() => {
    openVaultIdRef.current = openVaultId;
  }, [openVaultId]);

  useEffect(() => {
    return () => {
      if (autoHideTimerRef.current !== null) {
        window.clearTimeout(autoHideTimerRef.current);
        autoHideTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!openVaultId || !vaultSecrets?.totpCode) return;
    const targetId = openVaultId;
    const timer = window.setInterval(() => {
      setTotpRemain(prev => {
        if (prev <= 1) {
          const seq = ++vaultReqSeqRef.current;
          void api.queryAgyAccountSecrets(targetId).then(fresh => {
            if (vaultReqSeqRef.current !== seq || openVaultIdRef.current !== targetId) return;
            setVaultSecrets(fresh);
            setTotpRemain(fresh.totpRemainingSec ?? 30);
          }).catch(() => {});
          return 30;
        }
        return prev - 1;
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [openVaultId, vaultSecrets?.totpCode]);

  // OAuth 轮询状态
  useEffect(() => {
    if (!oauthOpen || !oauthSessionId) return;
    let inFlight = false;
    let settled = false;
    const timer = window.setInterval(async () => {
      if (inFlight || settled) return;
      inFlight = true;
      try {
        const st = await api.getAgyOAuthStatus(oauthSessionId);
        if (settled) return;
        if (st.message) setOauthStatusText(maskSensitiveText(st.message, privacyMode));
        if (st.status === 'exchanging') {
          setOauthStatusTone('exchanging');
        } else if (st.status === 'completed') {
          settled = true;
          setOauthSessionId(null);
          setOauthAuthUrl('');
          setOauthRedirectUri('');
          setOauthStatusTone('idle');
          setOauthOpen(false);
          await onReload();
          onToast(maskSensitiveText(st.message ?? `Google OAuth 授权入库成功：${st.account?.email ?? ''}`, privacyMode));
        } else if (st.status === 'error') {
          settled = true;
          setOauthStatusTone('error');
          setOauthSessionId(null);
          if (st.message) onToast(maskSensitiveText(st.message, privacyMode));
        } else if (st.status === 'cancelled') {
          settled = true;
          setOauthStatusTone('idle');
          setOauthSessionId(null);
        }
      } catch {
        // 忽略瞬态轮询失败
      } finally {
        inFlight = false;
      }
    }, 1200);
    return () => {
      settled = true;
      window.clearInterval(timer);
    };
  }, [oauthOpen, oauthSessionId, onReload, onToast, privacyMode]);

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
    setRevealPassword(false);
    setRevealTotpSecret(false);
    setTotpRemain(0);
    setVaultHideSeconds(30);
  }

  async function openVaultDrawerForAccount(acct: AccountPublicDto, autoHideSec = 30) {
    closeVaultDrawer();
    const seq = ++vaultReqSeqRef.current;
    openVaultIdRef.current = acct.id;
    setOpenVaultId(acct.id);
    setVaultHideSeconds(autoHideSec);
    setLoadingVault(true);
    try {
      const secrets = await api.queryAgyAccountSecrets(acct.id);
      if (vaultReqSeqRef.current !== seq || openVaultIdRef.current !== acct.id) return;
      setVaultSecrets(secrets);
      setTotpRemain(secrets.totpRemainingSec ?? 0);
      autoHideTimerRef.current = window.setTimeout(() => {
        closeVaultDrawer();
      }, autoHideSec * 1000);
    } catch (err) {
      if (vaultReqSeqRef.current !== seq) return;
      closeVaultDrawer();
      onToast(err instanceof Error ? err.message : '读取加密凭据失败');
    } finally {
      if (vaultReqSeqRef.current === seq) {
        setLoadingVault(false);
      }
    }
  }

  async function handleToggleVault(acct: AccountPublicDto) {
    if (openVaultId === acct.id) {
      closeVaultDrawer();
      return;
    }
    await openVaultDrawerForAccount(acct, 30);
  }

  // 当正在隔离过验的账号被后台自动检测恢复为 valid 时，自动清除进行中标记并收起验证护航凭据抽屉
  useEffect(() => {
    setVerifyingIds(prev => {
      if (prev.size === 0) return prev;
      let mutated = false;
      const next = new Set(prev);
      for (const id of prev) {
        const cur = accounts.find(a => a.id === id);
        if (!cur || cur.status === 'valid') {
          next.delete(id);
          mutated = true;
        }
      }
      return mutated ? next : prev;
    });
    if (openVaultId && vaultHideSeconds > 30) {
      const cur = accounts.find(a => a.id === openVaultId);
      if (cur && cur.status === 'valid') {
        closeVaultDrawer();
      }
    }
  }, [accounts, openVaultId, vaultHideSeconds]);

  // 接收跨页面顶部预警横幅的定位指令：切换筛选并自动展开目标账号的加密凭据抽屉（180s 护航）
  useEffect(() => {
    if (!focusVerifyTarget || focusVerifyTarget.seq === handledFocusSeqRef.current) return;
    handledFocusSeqRef.current = focusVerifyTarget.seq;
    if (focusVerifyTarget.filterVerify) {
      setStatusFilter('verify');
      setSearchText('');
    } else if (focusVerifyTarget.accountId) {
      setStatusFilter('all');
      setSearchText('');
    }
    if (focusVerifyTarget.accountId) {
      const target = accounts.find(a => a.id === focusVerifyTarget.accountId);
      if (target) {
        const hasTargetVault = target.hasPassword || target.hasTotp || target.hasRecoveryEmail;
        if (focusVerifyTarget.openVault && hasTargetVault) {
          void openVaultDrawerForAccount(target, 180);
        }
        window.setTimeout(() => {
          document
            .getElementById(`agy-card-${target.id}`)
            ?.scrollIntoView({ behavior: 'smooth', block: 'center' });
        }, 80);
      }
    }
  }, [focusVerifyTarget, accounts]);

  async function handleLaunchVerifyBrowser(acct: AccountPublicDto, mode: 'verify' | 'reauth' = 'verify') {
    setBusyId(acct.id);
    try {
      const res = await api.launchAgyVerifyBrowser(acct.id, { mode });
      setVerifyingIds(prev => {
        const next = new Set(prev);
        next.add(acct.id);
        return next;
      });
      const hasTargetVault = acct.hasPassword || acct.hasTotp || acct.hasRecoveryEmail;
      if (hasTargetVault) {
        await openVaultDrawerForAccount(acct, 180);
      }
      onToast(maskSensitiveText(res.message, privacyMode));
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '拉起专线隔离验证浏览器失败');
    } finally {
      setBusyId(null);
    }
  }

  async function copySecret(text: string | null | undefined, label: string) {
    if (!text) return;
    await navigator.clipboard?.writeText(text);
    onToast(`已复制${label}`);
  }

  async function handleCaptureLocal() {
    if (capturingLocal) return;
    setCapturingLocal(true);
    try {
      const res = await api.importLocalAgyAccount();
      await onReload();
      onToast(`已捕获本机当前账号 (${maskEmail(res.account.email, privacyMode)}) 并加密入库`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '捕获本机账号失败');
    } finally {
      setCapturingLocal(false);
    }
  }

  async function handleRefreshOne(acct: AccountPublicDto) {
    setBusyId(acct.id);
    try {
      const res = await api.refreshAgyAccount(acct.id);
      await onReload();
      onToast(`已通过「${res.nodeName}」检活 ${maskEmail(res.account.email, privacyMode)}`);
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? err.message : '账号刷新检活失败');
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
          await api.refreshAgyAccount(a.id);
          okCnt++;
        } catch {
          errCnt++;
        }
      }
      await onReload();
      onToast(`批量检活完成：${okCnt} 个有效，${errCnt} 个异常`);
    } finally {
      setRefreshingAll(false);
    }
  }

  async function handleSwitch(acct: AccountPublicDto, restartOverride?: boolean) {
    let forceSwitch = false;
    if (acct.status === 'verify_required' || acct.status === 'region_blocked') {
      const tip =
        acct.status === 'region_blocked'
          ? `账号 ${maskEmail(acct.email, privacyMode)} 当前绑定出口地区不受 Google Cloud Code 支持，直接切入可能导致 IDE 对话报错。\n建议先更换美/日/新等支持地区节点，是否仍要强制切号？`
          : `账号 ${maskEmail(acct.email, privacyMode)} 尚未完成 Google 安全验证，直接切入可能导致 IDE 无法对话。\n建议先点击「🛡 专线隔离验证」，是否仍要强制切号？`;
      if (!window.confirm(tip)) {
        return;
      }
      forceSwitch = true;
    }
    const willRestart = restartOverride ?? autoRestart;
    setBusyId(acct.id);
    try {
      const res = await api.switchAgyAccount(acct.id, {
        autoRestart: willRestart,
        resetUsageAnchor,
        syncSeatNode: true,
        forceSwitch
      });
      setSwitchBanner({
        title: `已切换至 ${maskEmail(res.switchedEmail, privacyMode)}（出口：${res.nodeName}）`,
        steps: res.steps
      });
      await onReload();
      onToast(res.message);
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '切号失败');
    } finally {
      setBusyId(null);
    }
  }

  async function handleUpdateBoundNode(acct: AccountPublicDto, nodeId: string) {
    setBusyId(acct.id);
    try {
      await api.updateAgyAccount(acct.id, nodeId ? { boundNodeId: nodeId } : { clearBoundNode: true });
      const needsAutoRecheck = acct.status === 'region_blocked' || acct.status === 'verify_required';
      if (needsAutoRecheck) {
        onToast('已切换专属出口线路，正在自动复检账号状态...');
        try {
          const refreshed = await api.refreshAgyAccount(acct.id);
          await onReload();
          if (refreshed.account.status === 'valid') {
            onToast(`🎉 切换至「${refreshed.nodeName}」后复检通过，账号已自动恢复正常！`);
          } else {
            onToast(`已通过「${refreshed.nodeName}」完成复检（当前状态：${refreshed.account.status}）`);
          }
          return;
        } catch {
          // 忽略自动复检瞬时错误，回退正常重载
        }
      }
      await onReload();
      onToast(nodeId ? '已更新账号专属出口线路' : '已改为跟随 Antigravity 席位默认线路');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新绑定线路失败');
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(acct: AccountPublicDto) {
    if (!window.confirm(`确定从账号池移除 ${maskEmail(acct.email, privacyMode)} 吗？（不影响本机当前已登录凭据）`)) {
      return;
    }
    setBusyId(acct.id);
    try {
      await api.deleteAgyAccount(acct.id);
      if (openVaultId === acct.id) closeVaultDrawer();
      await onReload();
      onToast('已从账号池移除该账号');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '删除账号失败');
    } finally {
      setBusyId(null);
    }
  }

  async function handleStartOAuth(openBrowser: boolean) {
    setOauthBusy(true);
    setOauthStatusTone('pending');
    try {
      const res = await api.startAgyOAuth({
        boundNodeId: oauthNodeId || undefined,
        label: oauthLabel.trim() || undefined,
        openBrowser
      });
      setOauthSessionId(res.sessionId);
      setOauthAuthUrl(res.authUrl);
      setOauthRedirectUri(res.redirectUri);
      setOauthStatusText(
        res.message ??
          (openBrowser
            ? '已唤起默认浏览器，等待 Google 回调中（10 分钟内有效）...'
            : '本地一次性环回监听已就绪，请打开或复制授权链接')
      );
      setOauthStatusTone('pending');
    } catch (err) {
      const msg = err instanceof Error ? err.message : '启动 OAuth 授权失败';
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
        await api.cancelAgyOAuth(oauthSessionId);
      } catch {}
    }
    setOauthSessionId(null);
    setOauthAuthUrl('');
    setOauthRedirectUri('');
    setOauthStatusText('');
    setOauthStatusTone('idle');
    setOauthManualInput('');
    setOauthOpen(false);
  }

  async function handleSubmitManualOAuth() {
    if (!oauthSessionId || !oauthManualInput.trim()) return;
    setOauthBusy(true);
    setOauthStatusTone('exchanging');
    try {
      const res = await api.submitAgyOAuthManual(oauthSessionId, oauthManualInput.trim());
      setOauthSessionId(null);
      setOauthAuthUrl('');
      setOauthRedirectUri('');
      setOauthManualInput('');
      setOauthStatusTone('idle');
      setOauthOpen(false);
      await onReload();
      onToast(`OAuth 授权入库成功：${maskEmail(res.account.email, privacyMode)}`);
    } catch (err) {
      const msg = err instanceof Error ? err.message : '手动提交授权回调失败';
      setOauthStatusText(msg);
      setOauthStatusTone('error');
      onToast(msg);
    } finally {
      setOauthBusy(false);
    }
  }

  async function handleSubmitImportRt() {
    if (!rtText.trim() || rtImporting) return;
    setRtImporting(true);
    setRtImportResults(null);
    try {
      const res = await api.importAgyRt({
        rawText: rtText,
        boundNodeId: rtNodeId || undefined,
        labelPrefix: rtLabelPrefix.trim() || undefined,
        skipVerify: rtSkipVerify,
        passphrase: rtPassphrase || undefined
      });
      await onReload();
      if (res.failedCount === 0 && res.importedCount > 0) {
        setRtOpen(false);
        setRtText('');
        setRtPassphrase('');
        setRtPreview(null);
        setRtImportResults(null);
      } else {
        setRtImportResults(res.results ?? []);
      }
      const firstErr = (res.results ?? []).find(r => !r.ok)?.message;
      const platHint = res.crossPlatform && (res.importedPlatforms?.length ?? 0) > 1
        ? `（跨 ${res.importedPlatforms!.length} 个平台自动还原）`
        : '';
      onToast(
        firstErr
          ? `导入完成：成功 ${res.importedCount} 条，失败 ${res.failedCount} 条（${firstErr}）`
          : `导入完成：成功 ${res.importedCount} 条，失败 ${res.failedCount} 条${platHint}`
      );
    } catch (err) {
      onToast(err instanceof Error ? err.message : '导入失败');
    } finally {
      setRtImporting(false);
    }
  }

  function openEditModal(acct: AccountPublicDto) {
    setEditAccount(acct);
    setEditLabel(acct.label ?? '');
    setEditPlanTier(acct.planTier ?? '');
    setEditPassword('');
    setEditClearPassword(false);
    setEditRecovery('');
    setEditClearRecovery(false);
    setEditTotp('');
    setEditClearTotp(false);
  }

  async function handleSaveEdit(e: React.FormEvent) {
    e.preventDefault();
    if (!editAccount || savingEdit) return;
    setSavingEdit(true);
    try {
      await api.updateAgyAccount(editAccount.id, {
        label: editLabel,
        planTier: editPlanTier || undefined,
        clearPlanTier: !editPlanTier ? true : undefined,
        accountPassword: editPassword ? editPassword : undefined,
        clearPassword: editClearPassword || undefined,
        recoveryEmail: editRecovery ? editRecovery : undefined,
        clearRecoveryEmail: editClearRecovery || undefined,
        totpSecret: editTotp ? editTotp : undefined,
        clearTotp: editClearTotp || undefined
      });
      if (openVaultId === editAccount.id) closeVaultDrawer();
      setEditAccount(null);
      await onReload();
      onToast('已加密更新账号备注与凭据档案');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '保存账号信息失败');
    } finally {
      setSavingEdit(false);
    }
  }

  return (
    <div className="agy-pool-root">
      {/* 顶部操作与切号策略条 */}
      <div className="agy-pool-summary">
        <div className="agy-pool-kpis">
          <div className="agy-kpi">
            <span className="agy-kpi-label">当前本机激活账号</span>
            <span className="agy-kpi-val">
              <span className="dot-live" />
              <span>{activeEmailTop ? maskEmail(activeEmailTop, privacyMode) : '未检测到或未入库'}</span>
              <TierBadge tier={activeAcctObj?.planTier} provider="antigravity" size="sm" />
            </span>
          </div>
          {tierDistribution.length > 0 ? (
            <div className="agy-kpi">
              <span className="agy-kpi-label">账号池订阅分布</span>
              <span className="agy-kpi-val" style={{ gap: 5, flexWrap: 'wrap' }}>
                {tierDistribution.map(([tier, cnt]) => (
                  <span key={tier} style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                    <TierBadge tier={tier} provider="antigravity" size="sm" />
                    <span className="mono" style={{ fontSize: 11, color: 'var(--text-secondary)' }}>×{cnt}</span>
                  </span>
                ))}
              </span>
            </div>
          ) : (
            <div className="agy-kpi">
              <span className="agy-kpi-label">凭证保险库</span>
              <span className="agy-kpi-val" style={{ color: 'var(--accent-emerald-text)' }}>
                DPAPI / AES 密文托管 · {accounts.length} 个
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
          <button type="button" className="btn-pill btn-primary btn-sm" onClick={() => setOauthOpen(true)}>
            ⊕ OAuth 授权
          </button>
          <button type="button" className="btn-pill btn-emerald-soft btn-sm" onClick={() => setRtOpen(true)}>
            ⇣ 导入 RT / 密码 / 2FA
          </button>
          <button
            type="button"
            className={`btn-pill ${selectedIds.size > 0 ? 'btn-primary' : 'btn-soft'} btn-sm`}
            disabled={totalAllPlatformAccounts === 0}
            title="导出已勾选账号、当前平台或全部 20 平台加密备份"
            onClick={() => triggerExport()}
          >
            {selectedIds.size > 0 ? `⇡ 导出已选 (${selectedIds.size})` : '⇡ 导出账号'}
          </button>
          <button
            type="button"
            className="btn-pill btn-soft btn-sm"
            disabled={capturingLocal}
            onClick={handleCaptureLocal}
          >
            {capturingLocal ? '捕获中...' : '◎ 捕获本机当前号'}
          </button>
          <button
            type="button"
            className="btn-pill btn-soft btn-sm"
            disabled={refreshingAll || accounts.length === 0}
            onClick={handleRefreshAll}
          >
            {refreshingAll ? '检活中...' : '↻ 全部检活'}
          </button>
          {onOpenSettings && (() => {
            const activeMins = data.preferences?.accountQuotaRefreshMinutes ?? 5;
            const smartRealtime = data.preferences?.accountQuotaSmartRealtime !== false && activeMins > 0;
            const refreshAll = Boolean(data.preferences?.accountQuotaRefreshAll);
            const inactiveMins = data.preferences?.inactiveAccountQuotaRefreshMinutes ?? 0;
            const fmtShort = (m: number) => (m >= 1440 && m % 1440 === 0 ? `${m / 1440}天` : m >= 60 && m % 60 === 0 ? `${m / 60}h` : `${m}m`);
            const activeShort = smartRealtime ? '智能实时' : (activeMins > 0 ? `${activeMins}m` : '关');
            const activeFull = smartRealtime ? `智能准实时(空闲${activeMins}m)` : (activeMins > 0 ? `每 ${activeMins} 分钟` : '已关闭');
            const label = refreshAll
              ? (activeMins > 0 ? `${smartRealtime ? '智能实时' : `${activeMins}分钟`}(全部)` : '已关闭')
              : inactiveMins > 0
                ? `${activeShort} / 待命${fmtShort(inactiveMins)}`
                : (smartRealtime ? '智能实时' : (activeMins > 0 ? `${activeMins}分钟` : '已关闭'));
            const standbyDesc = refreshAll
              ? (activeMins > 0 ? `每 ${activeMins} 分钟常规巡检` : '已关闭')
              : inactiveMins > 0
                ? `每 ${fmtShort(inactiveMins)}`
                : (activeMins > 0 ? '每日 24h 低频错峰自检 + 7 天保活' : '已关闭');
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

      {/* 切号默认行为开关 + 搜索过滤 */}
      <div className="agy-policy-bar">
        <div className="agy-policy-toggles">
          <label className="agy-inline-switch">
            <input type="checkbox" checked={autoRestart} onChange={e => setAutoRestart(e.target.checked)} />
            <span>切号自动带 :{agyPort} 专线重启 Antigravity</span>
          </label>
          <label className="agy-inline-switch">
            <input type="checkbox" checked={resetUsageAnchor} onChange={e => setResetUsageAnchor(e.target.checked)} />
            <span>切号同时重置用量统计起点</span>
          </label>
        </div>
        {(accounts.length >= 6 || verifyPendingCount > 0) && (
          <div className="agy-filter-group">
            <input
              type="text"
              className="nordic-input"
              style={{ height: 30, width: 190, fontSize: 12 }}
              placeholder="搜索邮箱 / 备注..."
              value={searchText}
              onChange={e => setSearchText(e.target.value)}
            />
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'all' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('all')}
            >
              全部
            </button>
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'valid' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('valid')}
            >
              有效
            </button>
            {verifyPendingCount > 0 && (
              <button
                type="button"
                className={`btn-pill btn-xs ${statusFilter === 'verify' ? 'btn-amber-solid' : 'btn-amber-soft'}`}
                onClick={() => setStatusFilter('verify')}
              >
                ⚠ 待验证 ({verifyPendingCount})
              </button>
            )}
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'revoked' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('revoked')}
            >
              失效
            </button>
          </div>
        )}
      </div>

      {/* 切号流水线进度反馈 */}
      {accounts.length > 0 && (
        <div className={`agy-bulk-select-bar ${selectedIds.size > 0 ? 'has-selection' : ''}`}>
          <div className="agy-bulk-left">
            <label className="agy-bulk-check-label" title="全选或取消全选当前可见列表（卡片支持 Shift + 点击区间连选）">
              <input
                ref={selectAllRef}
                type="checkbox"
                className="agy-select-check-input"
                checked={allVisibleSelected}
                onChange={handleToggleSelectAllVisible}
              />
              <span>全选当前列表 ({filteredAccounts.length})</span>
            </label>
            <button
              type="button"
              className="btn-pill btn-soft btn-xs"
              onClick={handleSelectOnlyValidVisible}
            >
              仅选有效号
            </button>
            {selectedIds.size > 0 && (
              <span className="agy-pill indigo mono">
                {selectedIds.size > visibleSelectedCount
                  ? `本页 ${visibleSelectedCount} / 跨平台共选 ${selectedIds.size} 个`
                  : `已选 ${selectedIds.size} 个`}
              </span>
            )}
          </div>
          <div className="agy-bulk-right">
            {selectedIds.size > 0 ? (
              <>
                <button
                  type="button"
                  className="btn-pill btn-primary btn-xs"
                  onClick={() => triggerExport()}
                >
                  ⇡ 导出已选 ({selectedIds.size})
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
            {switchBanner.steps.map((st, idx) => (
              <span key={idx} className={`agy-step-chip ${st.ok ? 'ok' : 'err'}`}>
                {st.ok ? '✓' : '✕'} {st.detail}
              </span>
            ))}
          </div>
        </div>
      )}

      {/* 空状态引导 */}
      {accounts.length === 0 ? (
        <div className="nordic-card agy-empty-state">
          <div style={{ fontSize: 15, fontWeight: 700, color: 'var(--text-primary)' }}>
            Antigravity 账号池为空
          </div>
          <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', maxWidth: 560, lineHeight: 1.6 }}>
            支持直接「捕获本机当前已登录号」留底，或通过「Google OAuth 授权 / 批量导入 RT（自动识别附带密码、辅助邮箱与 2FA 密钥）」添加多个账号，为每个账号绑定独立纯净住宅出口并一键切号启动。
          </div>
          <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap', justifyContent: 'center', marginTop: 6 }}>
            <button type="button" className="btn-pill btn-primary btn-sm" onClick={handleCaptureLocal}>
              ◎ 一键捕获本机当前号
            </button>
            <button type="button" className="btn-pill btn-emerald-soft btn-sm" onClick={() => setRtOpen(true)}>
              ⇣ 导入 RT / 密码 / 2FA
            </button>
            <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setOauthOpen(true)}>
              ⊕ Google OAuth 授权登录
            </button>
          </div>
        </div>
      ) : (
        <div className="agy-account-grid">
          {filteredAccounts.map((acct, idx) => {
            const expInfo = formatExpiryLabel(acct.expiryTimestamp, acct.status, clockNowMs);
            const effectiveNodeId = acct.boundNodeId || agySeat?.boundNodeId || '';
            const boundNode = data.nodes.find(n => n.id === effectiveNodeId);
            const sharedIpCount = boundNode?.exitIp ? (ipUsageCount.get(boundNode.exitIp) ?? 0) : 0;
            const hasVault = acct.hasPassword || acct.hasTotp || acct.hasRecoveryEmail;
            const isVaultOpen = openVaultId === acct.id;
            const isBusy = busyId === acct.id;
            const initial = (acct.email?.[0] || 'A').toUpperCase();
            const normQuota = normalizeAgyQuotaBuckets(acct.quota);
            const buckets = normQuota.buckets;
            const isLegacyQuota = normQuota.isLegacyCache && buckets.length === 0;
            const hasBlockedByWeekly = buckets.some(b => b.blockedByWeekly);
            const activePcts = buckets.filter(b => !b.blockedByWeekly).map(b => b.remainingPercent);
            const minRemainingPct = activePcts.length > 0 ? Math.min(...activePcts) : null;
            const isCritQuota = hasBlockedByWeekly || (minRemainingPct !== null && minRemainingPct <= 10);
            const isLowQuota = !isCritQuota && minRemainingPct !== null && minRemainingPct <= 20;
            // 同步时间口径严格锚定配额本身（acct.quota?.fetchedAt），避免仅刷新 Token 却误显「0 分钟前同步」
            const syncRel = formatRelativeSync(acct.quota?.fetchedAt ?? null, clockNowMs);
            const showActiveTelemetry = acct.isActive && agyQuotaTelemetry && (agyQuotaTelemetry.todayTokens > 0 || (agyQuotaTelemetry.todayRequests ?? 0) > 0);
            const isSelected = selectedIds.has(acct.id);

            const isVerifyPending = acct.status === 'verify_required' || acct.status === 'region_blocked';
            const isVerifyingNow = verifyingIds.has(acct.id);

            return (
              <div
                id={`agy-card-${acct.id}`}
                key={acct.id}
                className={`agy-account-card ${acct.isActive ? 'is-active' : ''} ${acct.status === 'revoked' || acct.status === 'banned' ? 'is-revoked' : ''} ${isVerifyPending ? 'is-verify-pending' : ''} ${(isLowQuota || isCritQuota) && acct.status === 'valid' ? 'is-low' : ''} ${isSelected ? 'is-selected' : ''}`}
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
                    <div
                      className="agy-avatar"
                      style={{ background: AVATAR_GRADIENTS[idx % AVATAR_GRADIENTS.length] }}
                    >
                      {initial}
                    </div>
                    <div style={{ minWidth: 0 }}>
                      <div className="agy-email-line">
                        <div className="agy-email" title={maskEmail(acct.email, privacyMode)}>
                          {maskEmail(acct.email, privacyMode)}
                        </div>
                        <TierBadge tier={acct.planTier || acct.quota?.planTier} provider={acct.platform} size="sm" />
                      </div>
                      <div className="agy-meta-row">
                        {acct.isActive && <span className="agy-pill emerald">● 当前使用中</span>}
                        <span className="agy-pill slate">
                          {acct.source === 'oauth' ? 'OAuth 授权' : acct.source === 'local' ? '本机捕获' : 'RT 导入'}
                        </span>
                        {acct.label && <span className="agy-label-txt">{acct.label}</span>}
                        {syncRel && <span className="mono" style={{ fontSize: 10, color: 'var(--text-muted)' }}>{syncRel}</span>}
                      </div>
                    </div>
                  </div>
                  <span className={`agy-pill ${isCritQuota && acct.status === 'valid' ? 'coral' : (isLowQuota && acct.status === 'valid' ? 'amber' : expInfo.tone)} mono`}>
                    {isCritQuota && acct.status === 'valid'
                      ? (hasBlockedByWeekly ? '周限额触顶' : '建议切号')
                      : (isLowQuota && acct.status === 'valid' ? '配额偏低' : expInfo.text)}
                  </span>
                </div>

                {/* 账号卡片官方分组实时配额块（严格收口为规范四槽位，彻底杜绝旧缓存混显） */}
                {(buckets.length > 0 || isLegacyQuota || showActiveTelemetry) && (
                  <div className={`acc-quota-box ${isCritQuota ? 'is-crit' : (isLowQuota ? 'is-warn' : '')}`}>
                    <div className="acc-quota-head">
                      <span
                        style={
                          isCritQuota
                            ? { color: 'var(--accent-coral-text)', fontWeight: 600 }
                            : isLowQuota
                              ? { color: 'var(--accent-amber-text)', fontWeight: 600 }
                              : undefined
                        }
                      >
                        {hasBlockedByWeekly
                          ? '⚠ 周配额已耗尽，已联动锁定对应 5h 窗口防误导'
                          : isLowQuota
                            ? '⚠ 部分模型配额偏低，建议留意切号'
                            : (acct.quota?.planLabel
                                ? `${acct.quota.planLabel} · 官方分组配额`
                                : 'Antigravity 官方分组配额')}
                      </span>
                      {showActiveTelemetry && agyQuotaTelemetry ? (
                        <span
                          className="mono"
                          title="当前 Antigravity 席位今日累计本地会话用量（切号时未勾选归零则延续当日累计）"
                        >
                          今日 {formatCompactTokens(agyQuotaTelemetry.todayTokens)} · {agyQuotaTelemetry.todayRequests ?? 0} 次
                        </span>
                      ) : isLegacyQuota ? (
                        <span className="mono" style={{ color: 'var(--text-muted)' }}>旧缓存升级中</span>
                      ) : syncRel ? (
                        <span className="mono">{syncRel}</span>
                      ) : null}
                    </div>
                    {buckets.length > 0 ? (
                      <div className="acc-quota-grid">
                        {buckets.slice(0, 4).map(b => {
                          const isBlocked = Boolean(b.blockedByWeekly);
                          const resetDisp = formatQuotaBucketResetLabel(b, acct.quota?.fetchedAt, clockNowMs);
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
                                  {isBlocked
                                    ? '受 7d 上限阻断'
                                    : b.remainingPercent <= 0
                                      ? '已耗尽'
                                      : b.period === 'weekly'
                                        ? '周剩余'
                                        : '剩余配额'}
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
                    ) : isLegacyQuota ? (
                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, fontSize: 11.5, color: 'var(--text-secondary)', padding: '6px 2px' }}>
                        <span>后台正在自动同步新版 Gemini / Claude 5h &amp; 7d 官方配额…</span>
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => void handleRefreshOne(acct)}
                        >
                          {isBusy ? '同步中...' : '立即同步'}
                        </button>
                      </div>
                    ) : (
                      showActiveTelemetry && agyQuotaTelemetry && (
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11, color: 'var(--text-secondary)' }}>
                          <span>本地会话免解密实测用量</span>
                          <span className="mono" style={{ color: 'var(--accent-emerald-text)' }}>
                            {agyQuotaTelemetry.todayCacheSavedUsd > 0 ? `缓存省 $${agyQuotaTelemetry.todayCacheSavedUsd.toFixed(2)}` : `估算 $${agyQuotaTelemetry.todayCostUsd.toFixed(2)}`}
                          </span>
                        </div>
                      )
                    )}
                  </div>
                )}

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
                    ⚠ 当前有 {sharedIpCount} 个账号共用出口 IP {maskIp(boundNode.exitIp, privacyMode)}，建议分配独立节点防关联
                  </div>
                )}

                {acct.status === 'verify_required' ? (
                  <div className="agy-verify-callout">
                    <div className="agy-verify-callout-head">
                      <span className="agy-verify-badge">⚠ 需完成 Google 安全验证</span>
                      {isVerifyingNow && (
                        <span className="agy-verify-live-tag">● 伴随自动检测中 (每8s)</span>
                      )}
                    </div>
                    <div className="agy-verify-callout-desc">
                      {maskSensitiveText(
                        acct.lastError || 'Google Cloud Code 要求完成账号安全或手机号验证后方可恢复配额与使用。',
                        privacyMode
                      )}
                    </div>
                    <div className="agy-verify-callout-route">
                      将经由专属出口「{boundNode?.name ?? '跟随席位默认'}」在独立沙箱浏览器打开，不串本机 IP 与日常 Cookie
                      {hasVault ? '（点击同时自动展开下方密码 / 2FA 抽屉）' : ''}
                    </div>
                    <div className="agy-verify-actions">
                      <button
                        type="button"
                        className="btn-pill btn-amber-solid btn-xs"
                        disabled={isBusy}
                        onClick={() => void handleLaunchVerifyBrowser(acct, 'verify')}
                      >
                        {isBusy
                          ? '启动隔离浏览器中...'
                          : isVerifyingNow
                            ? '🛡 隔离验证进行中（可查看/复开）'
                            : '🛡 专线隔离验证'}
                      </button>
                      <button
                        type="button"
                        className="btn-pill btn-soft btn-xs"
                        disabled={isBusy}
                        title="复制 Google 官方验证链接（用于外部指纹或代理浏览器）"
                        onClick={() =>
                          void copySecret(
                            acct.verifyUrl || 'https://accounts.google.com/',
                            ' Google 官方验证链接'
                          )
                        }
                      >
                        复制验证链接
                      </button>
                      <button
                        type="button"
                        className="btn-pill btn-soft btn-xs"
                        disabled={isBusy}
                        title="若已在外部设备完成验证，可立即手动复检"
                        onClick={() => void handleRefreshOne(acct)}
                      >
                        ↻ 立即复检
                      </button>
                    </div>
                  </div>
                ) : acct.status === 'region_blocked' ? (
                  <div className="agy-verify-callout is-region">
                    <div className="agy-verify-callout-head">
                      <span className="agy-verify-badge">⚠ 出口节点地区受限</span>
                    </div>
                    <div className="agy-verify-callout-desc">
                      {maskSensitiveText(
                        acct.lastError || '当前绑定节点所在国家/地区不受 Google Cloud Code 支持。',
                        privacyMode
                      )}
                    </div>
                    <div className="agy-verify-callout-route">
                      直接在上方「专属出口线路」切换至美/日/新等支持地区节点，保存后将自动复检恢复绿灯。
                    </div>
                  </div>
                ) : acct.lastError ? (
                  <div className={`agy-err-banner ${acct.status === 'revoked' || acct.status === 'banned' ? 'is-crit' : ''}`} title={maskSensitiveText(acct.lastError, privacyMode)}>
                    <span className="agy-err-badge">
                      {acct.status === 'revoked' ? 'RT 失效' : acct.status === 'banned' ? '已封禁' : '刷新提示'}
                    </span>
                    <span>{maskSensitiveText(acct.lastError, privacyMode)}</span>
                  </div>
                ) : null}

                {/* 密码 / 辅助邮箱 / 2FA 折叠加密凭据档案 */}
                {hasVault && (
                  <>
                    <div className="acc-vault-bar">
                      <span className="acc-vault-tags">
                        <span>🔐 凭据档案</span>
                        {acct.hasPassword && <span className="vault-mini-tag">密码</span>}
                        {acct.hasTotp && <span className="vault-mini-tag">2FA 动态码</span>}
                        {acct.hasRecoveryEmail && <span className="vault-mini-tag">辅邮</span>}
                      </span>
                      <button
                        type="button"
                        className="vault-tiny-btn"
                        onClick={() => void handleToggleVault(acct)}
                      >
                        {isVaultOpen ? '收起凭据 ▴' : '查询 / 复制 ▾'}
                      </button>
                    </div>

                    {isVaultOpen && (
                      <div className="acc-vault-panel">
                        {loadingVault || !vaultSecrets || vaultSecrets.id !== acct.id ? (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>正在从本地保险库按需解密...</div>
                        ) : (
                          <>
                            {vaultSecrets.password && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">登录密码</span>
                                  <span className="vault-v">
                                    {revealPassword && !privacyMode ? vaultSecrets.password : '••••••••••••'}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => setRevealPassword(v => !v)}
                                  >
                                    {revealPassword && !privacyMode ? '隐藏' : '显示'}
                                  </button>
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.password, '登录密码')}
                                  >
                                    复制
                                  </button>
                                </div>
                              </div>
                            )}

                            {vaultSecrets.totpSecret && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">2FA 动态</span>
                                  {vaultSecrets.totpCode ? (
                                    <>
                                      <span className="totp-code">
                                        {privacyMode ? '••• •••' : formatTotpDisplay(vaultSecrets.totpCode)}
                                      </span>
                                      <span className="totp-ring">
                                        <span className="totp-bar-track">
                                          <span
                                            className="totp-bar-fill"
                                            style={{ width: `${Math.max(4, Math.round((totpRemain / 30) * 100))}%` }}
                                          />
                                        </span>
                                        {totpRemain}s
                                      </span>
                                    </>
                                  ) : (
                                    <span style={{ color: 'var(--accent-coral-text)', fontSize: 11 }}>
                                      {vaultSecrets.totpError ?? '密钥异常'}
                                    </span>
                                  )}
                                </div>
                                <div className="vault-actions">
                                  {vaultSecrets.totpCode && (
                                    <button
                                      type="button"
                                      className="vault-tiny-btn emerald"
                                      onClick={() => void copySecret(vaultSecrets.totpCode, ' 6 位 2FA 验证码')}
                                    >
                                      复制码
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => setRevealTotpSecret(v => !v)}
                                  >
                                    {revealTotpSecret ? '隐秘钥' : '看密钥'}
                                  </button>
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.totpSecret, ' 2FA 原始密钥')}
                                  >
                                    复制密钥
                                  </button>
                                </div>
                              </div>
                            )}

                            {revealTotpSecret && vaultSecrets.totpSecret && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">2FA 密钥</span>
                                  <span className="vault-v">
                                    {privacyMode ? '••••••••••••' : vaultSecrets.totpSecret}
                                  </span>
                                </div>
                              </div>
                            )}

                            {vaultSecrets.recoveryEmail && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">辅助邮箱</span>
                                  <span className="vault-v">
                                    {maskEmail(vaultSecrets.recoveryEmail, privacyMode)}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.recoveryEmail, '辅助邮箱')}
                                  >
                                    复制
                                  </button>
                                </div>
                              </div>
                            )}

                            <div className="vault-foot">
                              <span>
                                {vaultHideSeconds > 30
                                  ? `验证护航模式 · ${vaultHideSeconds}s 自动重新隐藏（过验后自动收起）`
                                  : 'DPAPI / AES 按需解密 · 30s 自动重新隐藏'}
                              </span>
                              <div className="vault-actions">
                                <button type="button" className="vault-tiny-btn" onClick={() => openEditModal(acct)}>
                                  编辑
                                </button>
                                <button type="button" className="vault-tiny-btn" onClick={closeVaultDrawer}>
                                  收起
                                </button>
                              </div>
                            </div>
                          </>
                        )}
                      </div>
                    )}
                  </>
                )}

                <div className="agy-card-footer">
                  {acct.status === 'revoked' ? (
                    <button
                      type="button"
                      className="btn-pill btn-amber-solid btn-xs"
                      disabled={isBusy}
                      title="在账号专属出口的独立沙箱浏览器中重新走 Google OAuth 授权，原位复活此账号"
                      onClick={() => void handleLaunchVerifyBrowser(acct, 'reauth')}
                    >
                      {isBusy ? '启动隔离重授权...' : '🛡 隔离重授权'}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className={`btn-pill btn-xs ${acct.isActive ? 'btn-emerald-soft' : 'btn-primary'}`}
                      disabled={isBusy || acct.status === 'banned'}
                      onClick={() => void handleSwitch(acct)}
                    >
                      {isBusy
                        ? '处理中...'
                        : acct.isActive
                          ? `▶ 重新专线启动 (:${agyPort})`
                          : autoRestart
                            ? '⇄ 切号并专线启动'
                            : '⇄ 仅切换登录凭据'}
                    </button>
                  )}
                  <div style={{ display: 'flex', gap: 5, flexWrap: 'wrap' }}>
                    {!acct.isActive && autoRestart && (
                      <button
                        type="button"
                        className="btn-pill btn-soft btn-xs"
                        disabled={isBusy || acct.status === 'revoked'}
                        onClick={() => void handleSwitch(acct, false)}
                      >
                        仅切凭据
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      title="快捷导出该账号信息或凭据"
                      onClick={() => triggerExport({ singleAccountId: acct.id })}
                    >
                      导出
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      title="编辑备注与密码 / 2FA 凭据档案"
                      onClick={() => openEditModal(acct)}
                    >
                      {hasVault ? '编辑' : '+ 凭据'}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      disabled={isBusy}
                      title="经专属出口刷新 Token 检活"
                      onClick={() => void handleRefreshOne(acct)}
                    >
                      ↻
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

      {/* 弹窗 1：Google OAuth 2.0 授权 */}
      {oauthOpen && (
        <div className="agy-modal-backdrop" onClick={() => void handleCloseOAuthModal()}>
          <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
            <div className="agy-modal-head">
              <div>
                <div className="agy-modal-title">Google OAuth 2.0 授权添加 Antigravity 账号</div>
                <div className="agy-modal-sub">
                  启动一次性双栈本地环回监听，换码与拉取邮箱严格经由选定独立节点直出，绝不串 IP。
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
                ariaLabel="OAuth 专属出口线路"
              />
            </div>

            <div className="agy-field">
              <label className="agy-field-label">② 账号备注（可选）</label>
              <input
                type="text"
                className="nordic-input"
                placeholder="例如：主力 Pro 日区 / 团队协作号"
                value={oauthLabel}
                onChange={e => setOauthLabel(e.target.value)}
              />
            </div>

            <div className="agy-oauth-box">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600 }}>
                  {oauthSessionId ? '本地一次性回调监听运行中' : '准备启动本地环回监听'}
                </span>
                {oauthRedirectUri && <span className="agy-pill indigo mono">{oauthRedirectUri}</span>}
              </div>

              <div style={{ display: 'flex', gap: 8 }}>
                <button
                  type="button"
                  className="btn-pill btn-primary btn-sm"
                  style={{ flex: 1, justifyContent: 'center' }}
                  disabled={oauthBusy}
                  onClick={() => void handleStartOAuth(true)}
                >
                  ↗ 启动监听并打开浏览器授权
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={oauthBusy}
                  onClick={async () => {
                    if (oauthAuthUrl) {
                      await copySecret(oauthAuthUrl, '授权链接');
                    } else {
                      await handleStartOAuth(false);
                    }
                  }}
                >
                  {oauthAuthUrl ? '复制授权链接' : '生成链接'}
                </button>
              </div>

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

              {oauthSessionId && (
                <div className="agy-field" style={{ marginTop: 4 }}>
                  <label className="agy-field-label">外置 / 指纹浏览器兜底：粘贴回调 URL、查询串或授权码</label>
                  <div style={{ display: 'flex', gap: 6 }}>
                    <input
                      type="text"
                      className="nordic-input mono"
                      style={{ flex: 1, fontSize: 11.5 }}
                      placeholder="http://localhost:.../oauth-callback?state=...&code=..."
                      value={oauthManualInput}
                      onChange={e => setOauthManualInput(e.target.value)}
                    />
                    <button
                      type="button"
                      className="btn-pill btn-emerald-soft btn-sm"
                      disabled={oauthBusy || !oauthManualInput.trim()}
                      onClick={() => void handleSubmitManualOAuth()}
                    >
                      提交
                    </button>
                  </div>
                </div>
              )}
            </div>

            <div className="agy-security-note">
              🔒 已自动适配本机 Antigravity 客户端（含 <code>aicode</code> 完整权限），免手动配置任何密钥；内置 32 字节 CSRF <code>state</code> 校验与 10 分钟自动超时回收，换取的 Token 立即加密写入本地保险库。
            </div>
          </div>
        </div>
      )}

      {/* 弹窗 2：批量 / 单条导入 RT + 密码 / 辅邮 / 2FA */}
      {rtOpen && (
        <div className="agy-modal-backdrop" onClick={closeRtModal}>
          <div className="agy-modal-card" onClick={e => e.stopPropagation()}>
            <div className="agy-modal-head">
              <div>
                <div className="agy-modal-title">导入 RT 与账号凭据（自动解析密码 / 辅邮 / 2FA）</div>
                <div className="agy-modal-sub">
                  支持纯 RT、<code>email----password----2fa----1//rt</code>、<code>email----password----辅邮----2fa----1//rt</code> 或 Cockpit Tools JSON。
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-xs" onClick={closeRtModal}>
                关闭
              </button>
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                <label className="agy-field-label">粘贴导入内容（支持 RT / JSON / APH 跨平台包 / .aphbak 加密包）</label>
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <input
                    ref={rtFileInputRef}
                    type="file"
                    accept=".json,.txt,.aphbak,.csv"
                    style={{ display: 'none' }}
                    onChange={handleReadRtImportFile}
                  />
                  <button
                    type="button"
                    className="vault-tiny-btn"
                    onClick={() => rtFileInputRef.current?.click()}
                  >
                    📂 读取文件
                  </button>
                  {rtPreview && !rtPreview.requiresPassphrase && (
                    <span className="agy-pill emerald">
                      识别 {rtPreview.validCount}/{rtPreview.total} 条有效
                      {rtPreview.isBundle && (rtPreview.platforms?.length ?? 0) > 1
                        ? ` · 跨 ${rtPreview.platforms!.length} 平台`
                        : ` · 含 ${rtPreview.credentialCount} 组密码/2FA`}
                    </span>
                  )}
                </div>
              </div>
              <textarea
                className="nordic-textarea mono"
                rows={4}
                placeholder={'1//0g...\nuser@gmail.com----Password123----backup@outlook.com----JBSWY3DPEHPK3PXP----1//0g...\n或粘贴 / 读取 .json / .aphbak 备份文件'}
                value={rtText}
                onChange={e => {
                  setRtText(e.target.value);
                  if (rtImportResults) setRtImportResults(null);
                }}
              />
            </div>

            {(rtPreview?.requiresPassphrase || rtPreview?.encryptedBackup || rtText.includes('aph-accounts-encrypted-v1')) && (
              <div className="agy-passphrase-box">
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                  <label className="agy-field-label" style={{ color: 'var(--accent-indigo)' }}>
                    🔐 检测到 .aphbak 口令加密备份包，请输入解密口令
                  </label>
                  {rtPreview?.encryptedBackup && !rtPreview.requiresPassphrase && (
                    <span className="agy-pill emerald">解密成功 ✓</span>
                  )}
                </div>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder="输入导出该 .aphbak 文件时设置的加密口令"
                  value={rtPassphrase}
                  onChange={e => setRtPassphrase(e.target.value)}
                />
                {rtPreview?.decryptError && (
                  <div style={{ fontSize: 11.5, color: 'var(--accent-coral-text)' }}>
                    {rtPreview.decryptError}
                  </div>
                )}
              </div>
            )}

            {rtImportResults && rtImportResults.some(r => !r.ok) && (() => {
              const okCnt = rtImportResults.filter(r => r.ok).length;
              const failList = rtImportResults.filter(r => !r.ok);
              return (
                <div
                  className="agy-parse-preview"
                  style={{
                    borderColor: okCnt > 0 ? 'rgba(251, 191, 36, 0.45)' : 'rgba(242, 121, 115, 0.45)',
                    background: okCnt > 0 ? 'rgba(251, 191, 36, 0.08)' : 'rgba(242, 121, 115, 0.08)'
                  }}
                >
                  <div
                    style={{
                      fontSize: 11.5,
                      fontWeight: 700,
                      color: okCnt > 0 ? 'var(--accent-amber-text)' : 'var(--accent-coral-text)',
                      marginBottom: 4
                    }}
                  >
                    {okCnt > 0
                      ? `已成功加密入库 ${okCnt} 条，另有 ${failList.length} 条跳过 / 失败：`
                      : `导入失败明细（共 ${failList.length} 条失败）`}
                  </div>
                  {failList.slice(0, 8).map(r => (
                    <div key={`${r.lineNumber}-${r.message}`} className="agy-parse-row" style={{ alignItems: 'flex-start', gap: 8 }}>
                      <span className="mono" style={{ fontSize: 11, color: 'var(--text-primary)', flexShrink: 0 }}>
                        #{r.lineNumber} {r.email ? maskEmail(r.email, privacyMode) : ''}
                      </span>
                      <span style={{ fontSize: 11, color: 'var(--accent-coral-text)', textAlign: 'right', wordBreak: 'break-word' }}>
                        {r.message}
                      </span>
                    </div>
                  ))}
                </div>
              );
            })()}

            {rtPreview && rtPreview.items.length > 0 && (
              <div className="agy-parse-preview">
                {rtPreview.items.slice(0, 6).map(item => (
                  <div key={item.lineNumber} className="agy-parse-row">
                    <span className="mono" style={{ fontSize: 11.5, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                      {item.platformName && <span className="agy-pill slate">{item.platformName}</span>}
                      <span>#{item.lineNumber} {item.email || '(待经专线换取邮箱)'}</span>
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
                      {item.hasRecoveryEmail && <span className="agy-pill slate">辅邮 ✓</span>}
                    </span>
                  </div>
                ))}
                {rtPreview.items.length > 6 && (
                  <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                    ... 另有 {rtPreview.items.length - 6} 条待导入
                  </div>
                )}
              </div>
            )}

            <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
              <div className="agy-field">
                <label className="agy-field-label">验证与默认绑定出口</label>
                <CustomSelect
                  size="sm"
                  value={rtNodeId}
                  options={nodeOptions}
                  onChange={setRtNodeId}
                  ariaLabel="导入默认绑定出口"
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">批量备注前缀（可选）</label>
                <input
                  type="text"
                  className="nordic-input"
                  placeholder="如：日区备号池"
                  value={rtLabelPrefix}
                  onChange={e => setRtLabelPrefix(e.target.value)}
                />
              </div>
            </div>

            <label className="agy-inline-switch">
              <input type="checkbox" checked={rtSkipVerify} onChange={e => setRtSkipVerify(e.target.checked)} />
              <span>仅离线加密入库（暂不向 Google 刷新验活，稍后再检活）</span>
            </label>

            <div className="agy-security-note">
              🔒 所有 RT、密码、辅助邮箱与 2FA 密钥均经本地保险库加密保存，列表绝不吐出明文；展开卡片即可按需解密与实时算 6 位 2FA 码。
            </div>

            <div className="agy-modal-footer">
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={closeRtModal}>
                取消
              </button>
              <button
                type="button"
                className="btn-pill btn-primary btn-sm"
                disabled={rtImporting || !rtText.trim()}
                onClick={() => void handleSubmitImportRt()}
              >
                {rtImporting ? '正在加密导入...' : rtSkipVerify ? '离线加密导入' : '经专线验活并加密导入'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 弹窗 3：编辑单账号备注与密码 / 辅邮 / 2FA */}
      {editAccount && (
        <div className="agy-modal-backdrop" onClick={() => setEditAccount(null)}>
          <form className="agy-modal-card" onClick={e => e.stopPropagation()} onSubmit={handleSaveEdit}>
            <div className="agy-modal-head">
              <div>
                <div className="agy-modal-title">编辑账号档案与凭据</div>
                <div className="agy-modal-sub">{maskEmail(editAccount.email, privacyMode)} · 留空字段将保留原有密文不被清空</div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setEditAccount(null)}>
                关闭
              </button>
            </div>

            <div style={{ display: 'grid', gridTemplateColumns: '1.3fr 1fr', gap: 10 }}>
              <div className="agy-field">
                <label className="agy-field-label">账号备注</label>
                <input
                  type="text"
                  className="nordic-input"
                  placeholder="如：主力 Pro 日区"
                  value={editLabel}
                  onChange={e => setEditLabel(e.target.value)}
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">订阅套餐角标</label>
                <select
                  className="nordic-input"
                  value={editPlanTier}
                  onChange={e => setEditPlanTier(e.target.value)}
                >
                  <option value="">自动识别</option>
                  <option value="ULTRA">★ ULTRA</option>
                  <option value="PRO">PRO</option>
                  <option value="FREE">FREE</option>
                </select>
              </div>
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  登录密码 {editAccount.hasPassword ? '(已加密托管)' : '(未保存)'}
                </label>
                {editAccount.hasPassword && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearPassword} onChange={e => setEditClearPassword(e.target.checked)} />
                    <span>清空密码</span>
                  </label>
                )}
              </div>
              <input
                type="password"
                className="nordic-input mono"
                disabled={editClearPassword}
                placeholder={editAccount.hasPassword ? '留空保持原密码不变，输入新密码覆盖' : '可选：输入账号登录密码'}
                value={editPassword}
                onChange={e => setEditPassword(e.target.value)}
              />
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  2FA 密钥（Base32 或 otpauth:// URI） {editAccount.hasTotp ? '(已加密托管)' : '(未保存)'}
                </label>
                {editAccount.hasTotp && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearTotp} onChange={e => setEditClearTotp(e.target.checked)} />
                    <span>清空 2FA</span>
                  </label>
                )}
              </div>
              <input
                type="text"
                className="nordic-input mono"
                disabled={editClearTotp}
                placeholder={editAccount.hasTotp ? '留空保持原 2FA 密钥不变' : '例如 JBSWY3DPEHPK3PXP 或 otpauth://totp/...'}
                value={editTotp}
                onChange={e => setEditTotp(e.target.value)}
              />
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  辅助邮箱 {editAccount.hasRecoveryEmail ? '(已加密托管)' : '(未保存)'}
                </label>
                {editAccount.hasRecoveryEmail && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearRecovery} onChange={e => setEditClearRecovery(e.target.checked)} />
                    <span>清空辅邮</span>
                  </label>
                )}
              </div>
              <input
                type="text"
                className="nordic-input mono"
                disabled={editClearRecovery}
                placeholder={editAccount.hasRecoveryEmail ? '留空保持原辅助邮箱不变' : '可选：backup@outlook.com'}
                value={editRecovery}
                onChange={e => setEditRecovery(e.target.value)}
              />
            </div>

            <div className="agy-modal-footer">
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setEditAccount(null)}>
                取消
              </button>
              <button type="submit" className="btn-pill btn-primary btn-sm" disabled={savingEdit}>
                {savingEdit ? '加密保存中...' : '加密保存档案'}
              </button>
            </div>
          </form>
        </div>
      )}

      {!onOpenExport && (
        <AccountExportModal
          open={localExportOpen}
          onClose={() => {
            setLocalExportOpen(false);
            setLocalExportSingleId(null);
          }}
          data={data}
          currentPlatform="antigravity"
          currentPlatformName="Antigravity"
          initialSelectedIds={localExportInitialIds}
          singleCardMode={Boolean(localExportSingleId)}
          privacyMode={privacyMode}
          onToast={onToast}
        />
      )}
    </div>
  );
};
