import React, { useEffect, useMemo, useState } from 'react';
import {
  AppSeat,
  CANONICAL_AGY_BUCKET_META,
  CountryCheckRecord,
  OverviewResponse,
  ProjectMetadataDto,
  ProxyNode,
  RecentConnectionEntry,
  SeatRiskCheckResult,
  SeatTakeoverStatus,
  api,
  formatBytes,
  formatCompactTokens,
  formatQuotaBucketResetLabel,
  formatRate,
  normalizeAgyQuotaBuckets,
  seatIdToAccountPlatform
} from '../api';
import { translateTakeoverMode as translateTakeoverModeWithLocale, useI18n } from '../i18n';
import { maskEmail, maskEndpoint, maskIp, maskSensitiveText } from '../privacy';
import { evaluateAccountRouteRisk, formatNodeEndpoint } from '../utils/routeHealth';
import {
  sendWindowCommand,
  startWindowDrag,
  toggleWindowMaximizeOnDoubleClick
} from '../windowBridge';
import { CustomSelect, SelectOption } from './CustomSelect';
import { TierBadge, normalizeTierBadge } from './TierBadge';
import {
  AlertTriangleIcon,
  CheckTinyIcon,
  CopyIcon,
  GlobeGuardIcon,
  PlayLaunchIcon,
  PlugTakeoverIcon,
  PlusIcon,
  RadarVerifyIcon,
  RefreshSpinIcon,
  WinCloseIcon,
  WinMaxIcon,
  WinMinIcon
} from './Icons';

interface Props {
  project: ProjectMetadataDto;
  overview: OverviewResponse | null;
  selectedSeatId: string;
  privacyMode?: boolean;
  throughputMode: 'realtime' | 'cumulative';
  onChangeThroughputMode: (mode: 'realtime' | 'cumulative') => void;
  maximized: boolean;
  onReload: () => Promise<void>;
  onApplyTakeover?: (seatId: string, updatedSeat?: AppSeat, seatTakeovers?: SeatTakeoverStatus[]) => void;
  onToast: (msg: string) => void;
  onOpenBatch: () => void;
}

const CLI_SEAT_IDS = new Set([
  'claude',
  'chatgpt',
  'gemini-cli',
  'grok-build',
  'opencode',
  'openclaw',
  'hermes',
  'pi',
  'minimax-code',
  'kimi-code',
  'deepseek-harness',
  'oh-my-pi'
]);

