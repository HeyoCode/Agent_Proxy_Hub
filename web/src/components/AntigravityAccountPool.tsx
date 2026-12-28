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
  normalizeAgyQuotaBuckets,
  shiftMembershipDateByMonths
} from '../api';
import { AccountExportModal } from './AccountExportModal';
import { CustomSelect, SelectOption } from './CustomSelect';
import { MembershipExpiryRow } from './MembershipExpiryRow';
import { TierBadge } from './TierBadge';
import { maskEmail, maskIp, maskSensitiveText } from '../privacy';
import { useI18n } from '../i18n';
import {
  evaluateAccountRouteRisk,
  evaluateSeatRouteHealth,
  formatNodeEndpoint
} from '../utils/routeHealth';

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
  onOpenNodes?: () => void;
  onOpenTakeover?: () => void;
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

function isConcreteExitIp(ip?: string | null): ip is string {
  return Boolean(ip && /^[\da-fA-F:.]+$/.test(ip.trim()));
}

export const AntigravityAccountPool: React.FC<Props> = ({
  data,
  privacyMode = false,
  selectedAccountIds: controlledSelectedIds,
  onChangeSelectedAccountIds,
  onOpenExport,
  focusVerifyTarget,
  onReload,
  onOpenNodes,
  onOpenTakeover,
  onOpenSettings,
  onToast
}) => {
  const { t, tp, locale, formatRelativeSync, translateNodeName, translateBackend } = useI18n();

  const formatBackendMsg = (raw?: string | null): string =>
    maskSensitiveText(translateBackend(raw), privacyMode);

  const translateAccountStatus = (status: string): string => {
    switch (status) {
      case 'valid':
        return t('accountsAgy.status.valid');
      case 'verify_required':
        return t('accountsAgy.status.verifyRequired');
      case 'region_blocked':
        return t('accountsAgy.status.regionBlocked');
      case 'banned':
        return t('accountsAgy.status.banned');
      case 'revoked':
        return t('accountsAgy.status.revoked');
      case 'unverified':
        return t('accountsAgy.status.unverified');
      default:
        return status;
    }
  };

  const formatExpiryLabel = (
    expiryTimestamp: number,
    status: string,
    nowMs: number
  ): { text: string; tone: 'emerald' | 'amber' | 'coral' | 'slate' } => {
    if (status === 'verify_required') return { text: t('accountsAgy.status.verifyRequired'), tone: 'amber' };
    if (status === 'region_blocked') return { text: t('accountsAgy.status.regionBlocked'), tone: 'amber' };
    if (status === 'banned') return { text: t('accountsAgy.status.banned'), tone: 'coral' };
    if (status === 'revoked') return { text: t('accountsAgy.status.revoked'), tone: 'coral' };
    if (status === 'unverified') return { text: t('accountsAgy.status.unverified'), tone: 'slate' };
    if (!expiryTimestamp || expiryTimestamp <= 0) return { text: t('accountsAgy.status.rtValid'), tone: 'emerald' };
    const diffMin = Math.round((expiryTimestamp * 1000 - nowMs) / 60000);
    if (diffMin > 5) return { text: t('accountsAgy.status.tokenValidMins', { mins: diffMin }), tone: 'emerald' };
    return { text: t('accountsAgy.status.rtAutoRenew'), tone: 'emerald' };
  };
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
  const [switchingSeatNode, setSwitchingSeatNode] = useState(false);
  const [switchBanner, setSwitchBanner] = useState<{
    tone: 'ok' | 'warn' | 'error';
    title: string;
    detail?: string;
    steps: AccountSwitchStep[];
  } | null>(null);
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
  const [editMembershipExpires, setEditMembershipExpires] = useState('');
  const [editPassword, setEditPassword] = useState('');
  const [editClearPassword, setEditClearPassword] = useState(false);
  const [editRecovery, setEditRecovery] = useState('');
  const [editClearRecovery, setEditClearRecovery] = useState(false);
  const [editTotp, setEditTotp] = useState('');
  const [editClearTotp, setEditClearTotp] = useState(false);
  const [savingEdit, setSavingEdit] = useState(false);

  const seatRouteHealth = useMemo(
    () => evaluateSeatRouteHealth(agySeat, data.nodes),
    [agySeat, data.nodes]
  );

  // 节点选项（专属出口选择器；首项显式带出席位默认节点名与在线/离线状态圆点）
  const nodeOptions: SelectOption[] = useMemo(() => {
    const sn = seatRouteHealth.seatNode;
    const followLabel = sn
      ? t('accountsAgy.node.followSeatDefaultWithNode', {
          node: translateNodeName(sn.name),
          status: seatRouteHealth.hasOfflineAlert
            ? t('accountsAgy.node.statusOfflineShort')
            : sn.status === 'online'
              ? t('accountsAgy.node.statusOnlineShort')
              : t('accountsAgy.node.statusUnverifiedShort')
        })
      : t('accountsAgy.node.followSeatDefault');
    const followDotColor = sn
      ? seatRouteHealth.hasOfflineAlert
        ? '#F27973'
        : sn.status === 'online'
          ? '#34D399'
          : '#94A3B8'
      : undefined;
    const base: SelectOption[] = [
      { value: '', label: followLabel, dotColor: followDotColor }
    ];
    for (const n of data.nodes) {
      const score =
        n.purity?.score != null
          ? t('accountsAgy.node.purityScoreSuffix', { grade: n.purity.grade, score: n.purity.score })
          : '';
      const ip = isConcreteExitIp(n.exitIp)
        ? ` (${maskIp(n.exitIp, privacyMode)})`
        : n.protocol === 'DIRECT_PHYSICAL'
          ? ` (${privacyMode ? t('accountsAgy.node.directExitMasked') : t('accountsAgy.node.directExit')})`
          : '';
      const offlineTag =
        n.protocol !== 'DIRECT_PHYSICAL' && (!n.enabled || n.status === 'offline')
          ? ` · ${t('accountsAgy.node.statusOfflineShort')}`
          : '';
      base.push({
        value: n.id,
        label: `${translateNodeName(n.name)}${offlineTag}${score}${ip}`,
        dotColor: n.status === 'online' ? '#34D399' : n.status === 'offline' ? '#F27973' : '#94A3B8'
      });
    }
    return base;
  }, [data.nodes, privacyMode, locale, seatRouteHealth, t, translateNodeName]);

  // 检测多账号共享同一出口 IP 的风控撞车预警
  const ipUsageCount = useMemo(() => {
    const counts = new Map<string, number>();
    const nodeMap = new Map(data.nodes.map(n => [n.id, n]));
    for (const a of accounts) {
      const nid = a.boundNodeId || agySeat?.boundNodeId || '';
      const ip = nodeMap.get(nid)?.exitIp;
      if (isConcreteExitIp(ip)) {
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
      return `${a.email} ${a.label ?? ''} ${a.displayName ?? ''} ${a.membershipExpiresAt ?? ''}`.toLowerCase().includes(kw);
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
        onToast(t('accountsAgy.toast.fileLoaded', { name: file.name }));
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
        if (st.message) setOauthStatusText(formatBackendMsg(st.message));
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
          onToast(
            st.message
              ? formatBackendMsg(st.message)
              : t('accountsAgy.toast.oauthSuccess', { email: maskEmail(st.account?.email ?? '', privacyMode) })
          );
        } else if (st.status === 'error') {
          settled = true;
          setOauthStatusTone('error');
          setOauthSessionId(null);
          if (st.message) onToast(formatBackendMsg(st.message));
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
  }, [oauthOpen, oauthSessionId, onReload, onToast, privacyMode, locale]);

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
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.vaultReadFailed'));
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
      onToast(formatBackendMsg(res.message));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.launchVerifyFailed'));
    } finally {
      setBusyId(null);
    }
  }

  async function copySecret(text: string | null | undefined, label: string) {
    if (!text) return;
    await navigator.clipboard?.writeText(text);
    onToast(t('accountsAgy.toast.copiedItem', { label }));
  }

  async function handleCaptureLocal() {
    if (capturingLocal) return;
    setCapturingLocal(true);
    try {
      const res = await api.importLocalAgyAccount();
      await onReload();
      onToast(t('accountsAgy.toast.captureLocalSuccess', { email: maskEmail(res.account.email, privacyMode) }));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.captureLocalFailed'));
    } finally {
      setCapturingLocal(false);
    }
  }

  async function handleRefreshOne(acct: AccountPublicDto) {
    setBusyId(acct.id);
    try {
      const res = await api.refreshAgyAccount(acct.id);
      await onReload();
      onToast(
        t('accountsAgy.toast.refreshOneSuccess', {
          node: translateNodeName(res.nodeName),
          email: maskEmail(res.account.email, privacyMode)
        })
      );
    } catch (err) {
      await onReload();
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.refreshOneFailed'));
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
      onToast(t('accountsAgy.toast.refreshAllDone', { ok: okCnt, err: errCnt }));
    } finally {
      setRefreshingAll(false);
    }
  }

  async function handleQuickSwitchSeatToRecommended() {
    const targetNode = seatRouteHealth.recommendedOnlineNode;
    if (!agySeat || !targetNode || switchingSeatNode) return;
    setSwitchingSeatNode(true);
    try {
      await api.updateSeat(agySeat.id, { boundNodeId: targetNode.id, relayNodeId: '' });
      await onReload();
      onToast(
        t('accountsAgy.routeAlert.switchedSeatToast', {
          node: translateNodeName(targetNode.name)
        })
      );
    } catch (err) {
      onToast(
        err instanceof Error
          ? formatBackendMsg(err.message)
          : t('accountsAgy.toast.boundNodeUpdateFailed')
      );
    } finally {
      setSwitchingSeatNode(false);
    }
  }

  async function handleSwitch(acct: AccountPublicDto, restartOverride?: boolean) {
    let forceSwitch = false;
    if (acct.status === 'verify_required' || acct.status === 'region_blocked') {
      const tip =
        acct.status === 'region_blocked'
          ? t('accountsAgy.confirm.forceSwitchRegionBlocked', { email: maskEmail(acct.email, privacyMode) })
          : t('accountsAgy.confirm.forceSwitchVerifyRequired', { email: maskEmail(acct.email, privacyMode) });
      if (!window.confirm(tip)) {
        return;
      }
      forceSwitch = true;
    }

    const routeRisk = evaluateAccountRouteRisk(acct, agySeat, data.nodes);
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
          title: t('accountsAgy.switchBanner.failedTitle', {
            email: maskEmail(acct.email, privacyMode)
          }),
          detail: tip,
          steps: []
        });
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
      const hasWarn = Boolean(res.failoverFrom || res.warning || res.steps.some(st => !st.ok));
      setSwitchBanner({
        tone: hasWarn ? 'warn' : 'ok',
        title: t('accountsAgy.switchBanner.title', {
          email: maskEmail(res.switchedEmail, privacyMode),
          node: translateNodeName(res.nodeName)
        }),
        detail: res.warning ? formatBackendMsg(res.warning) : undefined,
        steps: res.steps
      });
      await onReload();
      onToast(formatBackendMsg(res.message));
    } catch (err) {
      await onReload();
      const errMsg = err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.switchFailed');
      setSwitchBanner({
        tone: 'error',
        title: t('accountsAgy.switchBanner.failedTitle', {
          email: maskEmail(acct.email, privacyMode)
        }),
        detail: errMsg,
        steps: []
      });
      onToast(errMsg);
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
        onToast(t('accountsAgy.toast.nodeUpdatedRechecking'));
        try {
          const refreshed = await api.refreshAgyAccount(acct.id);
          await onReload();
          if (refreshed.account.status === 'valid') {
            onToast(t('accountsAgy.toast.nodeRecheckRecovered', { node: translateNodeName(refreshed.nodeName) }));
          } else {
            onToast(
              t('accountsAgy.toast.nodeRecheckDone', {
                node: translateNodeName(refreshed.nodeName),
                status: translateAccountStatus(refreshed.account.status)
              })
            );
          }
          return;
        } catch {
          // 忽略自动复检瞬时错误，回退正常重载
        }
      }
      await onReload();
      onToast(nodeId ? t('accountsAgy.toast.boundNodeUpdated') : t('accountsAgy.toast.boundNodeReset'));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.boundNodeUpdateFailed'));
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(acct: AccountPublicDto) {
    if (!window.confirm(t('accountsAgy.confirm.deleteAccount', { email: maskEmail(acct.email, privacyMode) }))) {
      return;
    }
    setBusyId(acct.id);
    try {
      await api.deleteAgyAccount(acct.id);
      if (openVaultId === acct.id) closeVaultDrawer();
      await onReload();
      onToast(t('accountsAgy.toast.accountDeleted'));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.accountDeleteFailed'));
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
        res.message
          ? formatBackendMsg(res.message)
          : openBrowser
            ? t('accountsAgy.oauth.waitingCallbackBrowser')
            : t('accountsAgy.oauth.listenerReadyCopy')
      );
      setOauthStatusTone('pending');
    } catch (err) {
      const msg = err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.oauth.startFailed');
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
      onToast(t('accountsAgy.toast.oauthSuccess', { email: maskEmail(res.account.email, privacyMode) }));
    } catch (err) {
      const msg = err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.oauth.manualSubmitFailed');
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
      const firstErrRaw = (res.results ?? []).find(r => !r.ok)?.message;
      const firstErr = firstErrRaw ? formatBackendMsg(firstErrRaw) : undefined;
      const importedPlats = res.importedPlatforms ?? [];
      const hasOtherPlatform = importedPlats.some(p => p !== 'antigravity');
      const platHint = res.crossPlatform && (importedPlats.length > 1 || hasOtherPlatform)
        ? tp('accountsAgy.import.crossPlatformRestoredHint', importedPlats.length)
        : '';
      onToast(
        firstErr
          ? t('accountsAgy.toast.importDoneWithError', { ok: res.importedCount, fail: res.failedCount, error: firstErr })
          : t('accountsAgy.toast.importDone', { ok: res.importedCount, fail: res.failedCount, hint: platHint })
      );
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.importFailed'));
    } finally {
      setRtImporting(false);
    }
  }

  function openEditModal(acct: AccountPublicDto) {
    setEditAccount(acct);
    setEditLabel(acct.label ?? '');
    setEditPlanTier(acct.planTier ?? '');
    setEditMembershipExpires(acct.membershipExpiresAt ?? '');
    setEditPassword('');
    setEditClearPassword(false);
    setEditRecovery('');
    setEditClearRecovery(false);
    setEditTotp('');
    setEditClearTotp(false);
  }

  async function handleUpdateMembershipExpiry(acct: AccountPublicDto, nextDate: string | null) {
    setBusyId(acct.id);
    try {
      await api.updateAgyAccount(
        acct.id,
        nextDate
          ? { membershipExpiresAt: nextDate }
          : { clearMembershipExpiresAt: true }
      );
      await onReload();
      onToast(nextDate ? t('accountsAgy.toast.membershipUpdated') : t('accountsAgy.toast.membershipCleared'));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.membershipSaveFailed'));
      throw err;
    } finally {
      setBusyId(null);
    }
  }

  async function handleSaveEdit(e: React.FormEvent) {
    e.preventDefault();
    if (!editAccount || savingEdit) return;
    setSavingEdit(true);
    try {
      const prevExp = (editAccount.membershipExpiresAt ?? '').trim();
      const trimmedExp = editMembershipExpires.trim();
      const expChanged = trimmedExp !== prevExp;
      await api.updateAgyAccount(editAccount.id, {
        label: editLabel,
        planTier: editPlanTier || undefined,
        clearPlanTier: !editPlanTier ? true : undefined,
        membershipExpiresAt: expChanged && trimmedExp ? trimmedExp : undefined,
        clearMembershipExpiresAt: expChanged && !trimmedExp ? true : undefined,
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
      onToast(t('accountsAgy.toast.editSaved'));
    } catch (err) {
      onToast(err instanceof Error ? formatBackendMsg(err.message) : t('accountsAgy.toast.editSaveFailed'));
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
            <span className="agy-kpi-label">{t('accountsAgy.summary.activeAccountLabel')}</span>
            <span className="agy-kpi-val">
              <span className="dot-live" />
              <span>{activeEmailTop ? maskEmail(activeEmailTop, privacyMode) : t('accountsAgy.summary.notDetected')}</span>
              <TierBadge tier={activeAcctObj?.planTier} provider="antigravity" size="sm" />
            </span>
          </div>
          {tierDistribution.length > 0 ? (
            <div className="agy-kpi">
              <span className="agy-kpi-label">{t('accountsAgy.summary.tierDistributionLabel')}</span>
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
              <span className="agy-kpi-label">{t('accountsAgy.summary.vaultLabel')}</span>
              <span className="agy-kpi-val" style={{ color: 'var(--accent-emerald-text)' }}>
                {tp('accountsAgy.summary.vaultHostedCount', accounts.length)}
              </span>
            </div>
          )}
          <div className="agy-kpi">
            <span className="agy-kpi-label">{t('accountsAgy.summary.oauthRoutingLabel')}</span>
            <span className="agy-kpi-val" style={{ color: 'var(--accent-indigo)' }}>
              {t('accountsAgy.summary.oauthRoutingVal')}
            </span>
          </div>
        </div>

        <div className="agy-pool-toolbar-actions">
          <button type="button" className="btn-pill btn-primary btn-sm" onClick={() => setOauthOpen(true)}>
            {t('accountsAgy.toolbar.oauthBtn')}
          </button>
          <button type="button" className="btn-pill btn-emerald-soft btn-sm" onClick={() => setRtOpen(true)}>
            {t('accountsAgy.toolbar.importRtBtn')}
          </button>
          <button
            type="button"
            className={`btn-pill ${selectedIds.size > 0 ? 'btn-primary' : 'btn-soft'} btn-sm`}
            disabled={totalAllPlatformAccounts === 0}
            title={t('accountsAgy.toolbar.exportTitle')}
            onClick={() => triggerExport()}
          >
            {selectedIds.size > 0
              ? t('accountsAgy.toolbar.exportSelectedBtn', { count: selectedIds.size })
              : t('accountsAgy.toolbar.exportBtn')}
          </button>
          <button
            type="button"
            className="btn-pill btn-soft btn-sm"
            disabled={capturingLocal}
            onClick={handleCaptureLocal}
          >
            {capturingLocal ? t('accountsAgy.toolbar.capturingLocal') : t('accountsAgy.toolbar.captureLocalBtn')}
          </button>
          <button
            type="button"
            className="btn-pill btn-soft btn-sm"
            disabled={refreshingAll || accounts.length === 0}
            onClick={handleRefreshAll}
          >
            {refreshingAll ? t('accountsAgy.toolbar.refreshingAll') : t('accountsAgy.toolbar.refreshAllBtn')}
          </button>
          {onOpenSettings && (() => {
            const activeMins = data.preferences?.accountQuotaRefreshMinutes ?? 5;
            const smartRealtime = data.preferences?.accountQuotaSmartRealtime !== false && activeMins > 0;
            const refreshAll = Boolean(data.preferences?.accountQuotaRefreshAll);
            const inactiveMins = data.preferences?.inactiveAccountQuotaRefreshMinutes ?? 0;
            const fmtShort = (m: number) => (
              m >= 1440 && m % 1440 === 0
                ? t('accountsAgy.autoRefresh.shortDays', { count: m / 1440 })
                : m >= 60 && m % 60 === 0
                  ? t('accountsAgy.autoRefresh.shortHours', { count: m / 60 })
                  : t('accountsAgy.autoRefresh.shortMins', { count: m })
            );
            const activeShort = smartRealtime
              ? t('accountsAgy.autoRefresh.smartShort')
              : (activeMins > 0 ? t('accountsAgy.autoRefresh.shortMins', { count: activeMins }) : t('accountsAgy.autoRefresh.offShort'));
            const activeFull = smartRealtime
              ? t('accountsAgy.autoRefresh.smartFull', { mins: activeMins })
              : (activeMins > 0 ? t('accountsAgy.autoRefresh.everyMins', { mins: activeMins }) : t('accountsAgy.autoRefresh.disabled'));
            const label = refreshAll
              ? (activeMins > 0
                  ? (smartRealtime
                      ? t('accountsAgy.autoRefresh.labelSmartAll')
                      : t('accountsAgy.autoRefresh.labelMinsAll', { mins: activeMins }))
                  : t('accountsAgy.autoRefresh.disabled'))
              : inactiveMins > 0
                ? t('accountsAgy.autoRefresh.labelWithStandby', { active: activeShort, standby: fmtShort(inactiveMins) })
                : (smartRealtime
                    ? t('accountsAgy.autoRefresh.smartShort')
                    : (activeMins > 0 ? t('accountsAgy.autoRefresh.labelMins', { mins: activeMins }) : t('accountsAgy.autoRefresh.disabled')));
            const standbyDesc = refreshAll
              ? (activeMins > 0 ? t('accountsAgy.autoRefresh.standbyRegular', { mins: activeMins }) : t('accountsAgy.autoRefresh.disabled'))
              : inactiveMins > 0
                ? t('accountsAgy.autoRefresh.standbyEvery', { interval: fmtShort(inactiveMins) })
                : (activeMins > 0 ? t('accountsAgy.autoRefresh.standbySmartDaily') : t('accountsAgy.autoRefresh.disabled'));
            return (
              <button
                type="button"
                className="btn-pill btn-soft btn-sm"
                title={t('accountsAgy.autoRefresh.btnTitle', { active: activeFull, standby: standbyDesc })}
                onClick={onOpenSettings}
              >
                {t('accountsAgy.autoRefresh.btnLabel', { label })}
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
            <span>{t('accountsAgy.policy.autoRestart', { port: agyPort })}</span>
          </label>
          <label className="agy-inline-switch">
            <input type="checkbox" checked={resetUsageAnchor} onChange={e => setResetUsageAnchor(e.target.checked)} />
            <span>{t('accountsAgy.policy.resetUsageAnchor')}</span>
          </label>
        </div>
        {(accounts.length >= 6 || verifyPendingCount > 0) && (
          <div className="agy-filter-group">
            <input
              type="text"
              className="nordic-input"
              style={{ height: 30, width: 190, fontSize: 12 }}
              placeholder={t('accountsAgy.filter.searchPlaceholder')}
              value={searchText}
              onChange={e => setSearchText(e.target.value)}
            />
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'all' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('all')}
            >
              {t('common.actions.all')}
            </button>
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'valid' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('valid')}
            >
              {t('accountsAgy.filter.valid')}
            </button>
            {verifyPendingCount > 0 && (
              <button
                type="button"
                className={`btn-pill btn-xs ${statusFilter === 'verify' ? 'btn-amber-solid' : 'btn-amber-soft'}`}
                onClick={() => setStatusFilter('verify')}
              >
                {t('accountsAgy.filter.verifyCount', { count: verifyPendingCount })}
              </button>
            )}
            <button
              type="button"
              className={`btn-pill btn-xs ${statusFilter === 'revoked' ? 'btn-primary' : 'btn-soft'}`}
              onClick={() => setStatusFilter('revoked')}
            >
              {t('accountsAgy.filter.revoked')}
            </button>
          </div>
        )}
      </div>

      {/* 切号流水线进度反馈 */}
      {accounts.length > 0 && (
        <div className={`agy-bulk-select-bar ${selectedIds.size > 0 ? 'has-selection' : ''}`}>
          <div className="agy-bulk-left">
            <label className="agy-bulk-check-label" title={t('accountsAgy.bulk.selectAllTitle')}>
              <input
                ref={selectAllRef}
                type="checkbox"
                className="agy-select-check-input"
                checked={allVisibleSelected}
                onChange={handleToggleSelectAllVisible}
              />
              <span>{t('accountsAgy.bulk.selectAllVisible', { count: filteredAccounts.length })}</span>
            </label>
            <button
              type="button"
              className="btn-pill btn-soft btn-xs"
              onClick={handleSelectOnlyValidVisible}
            >
              {t('accountsAgy.bulk.selectOnlyValid')}
            </button>
            {selectedIds.size > 0 && (
              <span className="agy-pill indigo mono">
                {selectedIds.size > visibleSelectedCount
                  ? t('accountsAgy.bulk.selectedCrossPlatform', { visible: visibleSelectedCount, total: selectedIds.size })
                  : tp('accountsAgy.bulk.selectedCount', selectedIds.size)}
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
                  {t('accountsAgy.toolbar.exportSelectedBtn', { count: selectedIds.size })}
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={handleClearSelection}
                >
                  {t('accountsAgy.bulk.clearSelection')}
                </button>
              </>
            ) : (
              <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                {t('accountsAgy.bulk.selectionHint')}
              </span>
            )}
          </div>
        </div>
      )}

      {/* 席位默认出口线路离线事前预警横幅（避免用户切号后断网或盲猜原因） */}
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
                        : (agySeat?.relayNodeId ?? '')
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
              {switchBanner.steps.map((st, idx) => (
                <span key={idx} className={`agy-step-chip ${st.ok ? 'ok' : 'err'}`}>
                  {st.ok ? '✓' : '✕'} {formatBackendMsg(st.detail)}
                </span>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 空状态引导 */}
      {accounts.length === 0 ? (
        <div className="nordic-card agy-empty-state">
          <div style={{ fontSize: 15, fontWeight: 700, color: 'var(--text-primary)' }}>
            {t('accountsAgy.empty.title')}
          </div>
          <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', maxWidth: 560, lineHeight: 1.6 }}>
            {t('accountsAgy.empty.desc')}
          </div>
          <div style={{ display: 'flex', gap: 10, flexWrap: 'wrap', justifyContent: 'center', marginTop: 6 }}>
            <button type="button" className="btn-pill btn-primary btn-sm" onClick={handleCaptureLocal}>
              {t('accountsAgy.empty.captureBtn')}
            </button>
            <button type="button" className="btn-pill btn-emerald-soft btn-sm" onClick={() => setRtOpen(true)}>
              {t('accountsAgy.toolbar.importRtBtn')}
            </button>
            <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setOauthOpen(true)}>
              {t('accountsAgy.empty.oauthBtn')}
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
            const boundNodeDisplay = boundNode
              ? translateNodeName(boundNode.name)
              : t('accountsAgy.node.followSeatDefaultShort');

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
                      title={t('accountsAgy.card.selectTitle')}
                      onClick={e => e.stopPropagation()}
                    >
                      <input
                        type="checkbox"
                        className="agy-select-check-input"
                        checked={isSelected}
                        aria-label={t('accountsAgy.card.selectAria', { email: acct.email })}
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
                        {acct.isActive && <span className="agy-pill emerald">{t('accountsAgy.card.activeBadge')}</span>}
                        <span className="agy-pill slate">
                          {acct.source === 'oauth'
                            ? t('accountsAgy.card.sourceOauth')
                            : acct.source === 'local'
                              ? t('accountsAgy.card.sourceLocal')
                              : t('accountsAgy.card.sourceRt')}
                        </span>
                        {acct.label && <span className="agy-label-txt">{acct.label}</span>}
                        {syncRel && <span className="mono" style={{ fontSize: 10, color: 'var(--text-muted)' }}>{syncRel}</span>}
                      </div>
                    </div>
                  </div>
                  <span className={`agy-pill ${isCritQuota && acct.status === 'valid' ? 'coral' : (isLowQuota && acct.status === 'valid' ? 'amber' : expInfo.tone)} mono`}>
                    {isCritQuota && acct.status === 'valid'
                      ? (hasBlockedByWeekly ? t('accountsAgy.card.weeklyLimitReached') : t('accountsAgy.card.suggestSwitch'))
                      : (isLowQuota && acct.status === 'valid' ? t('accountsAgy.card.lowQuota') : expInfo.text)}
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
                          ? t('accountsAgy.quota.weeklyBlockedHeader')
                          : isLowQuota
                            ? t('accountsAgy.quota.lowQuotaHeader')
                            : (acct.quota?.planLabel
                                ? t('accountsAgy.quota.planHeader', { plan: acct.quota.planLabel })
                                : t('accountsAgy.quota.defaultHeader'))}
                      </span>
                      {showActiveTelemetry && agyQuotaTelemetry ? (
                        <span
                          className="mono"
                          title={t('accountsAgy.quota.todayUsageTitle')}
                        >
                          {t('accountsAgy.quota.todayUsage', {
                            tokens: formatCompactTokens(agyQuotaTelemetry.todayTokens),
                            reqs: agyQuotaTelemetry.todayRequests ?? 0
                          })}
                        </span>
                      ) : isLegacyQuota ? (
                        <span className="mono" style={{ color: 'var(--text-muted)' }}>{t('accountsAgy.quota.legacyUpgrading')}</span>
                      ) : syncRel ? (
                        <span className="mono">{syncRel}</span>
                      ) : null}
                    </div>
                    {buckets.length > 0 ? (
                      <div className="acc-quota-grid">
                        {buckets.slice(0, 4).map(b => {
                          const isBlocked = Boolean(b.blockedByWeekly);
                          const resetDisp = formatQuotaBucketResetLabel(b, acct.quota?.fetchedAt, clockNowMs, locale);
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
                                    ? t('accountsAgy.quota.blockedBy7d')
                                    : b.remainingPercent <= 0
                                      ? t('accountsAgy.quota.exhausted')
                                      : b.period === 'weekly'
                                        ? t('accountsAgy.quota.weeklyRemaining')
                                        : t('accountsAgy.quota.remaining')}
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
                        <span>{t('accountsAgy.quota.legacySyncingDesc')}</span>
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-xs"
                          disabled={isBusy}
                          onClick={() => void handleRefreshOne(acct)}
                        >
                          {isBusy ? t('accountsAgy.quota.syncingBtn') : t('accountsAgy.quota.syncNowBtn')}
                        </button>
                      </div>
                    ) : (
                      showActiveTelemetry && agyQuotaTelemetry && (
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11, color: 'var(--text-secondary)' }}>
                          <span>{t('accountsAgy.quota.localTelemetryLabel')}</span>
                          <span className="mono" style={{ color: 'var(--accent-emerald-text)' }}>
                            {agyQuotaTelemetry.todayCacheSavedUsd > 0
                              ? t('accountsAgy.quota.cacheSaved', { amount: agyQuotaTelemetry.todayCacheSavedUsd.toFixed(2) })
                              : t('accountsAgy.quota.estCost', { amount: agyQuotaTelemetry.todayCostUsd.toFixed(2) })}
                          </span>
                        </div>
                      )
                    )}
                  </div>
                )}

                {/* 专属出口线路绑定 */}
                <div className="agy-binding-row">
                  <span className="agy-binding-label">{t('accountsAgy.card.boundNodeLabel')}</span>
                  <div style={{ flex: 1, minWidth: 0, maxWidth: 340 }}>
                    <CustomSelect
                      size="sm"
                      value={acct.boundNodeId ?? ''}
                      options={nodeOptions}
                      onChange={v => void handleUpdateBoundNode(acct, v)}
                      ariaLabel={t('accountsAgy.card.boundNodeAria')}
                    />
                  </div>
                </div>

                {/* 会员到期时间（支持卡片行内快捷设置与临期提醒） */}
                <MembershipExpiryRow
                  value={acct.membershipExpiresAt}
                  nowMs={clockNowMs}
                  locale={locale}
                  disabled={isBusy}
                  labels={{
                    label: t('accountsAgy.card.membershipLabel'),
                    unset: t('accountsAgy.card.membershipUnset'),
                    setBtn: t('accountsAgy.card.membershipSetBtn'),
                    editBtn: t('accountsAgy.card.membershipEditBtn'),
                    quick1m: t('accountsAgy.card.membershipQuick1m'),
                    quick1y: t('accountsAgy.card.membershipQuick1y'),
                    clearBtn: t('accountsAgy.card.membershipClearBtn'),
                    saveBtn: t('accountsAgy.card.membershipSaveBtn'),
                    cancelAria: t('common.actions.cancel'),
                    dateAria: t('accountsAgy.card.membershipDateAria')
                  }}
                  onSave={nextDate => handleUpdateMembershipExpiry(acct, nextDate)}
                />

                {(() => {
                  const risk = evaluateAccountRouteRisk(acct, agySeat, data.nodes);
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
                    {t('accountsAgy.card.sharedIpWarn', {
                      count: sharedIpCount,
                      ip: maskIp(boundNode.exitIp, privacyMode)
                    })}
                  </div>
                )}

                {acct.status === 'verify_required' ? (
                  <div className="agy-verify-callout">
                    <div className="agy-verify-callout-head">
                      <span className="agy-verify-badge">{t('accountsAgy.verify.requiredBadge')}</span>
                      {isVerifyingNow && (
                        <span className="agy-verify-live-tag">{t('accountsAgy.verify.livePollingTag')}</span>
                      )}
                    </div>
                    <div className="agy-verify-callout-desc">
                      {acct.lastError
                        ? formatBackendMsg(acct.lastError)
                        : t('accountsAgy.verify.requiredDefaultDesc')}
                    </div>
                    <div className="agy-verify-callout-route">
                      {hasVault
                        ? t('accountsAgy.verify.routeWithVault', { node: boundNodeDisplay })
                        : t('accountsAgy.verify.routeDesc', { node: boundNodeDisplay })}
                    </div>
                    <div className="agy-verify-actions">
                      <button
                        type="button"
                        className="btn-pill btn-amber-solid btn-xs"
                        disabled={isBusy}
                        onClick={() => void handleLaunchVerifyBrowser(acct, 'verify')}
                      >
                        {isBusy
                          ? t('accountsAgy.verify.launchingBtn')
                          : isVerifyingNow
                            ? t('accountsAgy.verify.inProgressBtn')
                            : t('accountsAgy.verify.launchBtn')}
                      </button>
                      <button
                        type="button"
                        className="btn-pill btn-soft btn-xs"
                        disabled={isBusy}
                        title={t('accountsAgy.verify.copyUrlTitle')}
                        onClick={() =>
                          void copySecret(
                            acct.verifyUrl || 'https://accounts.google.com/',
                            t('accountsAgy.verify.copyUrlLabel')
                          )
                        }
                      >
                        {t('accountsAgy.verify.copyUrlBtn')}
                      </button>
                      <button
                        type="button"
                        className="btn-pill btn-soft btn-xs"
                        disabled={isBusy}
                        title={t('accountsAgy.verify.recheckTitle')}
                        onClick={() => void handleRefreshOne(acct)}
                      >
                        {t('accountsAgy.verify.recheckBtn')}
                      </button>
                    </div>
                  </div>
                ) : acct.status === 'region_blocked' ? (
                  <div className="agy-verify-callout is-region">
                    <div className="agy-verify-callout-head">
                      <span className="agy-verify-badge">{t('accountsAgy.verify.regionBlockedBadge')}</span>
                    </div>
                    <div className="agy-verify-callout-desc">
                      {acct.lastError
                        ? formatBackendMsg(acct.lastError)
                        : t('accountsAgy.verify.regionBlockedDefaultDesc')}
                    </div>
                    <div className="agy-verify-callout-route">
                      {t('accountsAgy.verify.regionBlockedGuide')}
                    </div>
                  </div>
                ) : acct.lastError ? (
                  <div className={`agy-err-banner ${acct.status === 'revoked' || acct.status === 'banned' ? 'is-crit' : ''}`} title={formatBackendMsg(acct.lastError)}>
                    <span className="agy-err-badge">
                      {acct.status === 'revoked'
                        ? t('accountsAgy.card.errBadgeRevoked')
                        : acct.status === 'banned'
                          ? t('accountsAgy.card.errBadgeBanned')
                          : t('accountsAgy.card.errBadgeRefresh')}
                    </span>
                    <span>{formatBackendMsg(acct.lastError)}</span>
                  </div>
                ) : null}

                {/* 密码 / 辅助邮箱 / 2FA 折叠加密凭据档案 */}
                {hasVault && (
                  <>
                    <div className="acc-vault-bar">
                      <span className="acc-vault-tags">
                        <span>{t('accountsAgy.vault.title')}</span>
                        {acct.hasPassword && <span className="vault-mini-tag">{t('accountsAgy.vault.tagPassword')}</span>}
                        {acct.hasTotp && <span className="vault-mini-tag">{t('accountsAgy.vault.tagTotp')}</span>}
                        {acct.hasRecoveryEmail && <span className="vault-mini-tag">{t('accountsAgy.vault.tagRecovery')}</span>}
                      </span>
                      <button
                        type="button"
                        className="vault-tiny-btn"
                        onClick={() => void handleToggleVault(acct)}
                      >
                        {isVaultOpen ? t('accountsAgy.vault.collapseBtn') : t('accountsAgy.vault.expandBtn')}
                      </button>
                    </div>

                    {isVaultOpen && (
                      <div className="acc-vault-panel">
                        {loadingVault || !vaultSecrets || vaultSecrets.id !== acct.id ? (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)' }}>{t('accountsAgy.vault.decrypting')}</div>
                        ) : (
                          <>
                            {vaultSecrets.password && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsAgy.vault.passwordLabel')}</span>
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
                                    {revealPassword && !privacyMode ? t('accountsAgy.vault.hideBtn') : t('accountsAgy.vault.showBtn')}
                                  </button>
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.password, t('accountsAgy.vault.passwordLabel'))}
                                  >
                                    {t('common.actions.copy')}
                                  </button>
                                </div>
                              </div>
                            )}

                            {vaultSecrets.totpSecret && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsAgy.vault.totpLabel')}</span>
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
                                      {vaultSecrets.totpError
                                        ? translateBackend(vaultSecrets.totpError)
                                        : t('accountsAgy.vault.totpKeyError')}
                                    </span>
                                  )}
                                </div>
                                <div className="vault-actions">
                                  {vaultSecrets.totpCode && (
                                    <button
                                      type="button"
                                      className="vault-tiny-btn emerald"
                                      onClick={() => void copySecret(vaultSecrets.totpCode, t('accountsAgy.vault.copyCodeLabel'))}
                                    >
                                      {t('accountsAgy.vault.copyCodeBtn')}
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => setRevealTotpSecret(v => !v)}
                                  >
                                    {revealTotpSecret ? t('accountsAgy.vault.hideSecretBtn') : t('accountsAgy.vault.showSecretBtn')}
                                  </button>
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.totpSecret, t('accountsAgy.vault.copySecretLabel'))}
                                  >
                                    {t('accountsAgy.vault.copySecretBtn')}
                                  </button>
                                </div>
                              </div>
                            )}

                            {revealTotpSecret && vaultSecrets.totpSecret && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsAgy.vault.totpSecretLabel')}</span>
                                  <span className="vault-v">
                                    {privacyMode ? '••••••••••••' : vaultSecrets.totpSecret}
                                  </span>
                                </div>
                              </div>
                            )}

                            {vaultSecrets.recoveryEmail && (
                              <div className="vault-row">
                                <div className="vault-field-left">
                                  <span className="vault-k">{t('accountsAgy.vault.recoveryEmailLabel')}</span>
                                  <span className="vault-v">
                                    {maskEmail(vaultSecrets.recoveryEmail, privacyMode)}
                                  </span>
                                </div>
                                <div className="vault-actions">
                                  <button
                                    type="button"
                                    className="vault-tiny-btn"
                                    onClick={() => void copySecret(vaultSecrets.recoveryEmail, t('accountsAgy.vault.recoveryEmailLabel'))}
                                  >
                                    {t('common.actions.copy')}
                                  </button>
                                </div>
                              </div>
                            )}

                            <div className="vault-foot">
                              <span>
                                {vaultHideSeconds > 30
                                  ? t('accountsAgy.vault.escortAutoHide', { seconds: vaultHideSeconds })
                                  : t('accountsAgy.vault.defaultAutoHide')}
                              </span>
                              <div className="vault-actions">
                                <button type="button" className="vault-tiny-btn" onClick={() => openEditModal(acct)}>
                                  {t('accountsAgy.vault.editBtn')}
                                </button>
                                <button type="button" className="vault-tiny-btn" onClick={closeVaultDrawer}>
                                  {t('common.actions.hide')}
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
                      title={t('accountsAgy.card.reauthTitle')}
                      onClick={() => void handleLaunchVerifyBrowser(acct, 'reauth')}
                    >
                      {isBusy ? t('accountsAgy.card.reauthLaunching') : t('accountsAgy.card.reauthBtn')}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className={`btn-pill btn-xs ${acct.isActive ? 'btn-emerald-soft' : 'btn-primary'}`}
                      disabled={isBusy || acct.status === 'banned'}
                      onClick={() => void handleSwitch(acct)}
                    >
                      {isBusy
                        ? t('accountsAgy.card.busyBtn')
                        : acct.isActive
                          ? t('accountsAgy.card.relaunchBtn', { port: agyPort })
                          : autoRestart
                            ? t('accountsAgy.card.switchAndLaunchBtn')
                            : t('accountsAgy.card.switchCredOnlyBtn')}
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
                        {t('accountsAgy.card.credOnlyShortBtn')}
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      title={t('accountsAgy.card.exportTitle')}
                      onClick={() => triggerExport({ singleAccountId: acct.id })}
                    >
                      {t('accountsAgy.card.exportBtn')}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      title={t('accountsAgy.card.editTitle')}
                      onClick={() => openEditModal(acct)}
                    >
                      {hasVault ? t('accountsAgy.card.editBtn') : t('accountsAgy.card.addCredBtn')}
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-xs"
                      disabled={isBusy}
                      title={t('accountsAgy.card.refreshTitle')}
                      onClick={() => void handleRefreshOne(acct)}
                    >
                      ↻
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-danger-soft btn-xs"
                      disabled={isBusy}
                      title={t('common.actions.delete')}
                      onClick={() => void handleDelete(acct)}
                    >
                      {t('accountsAgy.card.deleteShortBtn')}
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
                <div className="agy-modal-title">{t('accountsAgy.oauth.title')}</div>
                <div className="agy-modal-sub">
                  {t('accountsAgy.oauth.subtitle')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => void handleCloseOAuthModal()}>
                {t('common.actions.close')}
              </button>
            </div>

            <div className="agy-field">
              <label className="agy-field-label">{t('accountsAgy.oauth.nodeLabel')}</label>
              <CustomSelect
                size="sm"
                value={oauthNodeId}
                options={nodeOptions}
                onChange={setOauthNodeId}
                ariaLabel={t('accountsAgy.oauth.nodeAria')}
              />
            </div>

            <div className="agy-field">
              <label className="agy-field-label">{t('accountsAgy.oauth.remarkLabel')}</label>
              <input
                type="text"
                className="nordic-input"
                placeholder={t('accountsAgy.oauth.remarkPlaceholder')}
                value={oauthLabel}
                onChange={e => setOauthLabel(e.target.value)}
              />
            </div>

            <div className="agy-oauth-box">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600 }}>
                  {oauthSessionId ? t('accountsAgy.oauth.listenerRunning') : t('accountsAgy.oauth.listenerIdle')}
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
                  {t('accountsAgy.oauth.startBrowserBtn')}
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={oauthBusy}
                  onClick={async () => {
                    if (oauthAuthUrl) {
                      await copySecret(oauthAuthUrl, t('accountsAgy.oauth.authUrlLabel'));
                    } else {
                      await handleStartOAuth(false);
                    }
                  }}
                >
                  {oauthAuthUrl ? t('accountsAgy.oauth.copyUrlBtn') : t('accountsAgy.oauth.generateUrlBtn')}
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
                  <label className="agy-field-label">{t('accountsAgy.oauth.manualLabel')}</label>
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
                      {t('accountsAgy.oauth.submitBtn')}
                    </button>
                  </div>
                </div>
              )}
            </div>

            <div className="agy-security-note">
              {t('accountsAgy.oauth.securityNoteBefore')}
              <code>aicode</code>
              {t('accountsAgy.oauth.securityNoteMiddle')}
              <code>state</code>
              {t('accountsAgy.oauth.securityNoteAfter')}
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
                <div className="agy-modal-title">{t('accountsAgy.import.title')}</div>
                <div className="agy-modal-sub">
                  {t('accountsAgy.import.subPrefix')}
                  <code>email----password----2fa----1//rt</code>
                  {t('accountsAgy.import.subOr')}
                  <code>{t('accountsAgy.import.subExample2')}</code>
                  {t('accountsAgy.import.subSuffix')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-xs" onClick={closeRtModal}>
                {t('common.actions.close')}
              </button>
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                <label className="agy-field-label">{t('accountsAgy.import.pasteLabel')}</label>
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
                    {t('accountsAgy.import.readFileBtn')}
                  </button>
                  {rtPreview && !rtPreview.requiresPassphrase && (
                    <span className="agy-pill emerald">
                      {t('accountsAgy.import.previewValid', { valid: rtPreview.validCount, total: rtPreview.total })}
                      {rtPreview.isBundle && (rtPreview.platforms?.length ?? 0) > 1
                        ? t('accountsAgy.import.previewCrossPlatform', { count: rtPreview.platforms!.length })
                        : t('accountsAgy.import.previewCredCount', { count: rtPreview.credentialCount })}
                    </span>
                  )}
                </div>
              </div>
              <textarea
                className="nordic-textarea mono"
                rows={4}
                placeholder={t('accountsAgy.import.textareaPlaceholder')}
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
                    {t('accountsAgy.import.aphbakLabel')}
                  </label>
                  {rtPreview?.encryptedBackup && !rtPreview.requiresPassphrase && (
                    <span className="agy-pill emerald">{t('accountsAgy.import.aphbakDecrypted')}</span>
                  )}
                </div>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder={t('accountsAgy.import.aphbakPlaceholder')}
                  value={rtPassphrase}
                  onChange={e => setRtPassphrase(e.target.value)}
                />
                {rtPreview?.decryptError && (
                  <div style={{ fontSize: 11.5, color: 'var(--accent-coral-text)' }}>
                    {translateBackend(rtPreview.decryptError)}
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
                      ? t('accountsAgy.import.partialFailHeader', { ok: okCnt, fail: failList.length })
                      : t('accountsAgy.import.allFailHeader', { fail: failList.length })}
                  </div>
                  {failList.slice(0, 8).map(r => (
                    <div key={`${r.lineNumber}-${r.message}`} className="agy-parse-row" style={{ alignItems: 'flex-start', gap: 8 }}>
                      <span className="mono" style={{ fontSize: 11, color: 'var(--text-primary)', flexShrink: 0 }}>
                        #{r.lineNumber} {r.email ? maskEmail(r.email, privacyMode) : ''}
                      </span>
                      <span style={{ fontSize: 11, color: 'var(--accent-coral-text)', textAlign: 'right', wordBreak: 'break-word' }}>
                        {formatBackendMsg(r.message)}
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
                      <span>#{item.lineNumber} {item.email || t('accountsAgy.import.pendingEmail')}</span>
                    </span>
                    <span style={{ display: 'flex', gap: 4, flexShrink: 0 }}>
                      {item.hasRefreshToken ? (
                        <span className="agy-pill emerald">RT ✓</span>
                      ) : item.hasAccessToken ? (
                        <span className="agy-pill emerald">Token ✓</span>
                      ) : item.hasApiKey ? (
                        <span className="agy-pill indigo">Key ✓</span>
                      ) : (
                        <span className="agy-pill coral">{t('accountsAgy.import.missingCred')}</span>
                      )}
                      {item.hasPassword && <span className="agy-pill indigo">{t('accountsAgy.import.pillPassword')}</span>}
                      {item.hasTotp && <span className="agy-pill emerald">2FA ✓</span>}
                      {item.hasRecoveryEmail && <span className="agy-pill slate">{t('accountsAgy.import.pillRecovery')}</span>}
                    </span>
                  </div>
                ))}
                {rtPreview.items.length > 6 && (
                  <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                    {tp('accountsAgy.import.moreItems', rtPreview.items.length - 6)}
                  </div>
                )}
              </div>
            )}

            <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.import.defaultNodeLabel')}</label>
                <CustomSelect
                  size="sm"
                  value={rtNodeId}
                  options={nodeOptions}
                  onChange={setRtNodeId}
                  ariaLabel={t('accountsAgy.import.defaultNodeAria')}
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.import.labelPrefixLabel')}</label>
                <input
                  type="text"
                  className="nordic-input"
                  placeholder={t('accountsAgy.import.labelPrefixPlaceholder')}
                  value={rtLabelPrefix}
                  onChange={e => setRtLabelPrefix(e.target.value)}
                />
              </div>
            </div>

            <label className="agy-inline-switch">
              <input type="checkbox" checked={rtSkipVerify} onChange={e => setRtSkipVerify(e.target.checked)} />
              <span>{t('accountsAgy.import.skipVerifyLabel')}</span>
            </label>

            <div className="agy-security-note">
              {t('accountsAgy.import.securityNote')}
            </div>

            <div className="agy-modal-footer">
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={closeRtModal}>
                {t('common.actions.cancel')}
              </button>
              <button
                type="button"
                className="btn-pill btn-primary btn-sm"
                disabled={rtImporting || !rtText.trim()}
                onClick={() => void handleSubmitImportRt()}
              >
                {rtImporting
                  ? t('accountsAgy.import.importingBtn')
                  : rtSkipVerify
                    ? t('accountsAgy.import.importOfflineBtn')
                    : t('accountsAgy.import.importVerifyBtn')}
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
                <div className="agy-modal-title">{t('accountsAgy.edit.title')}</div>
                <div className="agy-modal-sub">
                  {t('accountsAgy.edit.subtitle', { email: maskEmail(editAccount.email, privacyMode) })}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-xs" onClick={() => setEditAccount(null)}>
                {t('common.actions.close')}
              </button>
            </div>

            <div style={{ display: 'grid', gridTemplateColumns: '1.3fr 1fr', gap: 10 }}>
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.edit.remarkLabel')}</label>
                <input
                  type="text"
                  className="nordic-input"
                  placeholder={t('accountsAgy.edit.remarkPlaceholder')}
                  value={editLabel}
                  onChange={e => setEditLabel(e.target.value)}
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.edit.tierLabel')}</label>
                <select
                  className="nordic-input"
                  value={editPlanTier}
                  onChange={e => setEditPlanTier(e.target.value)}
                >
                  <option value="">{t('accountsAgy.edit.tierAuto')}</option>
                  <option value="ULTRA">★ ULTRA</option>
                  <option value="PRO">PRO</option>
                  <option value="FREE">FREE</option>
                </select>
              </div>
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                <label className="agy-field-label">{t('accountsAgy.edit.membershipLabel')}</label>
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                  <button
                    type="button"
                    className="vault-tiny-btn"
                    onClick={() => setEditMembershipExpires(shiftMembershipDateByMonths(editMembershipExpires, 1))}
                  >
                    {t('accountsAgy.card.membershipQuick1m')}
                  </button>
                  <button
                    type="button"
                    className="vault-tiny-btn"
                    onClick={() => setEditMembershipExpires(shiftMembershipDateByMonths(editMembershipExpires, 12))}
                  >
                    {t('accountsAgy.card.membershipQuick1y')}
                  </button>
                  {editMembershipExpires && (
                    <button
                      type="button"
                      className="vault-tiny-btn is-danger"
                      onClick={() => setEditMembershipExpires('')}
                    >
                      {t('accountsAgy.edit.membershipClear')}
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
              <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                {t('accountsAgy.edit.membershipHint')}
              </div>
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  {t('accountsAgy.edit.passwordLabel', {
                    state: editAccount.hasPassword ? t('accountsAgy.edit.stateStored') : t('accountsAgy.edit.stateEmpty')
                  })}
                </label>
                {editAccount.hasPassword && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearPassword} onChange={e => setEditClearPassword(e.target.checked)} />
                    <span>{t('accountsAgy.edit.clearPassword')}</span>
                  </label>
                )}
              </div>
              <input
                type="password"
                className="nordic-input mono"
                disabled={editClearPassword}
                placeholder={
                  editAccount.hasPassword
                    ? t('accountsAgy.edit.passwordPlaceholderKeep')
                    : t('accountsAgy.edit.passwordPlaceholderNew')
                }
                value={editPassword}
                onChange={e => setEditPassword(e.target.value)}
              />
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  {t('accountsAgy.edit.totpLabel', {
                    state: editAccount.hasTotp ? t('accountsAgy.edit.stateStored') : t('accountsAgy.edit.stateEmpty')
                  })}
                </label>
                {editAccount.hasTotp && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearTotp} onChange={e => setEditClearTotp(e.target.checked)} />
                    <span>{t('accountsAgy.edit.clearTotp')}</span>
                  </label>
                )}
              </div>
              <input
                type="text"
                className="nordic-input mono"
                disabled={editClearTotp}
                placeholder={
                  editAccount.hasTotp
                    ? t('accountsAgy.edit.totpPlaceholderKeep')
                    : t('accountsAgy.edit.totpPlaceholderNew')
                }
                value={editTotp}
                onChange={e => setEditTotp(e.target.value)}
              />
            </div>

            <div className="agy-field">
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <label className="agy-field-label">
                  {t('accountsAgy.edit.recoveryLabel', {
                    state: editAccount.hasRecoveryEmail ? t('accountsAgy.edit.stateStored') : t('accountsAgy.edit.stateEmpty')
                  })}
                </label>
                {editAccount.hasRecoveryEmail && (
                  <label className="agy-inline-switch" style={{ fontSize: 11 }}>
                    <input type="checkbox" checked={editClearRecovery} onChange={e => setEditClearRecovery(e.target.checked)} />
                    <span>{t('accountsAgy.edit.clearRecovery')}</span>
                  </label>
                )}
              </div>
              <input
                type="text"
                className="nordic-input mono"
                disabled={editClearRecovery}
                placeholder={
                  editAccount.hasRecoveryEmail
                    ? t('accountsAgy.edit.recoveryPlaceholderKeep')
                    : t('accountsAgy.edit.recoveryPlaceholderNew')
                }
                value={editRecovery}
                onChange={e => setEditRecovery(e.target.value)}
              />
            </div>

            <div className="agy-modal-footer">
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setEditAccount(null)}>
                {t('common.actions.cancel')}
              </button>
              <button type="submit" className="btn-pill btn-primary btn-sm" disabled={savingEdit}>
                {savingEdit ? t('accountsAgy.edit.savingBtn') : t('accountsAgy.edit.saveBtn')}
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