export const RightInspector: React.FC<Props> = ({
  project,
  overview,
  selectedSeatId,
  privacyMode = false,
  throughputMode,
  onChangeThroughputMode,
  maximized,
  onReload,
  onApplyTakeover,
  onToast,
  onOpenBatch
}) => {
  const { locale, t, translateBackend, translateNodeName } = useI18n();
  const [verifying, setVerifying] = useState(false);
  const [togglingSeatId, setTogglingSeatId] = useState<string | null>(null);
  const [launching, setLaunching] = useState(false);
  const [focusing, setFocusing] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const [switchingAccount, setSwitchingAccount] = useState(false);
  const [checkingCountry, setCheckingCountry] = useState(false);
  const [checkingRisk, setCheckingRisk] = useState(false);
  const [riskReport, setRiskReport] = useState<SeatRiskCheckResult | null>(null);
  const [showConnections, setShowConnections] = useState(false);
  const [recentConns, setRecentConns] = useState<RecentConnectionEntry[]>([]);
  const [lastCountryCheck, setLastCountryCheck] = useState<CountryCheckRecord | null>(null);
  const [copied, setCopied] = useState(false);

  const seats = overview?.seats ?? [];
  const nodes = overview?.nodes ?? [];
  const seat: AppSeat | undefined = seats.find(s => s.id === selectedSeatId) ?? seats[0];
  const bound: ProxyNode | undefined = nodes.find(n => n.id === seat?.boundNodeId) ?? nodes[0];
  const relay: ProxyNode | undefined = seat?.relayNodeId ? nodes.find(n => n.id === seat.relayNodeId) : undefined;
  const relayMissingOrDisabled = Boolean(seat?.relayNodeId && (!relay || !relay.enabled));
  const isDirectPhysicalBound = bound?.protocol === 'DIRECT_PHYSICAL';
  const isUdpOnlyL2Bound = bound?.protocol === 'HYSTERIA2' || bound?.protocol === 'TUIC' || bound?.protocol === 'WIREGUARD';
  const snap = overview?.trafficSnapshots.find(t => t.seatId === seat?.id);
  const takeover = overview?.seatTakeovers?.find(t => t.seatId === seat?.id);
  const rawExpectedRouteLabel = relay && relay.enabled && bound && !isDirectPhysicalBound
    ? `${relay.name} → ${bound.name}`
    : (bound?.name ?? '');
  const formatRouteLabel = (raw?: string | null) =>
    raw ? raw.split(' → ').map(part => translateNodeName(part)).join(' → ') : '';
  const displayExpectedRouteLabel = formatRouteLabel(rawExpectedRouteLabel);
  const displayEffectiveNodeName = formatRouteLabel(snap?.effectiveNodeName);
  const isDoubleHopConfigured = Boolean(relay && relay.enabled && bound && !isDirectPhysicalBound);
  const isDoubleHopRoute = Boolean(isDoubleHopConfigured && snap?.effectiveNodeName === rawExpectedRouteLabel);
  const isFailoverRoute = Boolean(
    snap?.effectiveNodeName &&
    rawExpectedRouteLabel &&
    snap.effectiveNodeName !== rawExpectedRouteLabel
  );

  const countryGuardOptions: SelectOption[] = useMemo(() => [
    { value: '', label: t('overview.inspector.countryGuard.anyLabel'), sublabel: t('overview.inspector.countryGuard.anySub') },
    { value: 'US', label: t('overview.inspector.countryGuard.usLabel'), sublabel: t('overview.inspector.countryGuard.usSub') },
    { value: 'JP', label: t('overview.inspector.countryGuard.jpLabel'), sublabel: t('overview.inspector.countryGuard.jpSub') },
    { value: 'SG', label: t('overview.inspector.countryGuard.sgLabel'), sublabel: t('overview.inspector.countryGuard.sgSub') },
    { value: 'GB', label: t('overview.inspector.countryGuard.gbLabel'), sublabel: t('overview.inspector.countryGuard.gbSub') },
    { value: 'DE', label: t('overview.inspector.countryGuard.deLabel'), sublabel: t('overview.inspector.countryGuard.deSub') },
    { value: 'CA', label: t('overview.inspector.countryGuard.caLabel'), sublabel: t('overview.inspector.countryGuard.caSub') },
    { value: 'TW', label: t('overview.inspector.countryGuard.twLabel'), sublabel: t('overview.inspector.countryGuard.twSub') }
  ], [t]);

  const formatCompactWindowReset = (resetsAt?: string | null): string | null => {
    if (!resetsAt) return null;
    const resetTs = Date.parse(resetsAt);
    if (!Number.isFinite(resetTs)) return null;
    const diffSec = Math.floor((resetTs - Date.now()) / 1000);
    if (diffSec <= 0) return t('overview.inspector.quotaResetDueShort');
    if (diffSec <= 60) return t('overview.inspector.quotaResetSoonShort');
    const hours = Math.floor(diffSec / 3600);
    const mins = Math.floor((diffSec % 3600) / 60);
    if (hours >= 24) {
      return t('overview.inspector.quotaResetDaysHoursShort', {
        days: Math.floor(hours / 24),
        hours: hours % 24
      });
    }
    if (hours > 0) {
      return t('overview.inspector.quotaResetHoursMinsShort', {
        hours,
        mins: String(mins).padStart(2, '0')
      });
    }
    return t('overview.inspector.quotaResetMinsShort', { mins });
  };

  useEffect(() => {
    setRiskReport(null);
  }, [seat?.id]);

  useEffect(() => {
    if (!seat?.id) return;
    let active = true;
    void api.getSeatConnections(seat.id, 12).then(res => {
      if (!active) return;
      setRecentConns(res.connections ?? []);
      setLastCountryCheck(res.countryHistory?.[0] ?? null);
    }).catch(() => {});
    return () => {
      active = false;
    };
  }, [seat?.id, snap?.totalConnections]);

  const selectableNodes = useMemo(() => nodes.filter(n => !n.isInfoEntry), [nodes]);

  const nodeOptions: SelectOption[] = useMemo(() => {
    return selectableNodes.map(n => ({
      value: n.id,
      label: translateNodeName(n.name),
      sublabel: n.protocol === 'DIRECT_PHYSICAL'
        ? t('overview.inspector.nodeDirectPhysicalSub')
        : `${maskEndpoint(n.host, n.port, privacyMode)}${n.requiresSidecarEngine ? ' · sing-box' : ''}${n.allowInsecure && !n.insecureApproved ? ` · ${t('overview.inspector.nodeInsecurePending')}` : ''}`,
      tag: n.protocol === 'DIRECT_PHYSICAL' ? 'DIRECT' : n.protocol,
      dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
    }));
  }, [selectableNodes, privacyMode, t, translateNodeName]);

  const relayOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: t('overview.inspector.relayDirectLabel'),
        sublabel: t('overview.inspector.relayDirectSub'),
        dotColor: '#64748B'
      }
    ];
    if (isDirectPhysicalBound) return base;
    for (const n of selectableNodes) {
      if (n.protocol === 'DIRECT_PHYSICAL' || n.id === seat?.boundNodeId) continue;
      const isCurrentSelected = n.id === seat?.relayNodeId;
      // 隐藏已禁用节点（除非当前席位正绑定该禁用节点，保留以便显式提示并允许解绑）
      if (!n.enabled && !isCurrentSelected) continue;
      // 当落地节点为 QUIC/UDP 系 L2 协议时，自动过滤物理不兼容的纯 TCP 代理（HTTP / HTTPS / SOCKS4）
      const isTcpOnlyRelay = n.protocol === 'HTTP' || n.protocol === 'HTTPS' || n.protocol === 'SOCKS4';
      if (isUdpOnlyL2Bound && isTcpOnlyRelay && !isCurrentSelected) continue;
      const protoTag = n.requiresSidecarEngine
        ? (bound?.requiresSidecarEngine ? 'L2·detour' : 'L2')
        : 'L1';
      const displayName = translateNodeName(n.name);
      base.push({
        value: n.id,
        label: n.enabled ? displayName : t('overview.inspector.relayDisabledName', { name: displayName }),
        sublabel: !n.enabled
          ? t('overview.inspector.relayDisabledSub')
          : `${n.protocol} · ${maskEndpoint(n.host, n.port, privacyMode)}`,
        tag: protoTag,
        dotColor: !n.enabled ? '#EF4444' : (n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8'))
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId, seat?.relayNodeId, isDirectPhysicalBound, isUdpOnlyL2Bound, bound?.requiresSidecarEngine, privacyMode, t, translateNodeName]);

  async function handleBindRelay(relayNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { relayNodeId });
      await onReload();
      if (!relayNodeId) {
        onToast(t('overview.inspector.relayClearedToast', { seat: seat.name }));
      } else {
        const target = nodes.find(n => n.id === relayNodeId);
        const relayName = target ? translateNodeName(target.name) : relayNodeId;
        const exitName = bound ? translateNodeName(bound.name) : t('overview.inspector.exitNodeFallback');
        onToast(
          t(
            bound?.requiresSidecarEngine
              ? 'overview.inspector.relaySetDetourToast'
              : 'overview.inspector.relaySetToast',
            { seat: seat.name, relay: relayName, exit: exitName }
          )
        );
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.relaySetFailedToast'));
    }
  }

  const fallbackOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: t('overview.inspector.fallbackNoneLabel'),
        sublabel: t('overview.inspector.fallbackNoneSub'),
        dotColor: '#64748B'
      }
    ];
    for (const n of selectableNodes) {
      if (n.id === seat?.boundNodeId) continue;
      base.push({
        value: n.id,
        label: translateNodeName(n.name),
        sublabel: `${n.protocol} · ${maskEndpoint(n.host, n.port, privacyMode)}`,
        tag: n.requiresSidecarEngine ? 'L2' : 'L1',
        dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId, privacyMode, t, translateNodeName]);

  async function handleBindFallback(fallbackNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { fallbackNodeId });
      await onReload();
      if (!fallbackNodeId) {
        onToast(t('overview.inspector.fallbackClearedToast', { seat: seat.name }));
      } else {
        const target = nodes.find(n => n.id === fallbackNodeId);
        const targetName = target ? translateNodeName(target.name) : fallbackNodeId;
        onToast(t('overview.inspector.fallbackSetToast', { seat: seat.name, node: targetName }));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.fallbackSetFailedToast'));
    }
  }

  const devSplitOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: t('overview.inspector.devSplitOffLabel'),
        sublabel: t('overview.inspector.devSplitOffSub'),
        dotColor: '#64748B'
      }
    ];
    for (const n of selectableNodes) {
      if (n.id === seat?.boundNodeId) continue;
      base.push({
        value: n.id,
        label: translateNodeName(n.name),
        sublabel: t('overview.inspector.devSplitNodeSub', { protocol: n.protocol }),
        tag: n.requiresSidecarEngine ? 'L2' : 'L1',
        dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId, t, translateNodeName]);

  async function handleBindDevSplit(devSplitNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { devSplitNodeId });
      await onReload();
      if (!devSplitNodeId) {
        onToast(t('overview.inspector.devSplitClearedToast', { seat: seat.name }));
      } else {
        const target = nodes.find(n => n.id === devSplitNodeId);
        const targetName = target ? translateNodeName(target.name) : devSplitNodeId;
        onToast(t('overview.inspector.devSplitSetToast', { seat: seat.name, node: targetName }));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.devSplitSetFailedToast'));
    }
  }

  async function handleRunRiskCheck() {
    if (!seat || checkingRisk) return;
    const targetSeatId = seat.id;
    setCheckingRisk(true);
    try {
      onToast(t('overview.inspector.riskStartToast', { seat: seat.name }));
      const res = await api.runSeatRiskCheck(targetSeatId);
      if (selectedSeatId === targetSeatId) {
        setRiskReport(res);
      }
      await onReload();
      const label = res.overall === 'ok'
        ? t('overview.inspector.riskOverallOk')
        : (res.overall === 'warn'
            ? t('overview.inspector.riskOverallWarn')
            : t('overview.inspector.riskOverallCritical'));
      onToast(t('overview.inspector.riskDoneToast', { seat: seat.name, result: label }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.riskFailedToast'));
    } finally {
      setCheckingRisk(false);
    }
  }

  async function handleToggleSeat(enabled: boolean) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { enabled });
      await onReload();
      onToast(t(enabled ? 'overview.inspector.seatEnabledToast' : 'overview.inspector.seatPausedToast', { seat: seat.name }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.controls.toggleSeatFailedToast'));
    }
  }

  async function handleBindNode(nodeId: string) {
    if (!seat) return;
    const hadRelay = Boolean(seat.relayNodeId);
    try {
      const updated = await api.updateSeat(seat.id, { boundNodeId: nodeId });
      await onReload();
      const target = nodes.find(n => n.id === nodeId);
      const targetName = target ? translateNodeName(target.name) : nodeId;
      const relayAutoCleared = hadRelay && !updated.relayNodeId;
      onToast(
        t(
          relayAutoCleared
            ? 'overview.inspector.bindNodeClearedRelayToast'
            : 'overview.inspector.bindNodeToast',
          { seat: seat.name, node: targetName }
        )
      );
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.bindNodeFailedToast'));
    }
  }

  async function handleExpectedCountryChange(code: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { expectedCountryCode: code });
      await onReload();
      onToast(
        code
          ? t('overview.inspector.countryGuardSetToast', { seat: seat.name, code })
          : t('overview.inspector.countryGuardClearedToast', { seat: seat.name })
      );
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.countryGuardFailedToast'));
    }
  }

  async function handleCheckCountryNow() {
    if (!seat || checkingCountry) return;
    const targetSeatId = seat.id;
    setCheckingCountry(true);
    try {
      const res = await api.checkSeatCountry(targetSeatId);
      if (selectedSeatId === targetSeatId) {
        setLastCountryCheck(res.check);
      }
      onToast(maskSensitiveText(translateBackend(res.check.reason), privacyMode));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.countryCheckFailedToast'));
    } finally {
      setCheckingCountry(false);
    }
  }

  async function handleAckDrift() {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { acknowledgeDrift: true });
      await onReload();
      onToast(t('overview.inspector.driftAckToast', { seat: seat.name }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.driftAckFailedToast'));
    }
  }

  async function handleToggleKillSwitch(killSwitchEnabled: boolean) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { killSwitchEnabled });
      await onReload();
      onToast(
        t(
          killSwitchEnabled ? 'overview.inspector.killSwitchOnToast' : 'overview.inspector.killSwitchOffToast',
          { seat: seat.name }
        )
      );
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.killSwitchFailedToast'));
    }
  }

  const togglingTakeover = Boolean(seat && togglingSeatId === seat.id);

  async function handleToggleTakeover() {
    if (!seat || togglingSeatId === seat.id) return;
    const targetSeatId = seat.id;
    const next = !(takeover?.isTakenOver ?? false);
    setTogglingSeatId(targetSeatId);
    try {
      const res = await api.setSeatTakeover(targetSeatId, next);
      onApplyTakeover?.(targetSeatId, res.seat, res.seatTakeovers);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.takeoverFailedToast'));
    } finally {
      setTogglingSeatId(prev => (prev === targetSeatId ? null : prev));
    }
  }

  async function handleLaunchWithProxy() {
    if (!seat || launching) return;
    setLaunching(true);
    try {
      const res = await api.launchSeatApp(seat.id);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.launchFailedToast'));
    } finally {
      setLaunching(false);
    }
  }

  async function handleFocusWindow() {
    if (!seat || focusing) return;
    setFocusing(true);
    try {
      const res = await api.focusSeatApp(seat.id);
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.focusFailedToast'));
    } finally {
      setFocusing(false);
    }
  }

  async function handleRestartSeatWithGuard() {
    if (!seat || restarting) return;
    if ((seat.id === 'agy' || seat.id === 'antigravity') && !window.confirm(t('overview.inspector.restartAgyConfirm'))) {
      return;
    }
    setRestarting(true);
    try {
      const res = await api.restartSeatApp(seat.id);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.restartFailedToast'));
    } finally {
      setRestarting(false);
    }
  }

  const seatAccountPlatform = seatIdToAccountPlatform(seat?.id);
  const activeSeatPool = useMemo(() => {
    if (!seatAccountPlatform) return null;
    const found = overview?.platformPools?.find(p => p.platform === seatAccountPlatform);
    if (found) return found;
    if (seatAccountPlatform === 'antigravity' && overview?.accountPool) {
      return {
        platform: 'antigravity',
        displayName: 'Antigravity',
        seatId: 'agy',
        totalCount: overview.accountPool.totalCount,
        activeAccountId: overview.accountPool.activeAccountId,
        activeEmail: overview.accountPool.activeEmail,
        localDetected: Boolean(overview.accountPool.activeEmail),
        accounts: overview.accountPool.accounts
      };
    }
    return null;
  }, [seatAccountPlatform, overview?.platformPools, overview?.accountPool]);

  const seatPlatformAccounts = activeSeatPool?.accounts ?? [];
  const activePlatformAccountId =
    activeSeatPool?.activeAccountId ?? seatPlatformAccounts.find(a => a.isActive)?.id ?? '';
  const activePlatformAccount = useMemo(
    () =>
      seatPlatformAccounts.find(a => a.isActive) ??
      seatPlatformAccounts.find(a => a.id === activePlatformAccountId) ??
      null,
    [seatPlatformAccounts, activePlatformAccountId]
  );
  const agyAccounts = overview?.accountPool?.accounts ?? [];
  const activeAgyAccount = useMemo(
    () => agyAccounts.find(a => a.isActive) ?? null,
    [agyAccounts]
  );

  const platformAccountOptions: SelectOption[] = useMemo(() => {
    return seatPlatformAccounts.map(a => {
      const n = nodes.find(x => x.id === a.boundNodeId);
      const isBanned = a.status === 'banned';
      const norm = normalizeTierBadge(a.planTier || a.quota?.planTier || (a.authMode === 'api_key' ? 'API KEY' : undefined), a.platform);
      const buckets = (a.quota?.buckets ?? []).filter(b => b.period !== 'unlimited');
      const minPct = buckets.length > 0 ? Math.min(...buckets.map(b => b.remainingPercent)) : null;
      const tierShort = norm ? norm.text.replace(/^★\s*/, '') : '';
      const tag = isBanned
        ? t('overview.inspector.accountBannedTag')
        : tierShort && minPct !== null
          ? `${tierShort} · ${minPct}%`
          : (tierShort || (minPct !== null ? `${minPct}%` : undefined));
      return {
        value: a.id,
        label: maskEmail(a.email, privacyMode),
        sublabel: isBanned
          ? t('overview.inspector.accountBannedSub')
          : `${a.label ? `${a.label} · ` : ''}${n ? translateNodeName(n.name) : t('overview.inspector.accountFollowSeatDefault')}`,
        tag,
        dotColor: (isBanned || a.status === 'revoked') ? '#F27973' : (a.isActive ? '#34D399' : '#6C78FF')
      };
    });
  }, [seatPlatformAccounts, nodes, privacyMode, t, translateNodeName]);

  async function handleQuickSwitchAccount(accountId: string) {
    if (!seatAccountPlatform || !accountId || switchingAccount || accountId === activePlatformAccountId) return;
    const target = seatPlatformAccounts.find(a => a.id === accountId);
    if (target?.status === 'banned') {
      onToast(t('overview.inspector.accountBannedToast'));
      return;
    }
    let forceSwitch = false;
    if (target) {
      const routeRisk = evaluateAccountRouteRisk(target, seat, nodes);
      if (routeRisk.needsPreSwitchConfirm && routeRisk.effectiveNode) {
        const nodeLabel = translateNodeName(routeRisk.effectiveNode.name);
        const ep = formatNodeEndpoint(routeRisk.effectiveNode, privacyMode);
        const nodeDisplay = ep ? `${nodeLabel} (${ep})` : nodeLabel;
        const tip = routeRisk.isExplicitNode
          ? t('accountsAgy.confirm.offlineExclusiveNode', { node: nodeDisplay })
          : t('accountsAgy.confirm.offlineSeatNoFallback', { node: nodeDisplay });
        if (!window.confirm(tip)) {
          onToast(tip);
          return;
        }
        forceSwitch = true;
      }
    }
    setSwitchingAccount(true);
    try {
      if (seatAccountPlatform === 'antigravity') {
        onToast(t('overview.inspector.switchingAgyToast'));
        const res = await api.switchAgyAccount(accountId, { autoRestart: true, syncSeatNode: true, forceSwitch });
        await onReload();
        onToast(maskSensitiveText(translateBackend(res.message), privacyMode));
      } else {
        const shouldCloseIde = ['cursor', 'windsurf', 'trae', 'codebuddy'].includes(seatAccountPlatform);
        onToast(t('overview.inspector.switchingPlatformToast', { platform: activeSeatPool?.displayName ?? seatAccountPlatform }));
        const res = await api.switchPlatformAccount(seatAccountPlatform, accountId, {
          syncSeatNode: true,
          launchTerminal: false,
          closeRunningApp: shouldCloseIde,
          forceSwitch
        });
        await onReload();
        onToast(maskSensitiveText(translateBackend(res.message), privacyMode));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.switchAccountFailedToast'));
    } finally {
      setSwitchingAccount(false);
    }
  }

  async function handleCopyEnv() {
    if (!seat) return;
    const cmd = overview?.os === 'mac'
      ? `export HTTPS_PROXY="http://127.0.0.1:${seat.localPort}" ALL_PROXY="socks5h://127.0.0.1:${seat.localPort}"`
      : `$env:HTTPS_PROXY="http://127.0.0.1:${seat.localPort}"; $env:ALL_PROXY="socks5h://127.0.0.1:${seat.localPort}"`;
    await navigator.clipboard?.writeText(cmd);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
    onToast(t('overview.inspector.copiedEnvToast', { seat: seat.name, port: seat.localPort }));
  }

  async function handleVerifyTunnelOrNode() {
    if (!seat || verifying) return;
    setVerifying(true);
    try {
      if (seat.enabled) {
        onToast(t('overview.inspector.verifyingTunnelToast', { port: seat.localPort }));
        const res = await api.verifySeatTunnel(seat.id);
        await onReload();
        const localizedMsg = translateBackend(res.message);
        const safeMsg = privacyMode && res.exitIp && res.exitIp !== '—'
          ? localizedMsg.split(res.exitIp).join(maskIp(res.exitIp, true))
          : localizedMsg;
        onToast(safeMsg);
      } else if (bound) {
        onToast(t('overview.inspector.verifyingNodeToast', { node: translateNodeName(bound.name) }));
        const res = await api.verifyNode(bound.id);
        await onReload();
        onToast(res.status === 'online'
          ? t('overview.inspector.verifyNodePassToast', { ip: maskIp(res.exitIp, privacyMode), ms: res.latencyMs ?? 1 })
          : t('overview.inspector.verifyNodeFailToast', { reason: translateBackend(res.ispSummary) }));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.inspector.verifyTimeoutToast'));
      void onReload();
    } finally {
      setVerifying(false);
    }
  }

  const quotaSummary = overview?.quotaSummary ?? null;
  const seatQuotaCard = quotaSummary?.activeAgents.find(a => a.seatId === seat?.id);
  const isAgySeat = seat?.id === 'agy' || seat?.id === 'antigravity';
  const effectivePlanTier =
    activePlatformAccount?.planTier ||
    activePlatformAccount?.quota?.planTier ||
    (activePlatformAccount?.authMode === 'api_key' ? 'API KEY' : null) ||
    (isAgySeat ? (activeAgyAccount?.planTier || activeAgyAccount?.quota?.planTier) : null) ||
    seatQuotaCard?.planBadge ||
    null;
  const directBindText = overview?.os === 'mac' ? 'IP_BOUND_IF' : 'IP_UNICAST_IF';
  const totalBytes = (snap?.bytesTx ?? 0) + (snap?.bytesRx ?? 0);

  const isGeminiDesktopSeat = seat?.id?.split(':inst:')[0].toLowerCase() === 'gemini-desktop';
  const geminiIsModeA = translateTakeoverModeWithLocale(takeover?.modeSummary, 'en').includes('Mode A');
  const seatPort = seat?.localPort ?? '';

  let takeoverDotClass = 'idle';
  let takeoverHintText = t('overview.inspector.takeoverHintListenOnly');
  if (isGeminiDesktopSeat) {
    if (takeover?.isTakenOver) {
      takeoverDotClass = 'ok';
      takeoverHintText = geminiIsModeA
        ? t('overview.inspector.takeoverHintGeminiModeAActive', { port: seatPort })
        : t('overview.inspector.takeoverHintGeminiModeBActive', { port: seatPort });
    } else if (takeover?.isProcessRunning && totalBytes === 0) {
      takeoverDotClass = 'warn';
      takeoverHintText = t('overview.inspector.takeoverHintGeminiRunning', { port: seatPort });
    } else {
      takeoverHintText = geminiIsModeA
        ? t('overview.inspector.takeoverHintGeminiModeAIdle')
        : t('overview.inspector.takeoverHintGeminiModeBIdle', { port: seatPort });
    }
  } else if (takeover?.isTakenOver) {
    takeoverDotClass = 'ok';
    takeoverHintText = totalBytes === 0 && takeover.isProcessRunning
      ? t('overview.inspector.takeoverHintTakenOverRestart', { seat: seat?.name ?? '', port: seatPort })
      : t('overview.inspector.takeoverHintTakenOverActive', { port: seatPort });
  } else if (takeover?.isProcessRunning && totalBytes === 0) {
    takeoverDotClass = 'warn';
    takeoverHintText = t('overview.inspector.takeoverHintRunningUnproxied', { port: seatPort });
  } else if (!seat?.enabled) {
    takeoverHintText = t('overview.inspector.takeoverHintSeatDisabled');
  }

  return (
    <aside className="right-inspector" aria-label={t('overview.inspector.asideAria')}>
      {/* 右上角集成无边框原生窗口三键 */}
      <div
        className="inspector-win-bar"
        onMouseDown={startWindowDrag}
        onDoubleClick={toggleWindowMaximizeOnDoubleClick}
      >
        <span className="num" style={{ fontSize: 10.5, color: 'var(--insp-sub)', letterSpacing: '0.03em' }}>
          v{project.version} · <span className="mono">{directBindText}</span>
        </span>
        <div className="win-ctrl-group" data-no-drag="true">
          <button
            type="button"
            className="win-ctrl-btn"
            title={t('overview.inspector.winMinimizeTitle')}
            aria-label={t('overview.inspector.winMinimizeAria')}
            onClick={() => sendWindowCommand({ type: 'window:minimize' })}
          >
            <WinMinIcon />
          </button>
          <button
            type="button"
            className="win-ctrl-btn"
            title={maximized ? t('overview.inspector.winRestoreTitle') : t('overview.inspector.winMaximizeTitle')}
            aria-label={t('overview.inspector.winMaxRestoreAria')}
            onClick={() => sendWindowCommand({ type: 'window:toggleMaximize' })}
          >
            <WinMaxIcon maximized={maximized} />
          </button>
          <button
            type="button"
            className="win-ctrl-btn close"
            title={t('overview.inspector.winCloseToTrayTitle')}
            aria-label={t('overview.inspector.winCloseToTrayAria')}
            onClick={() => sendWindowCommand({ type: 'window:hideToTray' })}
          >
            <WinCloseIcon />
          </button>
        </div>
      </div>

      {/* 选中 AI 席位规格检视区 */}
      <div className="inspector-spec-body">
        {seat ? (
          <div key={seat.id} className="inspector-swap-anim" style={{ display: 'flex', flexDirection: 'column', gap: 11 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: 10 }}>
              <div style={{ minWidth: 0 }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 7, flexWrap: 'wrap' }}>
                  <h2 style={{ fontSize: 18, fontWeight: 700, color: 'var(--insp-title)', letterSpacing: '-0.02em', lineHeight: 1.25 }}>
                    {seat.name}
                  </h2>
                  <TierBadge tier={effectivePlanTier} provider={seat.id} size="sm" />
                </div>
                <div className="num" style={{ fontSize: 11.5, color: 'var(--insp-sub)', marginTop: 3 }}>
                  <span className="mono">127.0.0.1:{seat.localPort}</span> · {seat.enabled ? t('overview.inspector.portListening') : t('overview.inspector.portPaused')}
                </div>
              </div>
              <label className="nordic-switch" title={t('overview.inspector.toggleSeatTooltip')}>
                <input
                  type="checkbox"
                  checked={seat.enabled}
                  onChange={e => handleToggleSeat(e.target.checked)}
                />
                <span className="nordic-slider" />
              </label>
            </div>

            {/* 全宽状态感知主操作按钮（第一视觉焦点：未运行→专线启动 / 已运行→唤起窗口+重启 / 未接管→重启切入 / CLI→新开终端） */}
            {(() => {
              const baseSeatId = seat.id.split(':inst:')[0].toLowerCase();
              const isCli = CLI_SEAT_IDS.has(baseSeatId);
              const isRunning = Boolean(takeover?.isProcessRunning);
              const isProxied = Boolean(takeover?.isTakenOver && seat.enabled);

              if (isCli) {
                return (
                  <div className="smart-cta-group">
                    <button
                      type="button"
                      className="smart-cta-btn tone-indigo"
                      disabled={launching}
                      title={t('overview.inspector.cliLaunchTooltip', { port: seat.localPort })}
                      onClick={handleLaunchWithProxy}
                    >
                      <PlayLaunchIcon size={13} />
                      <span>{launching ? t('overview.inspector.cliLaunchingBtn') : t('overview.inspector.cliLaunchBtn', { port: seat.localPort })}</span>
                    </button>
                    <button
                      type="button"
                      className="smart-cta-icon-btn"
                      title={t('overview.inspector.copyEnvTooltip')}
                      onClick={handleCopyEnv}
                    >
                      {copied ? <CheckTinyIcon size={13} /> : <CopyIcon size={13} />}
                    </button>
                  </div>
                );
              }

              if (!isRunning) {
                return (
                  <div className="smart-cta-group">
                    <button
                      type="button"
                      className="smart-cta-btn tone-indigo"
                      disabled={launching}
                      title={t('overview.inspector.appLaunchTooltip', { port: seat.localPort, seat: seat.name })}
                      onClick={handleLaunchWithProxy}
                    >
                      <PlayLaunchIcon size={13} />
                      <span>{launching ? t('overview.inspector.appLaunchingBtn', { seat: seat.name }) : t('overview.inspector.appLaunchBtn', { seat: seat.name, port: seat.localPort })}</span>
                    </button>
                  </div>
                );
              }

              if (isProxied) {
                return (
                  <div className="smart-cta-group">
                    <button
                      type="button"
                      className="smart-cta-btn tone-emerald"
                      disabled={focusing}
                      title={t('overview.inspector.appFocusTooltip', { seat: seat.name })}
                      onClick={handleFocusWindow}
                    >
                      <span>{focusing ? t('overview.inspector.appFocusingBtn') : t('overview.inspector.appFocusBtn', { seat: seat.name })}</span>
                    </button>
                    <button
                      type="button"
                      className="smart-cta-icon-btn"
                      disabled={restarting}
                      title={t('overview.inspector.appRestartTooltip', { seat: seat.name, port: seat.localPort })}
                      onClick={handleRestartSeatWithGuard}
                    >
                      <RefreshSpinIcon size={13} spinning={restarting} />
                    </button>
                  </div>
                );
              }

              return (
                <div className="smart-cta-group">
                  <button
                    type="button"
                    className="smart-cta-btn tone-amber"
                    disabled={restarting}
                    title={t('overview.inspector.appRestartTakeoverTooltip', { seat: seat.name, port: seat.localPort })}
                    onClick={handleRestartSeatWithGuard}
                  >
                    <RefreshSpinIcon size={13} spinning={restarting} />
                    <span>{restarting ? t('overview.inspector.appRestartingBtn') : t('overview.inspector.appRestartTakeoverBtn', { port: seat.localPort })}</span>
                  </button>
                  <button
                    type="button"
                    className="smart-cta-icon-btn"
                    disabled={focusing}
                    title={t('overview.inspector.appFocusExistingTooltip', { seat: seat.name })}
                    aria-label={t('overview.inspector.appFocusBtn', { seat: seat.name })}
                    onClick={handleFocusWindow}
                  >
                    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
                      <rect x="2" y="2.5" width="12" height="11" rx="2" stroke="currentColor" strokeWidth="1.5" />
                      <path d="M2 5.8h12" stroke="currentColor" strokeWidth="1.4" />
                    </svg>
                  </button>
                </div>
              );
            })()}

            {/* 第一屏高显眼「一键接管 / 已接管」独立通栏操作条（替代原埋在参数表中的 24px 小按钮） */}
            <button
              type="button"
              disabled={togglingTakeover}
              className={`takeover-cta-bar ${takeover?.isTakenOver ? 'is-on' : 'is-off'}`}
              title={takeover?.statusHint ? translateBackend(takeover.statusHint) : t('overview.inspector.takeoverBarTooltip')}
              onClick={handleToggleTakeover}
            >
              <span className="takeover-cta-left">
                <PlugTakeoverIcon size={14} />
                <span className="takeover-cta-label">
                  {togglingTakeover
                    ? t('overview.inspector.takeoverProcessing')
                    : (takeover?.isTakenOver
                        ? t('overview.inspector.takeoverActiveLabel', { seat: seat.name })
                        : t('overview.inspector.takeoverInactiveLabel', { seat: seat.name }))}
                </span>
              </span>
              <span className="takeover-cta-pill">
                {togglingTakeover ? '...' : (takeover?.isTakenOver ? t('overview.inspector.takeoverRestorePill') : t('overview.inspector.takeoverEnablePill'))}
              </span>
            </button>

            <div>
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                <span className="inspector-kicker">
                  {throughputMode === 'realtime' ? t('overview.inspector.throughputRealtimeKicker') : t('overview.inspector.throughputCumulativeKicker')}
                </span>
                <div className="inspector-mode-switch" role="group" aria-label={t('overview.inspector.throughputSwitchAria')}>
                  <button
                    type="button"
                    className={`inspector-mode-btn ${throughputMode === 'realtime' ? 'active' : ''}`}
                    onClick={() => onChangeThroughputMode('realtime')}
                  >
                    {t('overview.inspector.throughputRealtimeBtn')}
                  </button>
                  <button
                    type="button"
                    className={`inspector-mode-btn ${throughputMode === 'cumulative' ? 'active' : ''}`}
                    onClick={() => onChangeThroughputMode('cumulative')}
                  >
                    {t('overview.inspector.throughputCumulativeBtn')}
                  </button>
                </div>
              </div>

              <div
                className="inspector-big-metric num"
                style={{ cursor: 'pointer' }}
                title={t('overview.inspector.throughputToggleTooltip')}
                onClick={() => onChangeThroughputMode(throughputMode === 'realtime' ? 'cumulative' : 'realtime')}
              >
                {throughputMode === 'realtime'
                  ? `↑ ${formatRate(snap?.bytesTxPerSec ?? 0)} / ↓ ${formatRate(snap?.bytesRxPerSec ?? 0)}`
                  : `↑ ${formatBytes(snap?.bytesTx ?? 0)} / ↓ ${formatBytes(snap?.bytesRx ?? 0)}`}
              </div>

              <div className="inspector-takeover-sub" title={takeover?.statusHint ? translateBackend(takeover.statusHint) : ''}>
                <span className={`inspector-takeover-dot ${takeoverDotClass}`} />
                <span className="num">
                  {throughputMode === 'realtime' && totalBytes > 0
                    ? t('overview.inspector.throughputCumulativeSub', { tx: formatBytes(snap?.bytesTx ?? 0), rx: formatBytes(snap?.bytesRx ?? 0) })
                    : takeoverHintText}
                </span>
              </div>
            </div>

            {/* 按软件服务商自动适配的官方 5h / 7d 实时用量同步卡（全平台账号池联动） */}
            {(() => {
              const livePlatformBuckets = (() => {
                if (!activePlatformAccount) return [];
                if (seatAccountPlatform === 'antigravity' || seatAccountPlatform === 'gemini-cli') {
                  return normalizeAgyQuotaBuckets(activePlatformAccount.quota).buckets;
                }
                return activePlatformAccount.quota?.buckets ?? [];
              })();
              const hasManagedLiveBuckets = livePlatformBuckets.length > 0;
              const seatWindows = seatQuotaCard?.windows ?? [];
              const hasTelemetry = Boolean(
                seatQuotaCard && (
                  seatQuotaCard.todayTokens > 0 ||
                  (seatQuotaCard.todayRequests ?? 0) > 0 ||
                  seatQuotaCard.creditsBadge
                )
              );

              if (!hasManagedLiveBuckets && seatWindows.length === 0 && !hasTelemetry) {
                return null;
              }

              const seatLower = seat.id.toLowerCase();
              const managedQuotaSuffix = seatAccountPlatform === 'cursor'
                ? t('overview.inspector.quotaSuffixMonthly')
                : seatAccountPlatform === 'copilot'
                  ? t('overview.inspector.quotaSuffixPremiumReq')
                  : seatAccountPlatform === 'kiro' || seatAccountPlatform === 'windsurf'
                    ? t('overview.inspector.quotaSuffixCredits')
                    : seatAccountPlatform === 'zed'
                      ? t('overview.inspector.quotaSuffixAiUsage')
                      : seatAccountPlatform === 'trae'
                        ? t('overview.inspector.quotaSuffixFastReq')
                        : seatAccountPlatform === 'codebuddy'
                          ? t('overview.inspector.quotaSuffixResourcePack')
                          : t('overview.inspector.quotaSuffixOfficial5h7d');
              const providerTitle = hasManagedLiveBuckets
                ? `${activePlatformAccount?.quota?.planLabel || activeSeatPool?.displayName || seat.name} · ${managedQuotaSuffix}`
                : seatLower === 'chatgpt' || seatLower === 'codex'
                  ? `Codex · ${t('overview.inspector.quotaSuffixOfficial5h7d')}`
                  : seatLower === 'claude'
                    ? `Claude · ${t('overview.inspector.quotaSuffixOfficial5h7d')}`
                    : seatLower === 'cursor'
                      ? `Cursor · ${t('overview.inspector.quotaSuffixMonthly')}`
                      : seatLower.includes('copilot') || seatLower === 'vscode'
                        ? `Copilot · ${t('overview.inspector.quotaSuffixPremiumReq')}`
                        : seatLower === 'kiro'
                          ? `Kiro · ${t('overview.inspector.quotaSuffixCredits')}`
                          : seatLower === 'windsurf'
                            ? `Windsurf · ${t('overview.inspector.quotaSuffixCredits')}`
                            : seatLower === 'zed'
                              ? `Zed · ${t('overview.inspector.quotaSuffixAiUsage')}`
                              : seatLower === 'trae'
                                ? `Trae · ${t('overview.inspector.quotaSuffixFastReq')}`
                                : seatLower === 'codebuddy'
                                  ? `CodeBuddy · ${t('overview.inspector.quotaSuffixResourcePack')}`
                                  : `${seat.name} · 5h / 7d`;

              const agyRefreshMin = overview?.preferences?.accountQuotaRefreshMinutes ?? 5;
              const smartRealtime = overview?.preferences?.accountQuotaSmartRealtime !== false && agyRefreshMin > 0;
              const refreshTag = smartRealtime
                ? t('overview.inspector.quotaRefreshSmart')
                : (agyRefreshMin > 0
                    ? t('overview.inspector.quotaRefreshEveryMin', { mins: agyRefreshMin })
                    : t('overview.inspector.quotaRefreshManual'));
              const managedSyncHint = (() => {
                const iso = activePlatformAccount?.quota?.fetchedAt ?? activePlatformAccount?.lastRefreshedAt;
                if (!iso) return refreshTag;
                const ts = Date.parse(iso);
                if (!Number.isFinite(ts)) {
                  return smartRealtime
                    ? t('overview.inspector.quotaRefreshSmart')
                    : (agyRefreshMin > 0
                        ? t('overview.inspector.quotaRefreshEveryMin', { mins: agyRefreshMin })
                        : t('common.quotaTime.realtime'));
                }
                const mins = Math.max(0, Math.floor((Date.now() - ts) / 60000));
                const age = mins < 1
                  ? t('overview.inspector.quotaAgeJustNow')
                  : mins < 60
                    ? t('overview.inspector.quotaAgeMins', { mins })
                    : t('overview.inspector.quotaAgeHours', { hours: Math.floor(mins / 60) });
                return agyRefreshMin > 0 ? `${age} · ${refreshTag}` : age;
              })();

              const sourceLabel = hasManagedLiveBuckets
                ? managedSyncHint
                : seatQuotaCard?.sourceKind === 'oauth_api'
                  ? (seatLower === 'chatgpt' || seatLower === 'codex' ? 'wham/usage' : t('overview.inspector.quotaSourceOAuth'))
                  : seatQuotaCard?.sourceKind === 'external_cli'
                    ? t('overview.inspector.quotaSourceCli')
                    : seatQuotaCard?.sourceKind === 'native_log'
                      ? t('overview.inspector.quotaSourceNativeLog')
                      : t('overview.inspector.quotaSourceLocal');

              const showFooter = Boolean(
                seatQuotaCard && (
                  seatQuotaCard.todayTokens > 0 ||
                  (seatQuotaCard.todayRequests ?? 0) > 0 ||
                  seatQuotaCard.creditsBadge
                )
              );

              return (
                <div className="insp-provider-quota">
                  <div className="ipq-head">
                    <span className="ipq-provider-tag">{providerTitle}</span>
                    <span className="ipq-source mono">{sourceLabel}</span>
                  </div>

                  {hasManagedLiveBuckets ? (
                    <div className={`ipq-bars ${livePlatformBuckets.length === 1 ? 'single' : ''}`}>
                      {livePlatformBuckets.slice(0, 4).map((b, bIdx) => {
                        const isBlocked = Boolean(b.blockedByWeekly);
                        const isUnlimited = b.period === 'unlimited';
                        const shortLabel = CANONICAL_AGY_BUCKET_META[b.key]?.shortLabel ?? translateBackend(b.label.replace(/\s*·\s*/g, ' '));
                        const resetMeta = formatQuotaBucketResetLabel(
                          b,
                          activePlatformAccount?.quota?.fetchedAt,
                          Date.now(),
                          locale
                        );
                        const shortReset = isUnlimited
                          ? t('overview.inspector.quotaUnlimitedShort')
                          : (b.resetAt && b.remainingPercent < 100
                              ? formatCompactWindowReset(b.resetAt)
                              : translateBackend(resetMeta.text)) || t('common.quotaTime.realtime');
                        const spanFull = livePlatformBuckets.length === 3 && bIdx === 2;
                        return (
                          <div key={b.key} className={`q-cell ${isBlocked ? 'is-blocked' : ''} ${spanFull ? 'span-full' : ''}`}>
                            <div className="q-metric-top">
                              <span className="q-name">{shortLabel}</span>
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
                                  ? t('overview.inspector.quotaWeeklyExhausted')
                                  : isUnlimited
                                    ? t('overview.inspector.quotaUnlimited')
                                    : t('overview.inspector.quotaRemainShort')}
                              </span>
                              {!isBlocked && <span className="mono cell-ellipsis">{shortReset}</span>}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : seatWindows.length > 0 ? (
                    <div className={`ipq-bars ${seatWindows.length === 1 ? 'single' : ''}`}>
                      {seatWindows.slice(0, 2).map(w => {
                        const usedPct = w.usedPercent != null ? Math.max(0, Math.min(100, Math.round(w.usedPercent))) : null;
                        // 识别 Codex 原生剩余百分比格式（兼容中文「余 XX%」和 codex- 窗口键）
                        const isRemainMode = w.key.startsWith('codex-') || w.usedDisplay.startsWith('\u4f59 ');
                        const barPct = usedPct != null ? (isRemainMode ? Math.max(0, 100 - usedPct) : usedPct) : null;
                        const cleanUsedDisplay = translateBackend(w.usedDisplay.replace(/\s*Tokens$/i, ''));
                        const topRight = isRemainMode && barPct != null
                          ? `${barPct}%`
                          : (usedPct != null ? `${usedPct}%` : cleanUsedDisplay);
                        const shortSub =
                          formatCompactWindowReset(w.resetsAt) ||
                          (w.subDisplay
                            ? translateBackend(w.subDisplay)
                            : (w.isNativeServerPercent
                                ? t('overview.inspector.quotaSourceOfficialShort')
                                : t('overview.inspector.quotaSourceLocalShort')));
                        return (
                          <div key={w.key} className="q-cell">
                            <div className="q-metric-top">
                              <span className="q-name">{translateBackend(w.label)}</span>
                              <span className={`q-pct ${w.tone}`}>{topRight}</span>
                            </div>
                            {barPct != null && (
                              <div className="q-track">
                                <div
                                  className={`q-fill ${w.tone}`}
                                  style={{ width: `${Math.max(barPct > 0 ? 3 : 0, barPct)}%` }}
                                />
                              </div>
                            )}
                            <div className="q-sub">
                              <span className="cell-ellipsis">
                                {isRemainMode ? t('overview.inspector.quotaRemainingLabel') : cleanUsedDisplay}
                              </span>
                              <span className="mono cell-ellipsis">{shortSub}</span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : null}

                  {showFooter && seatQuotaCard && (
                    <div className="ipq-foot num">
                      <span>
                        {seatQuotaCard.todayTokens > 0
                          ? (seatQuotaCard.todayRequests
                              ? t('overview.inspector.quotaTodayWithReq', {
                                  tokens: formatCompactTokens(seatQuotaCard.todayTokens),
                                  requests: seatQuotaCard.todayRequests
                                })
                              : t('overview.inspector.quotaTodayTokens', {
                                  tokens: formatCompactTokens(seatQuotaCard.todayTokens)
                                }))
                          : (seatQuotaCard.creditsBadge
                              ? translateBackend(seatQuotaCard.creditsBadge)
                              : t('overview.inspector.quotaSyncing'))}
                      </span>
                      <span style={{ color: (seatQuotaCard.todayCacheSavedUsd > 0 || seatQuotaCard.creditsBadge) ? 'var(--insp-latency-ok)' : 'var(--insp-sub)' }}>
                        {seatQuotaCard.todayCacheSavedUsd > 0
                          ? t('overview.inspector.quotaCacheSaved', { amount: seatQuotaCard.todayCacheSavedUsd.toFixed(2) })
                          : seatQuotaCard.creditsBadge
                            ? translateBackend(seatQuotaCard.creditsBadge)
                            : seatQuotaCard.todayCostUsd > 0
                              ? t('overview.inspector.quotaEstCost', { amount: seatQuotaCard.todayCostUsd.toFixed(2) })
                              : ''}
                      </span>
                    </div>
                  )}
                </div>
              );
            })()}

            {seatQuotaCard && (seatQuotaCard.latestContextTokens ?? 0) > 0 && (() => {
              const ctxTokens = seatQuotaCard.latestContextTokens ?? 0;
              const ctxCap = ctxTokens > 512_000 ? 1_000_000 : 512_000;
              const ctxCapLabel = ctxCap === 1_000_000 ? '1M' : '512K';
              const ctxPct = Math.min(100, Math.round((ctxTokens * 100) / ctxCap));
              const ctxTone = ctxPct >= 85 ? 'critical' : (ctxPct >= 65 ? 'warn' : 'indigo');
              const usedCompact = formatCompactTokens(ctxTokens);
              const leftLabel = t('overview.inspector.contextLabel', { used: usedCompact, cap: ctxCapLabel });
              return (
              <div
                className="insp-quota-strip"
                title={t('overview.inspector.contextTooltip', { used: usedCompact, cap: ctxCapLabel, pct: ctxPct })}
              >
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 10.5, gap: 6 }}>
                  <span className="cell-ellipsis num" style={{ color: 'var(--insp-val)', fontWeight: 600 }}>
                    {leftLabel}
                  </span>
                  <span
                    className="num nowrap"
                    style={{
                      fontWeight: 600,
                      color: ctxTone === 'critical'
                        ? 'var(--insp-latency-err)'
                        : (ctxTone === 'warn' ? 'var(--accent-amber-text)' : 'var(--insp-sub)')
                    }}
                  >
                    {ctxPct}%
                  </span>
                </div>
                <div className="meter-track" style={{ height: 4 }}>
                  <div
                    className={`meter-fill tone-${ctxTone}`}
                    style={{ width: `${Math.max(ctxPct > 0 ? 6 : 0, ctxPct)}%` }}
                  />
                </div>
              </div>
              );
            })()}

            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {(() => {
                const seatRisk = overview?.seatRiskAlerts?.find(a => a.seatId === seat.id);
                if (!seatRisk || seatRisk.level === 'ok') return null;
                const localizedRiskTooltip = [...seatRisk.reasons, seatRisk.timezoneMismatchHint]
                  .filter(Boolean)
                  .map(line => translateBackend(line))
                  .join('\n');
                const localizedRiskSummary = translateBackend(
                  seatRisk.summary || seatRisk.reasons[0] || seatRisk.timezoneMismatchHint
                );
                return (
                  <div className={`insp-risk-banner ${seatRisk.level === 'critical' ? 'is-critical' : 'is-warn'}`}>
                    <div style={{ display: 'flex', alignItems: 'flex-start', gap: 5, minWidth: 0 }}>
                      <span style={{ flexShrink: 0, display: 'inline-flex', marginTop: 2 }}>
                        <AlertTriangleIcon size={12} />
                      </span>
                      <span style={{ lineHeight: 1.35 }} title={localizedRiskTooltip}>
                        {localizedRiskSummary}
                      </span>
                    </div>
                    {seatRisk.recommendedNodeId && (
                      <button
                        type="button"
                        className="btn-pill btn-indigo btn-sm btn-tbl"
                        style={{ flexShrink: 0, height: 22, padding: '0 8px', fontSize: 10.5 }}
                        title={t('overview.inspector.switchCleanNodeTooltip', { node: translateNodeName(seatRisk.recommendedNodeName ?? '') })}
                        onClick={() => void handleBindNode(seatRisk.recommendedNodeId!)}
                      >
                        {t('overview.inspector.switchCleanNodeBtn', { score: seatRisk.recommendedNodeScore ?? '' })}
                      </button>
                    )}
                  </div>
                );
              })()}
              {seat.hasNodeDrift && (
                <div className="insp-drift-banner">
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                    <AlertTriangleIcon size={12} />
                    <span>{t('overview.inspector.driftBannerText')}</span>
                  </span>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    style={{ height: 22, padding: '0 8px', fontSize: 10.5 }}
                    onClick={handleAckDrift}
                  >
                    {t('common.actions.confirm')}
                  </button>
                </div>
              )}

              {seatAccountPlatform && seatPlatformAccounts.length > 0 && (
                <div className="spec-row">
                  <span className="spec-key">{t('overview.inspector.specAccount')}</span>
                  <CustomSelect
                    variant="light"
                    size="sm"
                    minMenuWidth={240}
                    value={activePlatformAccountId}
                    options={platformAccountOptions}
                    onChange={id => void handleQuickSwitchAccount(id)}
                    ariaLabel={t('overview.inspector.specAccountAria', { platform: activeSeatPool?.displayName ?? seat.name })}
                  />
                </div>
              )}

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specExitNode')}</span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.boundNodeId ?? ''}
                  options={nodeOptions}
                  onChange={handleBindNode}
                  ariaLabel={t('overview.inspector.specExitNodeAria')}
                />
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specRelay')}</span>
                {isDirectPhysicalBound ? (
                  <span className="spec-val" style={{ color: '#94A3B8', fontSize: 12 }}>
                    {t('overview.inspector.relayNotNeeded')}
                  </span>
                ) : (
                  <CustomSelect
                    variant="light"
                    size="sm"
                    minMenuWidth={252}
                    value={seat.relayNodeId ?? ''}
                    options={relayOptions}
                    onChange={handleBindRelay}
                    ariaLabel={t('overview.inspector.specRelayAria')}
                  />
                )}
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specFallback')}</span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.fallbackNodeId ?? ''}
                  options={fallbackOptions}
                  onChange={handleBindFallback}
                  ariaLabel={t('overview.inspector.specFallbackAria')}
                />
              </div>

              <div className="spec-row">
                <span className="spec-key" title={t('overview.inspector.specDevSplitTooltip')}>
                  {t('overview.inspector.specDevSplit')}
                </span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.devSplitNodeId ?? ''}
                  options={devSplitOptions}
                  onChange={handleBindDevSplit}
                  ariaLabel={t('overview.inspector.specDevSplitAria')}
                />
              </div>

              {relayMissingOrDisabled && (
                <div
                  className="insp-drift-banner"
                  style={{ padding: '5px 9px' }}
                  title={t('overview.inspector.relayUnavailableTooltip')}
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    {t('overview.inspector.relayUnavailablePrefix')}
                    <strong>{t('overview.inspector.relayUnavailableStrong')}</strong>
                  </span>
                </div>
              )}

              {!relayMissingOrDisabled && isDoubleHopConfigured && !isFailoverRoute && (
                <div
                  className="insp-route-banner"
                  style={{ padding: '5px 9px' }}
                  title={displayExpectedRouteLabel}
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    {isDoubleHopRoute
                      ? t('overview.inspector.doubleHopActivePrefix')
                      : (bound?.requiresSidecarEngine
                          ? t('overview.inspector.doubleHopDetourReadyPrefix')
                          : t('overview.inspector.doubleHopConfiguredPrefix'))}
                    <strong className="mono">{displayExpectedRouteLabel}</strong>
                  </span>
                </div>
              )}

              {!relayMissingOrDisabled && isFailoverRoute && snap?.effectiveNodeName && (
                <div
                  className="insp-drift-banner"
                  style={{ padding: '5px 9px' }}
                  title={displayEffectiveNodeName}
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    {t('overview.inspector.failoverActivePrefix')}
                    <strong className="mono">{displayEffectiveNodeName}</strong>
                  </span>
                </div>
              )}

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specExitIp')}</span>
                <span className="spec-val num">{maskIp(bound?.exitIp, privacyMode)}</span>
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specCountryGuard')}</span>
                <div style={{ display: 'flex', alignItems: 'center', gap: 5, minWidth: 0 }}>
                  <div style={{ flex: 1, minWidth: 0 }}>
                    <CustomSelect
                      variant="light"
                      size="sm"
                      minMenuWidth={228}
                      value={seat.expectedCountryCode ?? ''}
                      options={countryGuardOptions}
                      onChange={handleExpectedCountryChange}
                      ariaLabel={t('overview.inspector.specCountryGuardAria')}
                    />
                  </div>
                  <button
                    type="button"
                    className="inspector-mini-btn off"
                    style={{ padding: '0 7px', flexShrink: 0 }}
                    disabled={checkingCountry}
                    title={lastCountryCheck?.reason ? translateBackend(lastCountryCheck.reason) : t('overview.inspector.checkCountryTooltip')}
                    onClick={handleCheckCountryNow}
                  >
                    <GlobeGuardIcon size={11} />
                    <span>{checkingCountry ? t('overview.inspector.checkCountryBusy') : (lastCountryCheck?.observedCountry ?? t('overview.inspector.checkCountryBtn'))}</span>
                  </button>
                </div>
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specLatencyStatus')}</span>
                <span
                  className="spec-val num"
                  style={{ color: bound?.status === 'offline' ? 'var(--insp-latency-err)' : (bound?.latencyMs ? 'var(--insp-latency-ok)' : 'var(--insp-latency-idle)') }}
                  title={
                    bound?.jitterMs != null || bound?.lossRatePct != null
                      ? t('overview.inspector.latencyDetailTooltip', { jitter: bound.jitterMs ?? 0, loss: bound.lossRatePct ?? 0 })
                      : undefined
                  }
                >
                  {bound?.latencyMs
                    ? `${bound.latencyMs} ms${bound.jitterMs ? ` · ±${bound.jitterMs}` : ''}${bound.lossRatePct && bound.lossRatePct > 0 ? t('overview.inspector.latencyLossSuffix', { loss: bound.lossRatePct }) : t('overview.inspector.latencyOnlineSuffix')}`
                    : (bound?.status === 'offline' ? t('overview.inspector.statusTimeout') : t('overview.inspector.statusUnverified'))}
                </span>
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specConcurrency')}</span>
                <span className="spec-val num">
                  {t('overview.inspector.concurrencyVal', {
                    active: snap?.activeConnections ?? 0,
                    blocked: snap?.killSwitchBlockedCount ?? 0
                  })}
                </span>
              </div>

              <div className="spec-row">
                <span className="spec-key">{t('overview.inspector.specKillSwitch')}</span>
                <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                  <label className="nordic-switch" title={t('overview.inspector.killSwitchTooltip')}>
                    <input
                      type="checkbox"
                      checked={seat.killSwitchEnabled}
                      onChange={e => handleToggleKillSwitch(e.target.checked)}
                    />
                    <span className="nordic-slider" />
                  </label>
                </div>
              </div>
            </div>

            <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8, marginTop: 2 }}>
              <button
                type="button"
                className="btn-pill btn-sm"
                style={{
                  background: copied ? 'var(--insp-copy-ok-bg)' : 'var(--insp-copy-bg)',
                  color: copied ? 'var(--insp-copy-ok-text)' : 'var(--insp-copy-text)'
                }}
                onClick={handleCopyEnv}
              >
                {copied ? <CheckTinyIcon size={12} /> : <CopyIcon size={13} />}
                <span>{copied ? t('common.actions.copied') : t('overview.inspector.copyEnvShortBtn')}</span>
              </button>
              <button
                type="button"
                className="btn-pill btn-sm"
                disabled={verifying}
                style={{
                  background: 'var(--insp-mode-bg)',
                  color: 'var(--insp-val)',
                  border: '1px solid var(--insp-border)'
                }}
                title={seat.enabled ? t('overview.inspector.verifyTunnelTooltip', { port: seat.localPort }) : t('overview.inspector.verifyNodeTooltip')}
                onClick={handleVerifyTunnelOrNode}
              >
                {verifying ? <RefreshSpinIcon size={13} spinning /> : <RadarVerifyIcon size={13} />}
                <span>{verifying ? t('overview.inspector.verifyingBtn') : (seat.enabled ? t('overview.inspector.verifyTunnelBtn') : t('overview.inspector.verifyNodeBtn'))}</span>
              </button>
            </div>

            <button
              type="button"
              className="btn-pill btn-sm"
              disabled={checkingRisk}
              style={{
                width: '100%',
                marginTop: 2,
                background: 'var(--insp-mode-bg)',
                color: 'var(--insp-val)',
                border: '1px solid var(--insp-border)'
              }}
              title={t('overview.inspector.riskCheckTooltip')}
              onClick={() => void handleRunRiskCheck()}
            >
              {checkingRisk ? <RefreshSpinIcon size={12} spinning /> : <GlobeGuardIcon size={12} />}
              <span>{checkingRisk ? t('overview.inspector.riskCheckingBtn') : t('overview.inspector.riskCheckBtn')}</span>
            </button>

            {riskReport && (
              <div
                style={{
                  borderRadius: 10,
                  border: '1px solid var(--insp-border)',
                  background: 'var(--insp-mode-bg)',
                  padding: '8px 9px',
                  display: 'flex',
                  flexDirection: 'column',
                  gap: 6
                }}
              >
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 11 }}>
                  <span style={{ fontWeight: 700, color: 'var(--insp-val)' }}>
                    {t('overview.inspector.riskReportTitle', {
                      status: riskReport.overall === 'ok'
                        ? t('overview.inspector.riskStatusOk')
                        : (riskReport.overall === 'warn'
                            ? t('overview.inspector.riskStatusWarn')
                            : t('overview.inspector.riskStatusCritical'))
                    })}
                  </span>
                  <button
                    type="button"
                    style={{ border: 'none', background: 'transparent', color: 'var(--insp-sub)', fontSize: 10.5, cursor: 'pointer', padding: 0 }}
                    onClick={() => setRiskReport(null)}
                  >
                    {t('common.actions.hide')}
                  </button>
                </div>
                {riskReport.checks.map(item => {
                  const dotColor = item.status === 'ok' ? '#34D399' : (item.status === 'warn' ? '#FBBF24' : '#F27973');
                  const localizedDetail = translateBackend(item.detail);
                  return (
                    <div
                      key={item.key}
                      style={{
                        borderRadius: 7,
                        padding: '5px 7px',
                        background: 'var(--bg-surface-soft)',
                        border: '1px solid var(--border-subtle)',
                        display: 'flex',
                        flexDirection: 'column',
                        gap: 2
                      }}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 6, fontSize: 10.5 }}>
                        <span style={{ fontWeight: 600, color: 'var(--insp-val)' }}>{translateBackend(item.title)}</span>
                        <span style={{ color: dotColor, fontWeight: 700, flexShrink: 0 }}>
                          {item.status === 'ok'
                            ? t('overview.inspector.riskItemOk')
                            : (item.status === 'warn'
                                ? t('overview.inspector.riskItemWarn')
                                : t('overview.inspector.riskItemCritical'))}
                        </span>
                      </div>
                      <div style={{ fontSize: 10.5, color: dotColor, lineHeight: 1.35 }}>{translateBackend(item.summary)}</div>
                      <div style={{ fontSize: 10, color: 'var(--insp-sub)', lineHeight: 1.35 }}>
                        {privacyMode ? localizedDetail.replace(/\b\d{1,3}(?:\.\d{1,3}){3}\b/g, m => maskIp(m, true)) : localizedDetail}
                      </div>
                      {item.status !== 'ok' && (
                        <div style={{ fontSize: 10, color: 'var(--insp-val)', opacity: 0.88, lineHeight: 1.35 }}>
                          {t('overview.inspector.riskAdvicePrefix', { advice: translateBackend(item.advice) })}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}

            {/* 近期穿透连接实流审计（零正文隐私，仅域名/路由/字节） */}
            <div>
              <button
                type="button"
                style={{
                  width: '100%',
                  border: 'none',
                  background: 'transparent',
                  padding: '2px 0',
                  display: 'flex',
                  justifyContent: 'space-between',
                  alignItems: 'center',
                  cursor: 'pointer',
                  fontSize: 11,
                  fontWeight: 600,
                  color: 'var(--insp-sub)'
                }}
                onClick={() => setShowConnections(v => !v)}
              >
                <span>{t('overview.inspector.recentAuditTitle', { count: recentConns.length })}</span>
                <span>{showConnections ? t('overview.inspector.collapseArrow') : t('overview.inspector.expandArrow')}</span>
              </button>
              {showConnections && (
                <div className="insp-conn-list" style={{ marginTop: 6 }}>
                  {recentConns.length === 0 ? (
                    <div style={{ fontSize: 10.5, color: 'var(--insp-sub)', padding: '6px 4px' }}>
                      {t('overview.inspector.recentAuditEmpty')}
                    </div>
                  ) : (
                    recentConns.slice(0, 8).map((c, i) => (
                      <div key={`${c.timestamp}-${i}`} className="insp-conn-item">
                        <span className="mono" style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', color: 'var(--insp-val)' }}>
                          {privacyMode ? `${c.targetHost.slice(0, 4)}***:${c.targetPort}` : `${c.targetHost}:${c.targetPort}`}
                        </span>
                        <span className="num" style={{ flexShrink: 0, color: c.outcome === 'OK' ? 'var(--insp-latency-ok)' : 'var(--insp-latency-err)' }}>
                          {c.outcome === 'OK' ? `${formatBytes(c.bytesTx + c.bytesRx)}` : c.outcome}
                        </span>
                      </div>
                    ))
                  )}
                </div>
              )}
            </div>
          </div>
        ) : (
          <div style={{ color: 'var(--insp-sub)', fontSize: 12 }}>{t('overview.inspector.syncingSeatConfig')}</div>
        )}
      </div>

      {/* 底部极简出口状态栏（释放原 260px 装饰雷达占用的垂直空间） */}
      <div className="inspector-footer-dock">
        <div
          className="inspector-footer-node"
          title={
            bound
              ? `${translateNodeName(bound.name)}${bound.exitIp && bound.exitIp !== '—' ? ` · ${maskIp(bound.exitIp, privacyMode)}` : ''}${bound.ispSummary ? ` · ${translateBackend(bound.ispSummary)}` : ''}`
              : t('overview.inspector.unboundExitNode')
          }
        >
          <span
            className={`inspector-footer-dot ${
              !bound
                ? 'idle'
                : bound.status === 'offline'
                  ? 'err'
                  : 'ok'
            }`}
          />
          <span className="inspector-footer-name">
            {bound ? translateNodeName(bound.name) : t('overview.seats.unboundNode')}
          </span>
          {bound && (
            <span
              className={`inspector-footer-latency num ${bound.status === 'offline' ? 'is-err' : 'is-ok'}`}
            >
              {bound.latencyMs ? `${bound.latencyMs} ms` : bound.protocol}
            </span>
          )}
        </div>
        <button
          type="button"
          className="inspector-footer-import"
          onClick={onOpenBatch}
          title={t('overview.inspector.footerImportTooltip')}
        >
          <PlusIcon size={12} />
          <span>{t('overview.inspector.footerImportBtn')}</span>
        </button>
      </div>
    </aside>
  );
};
