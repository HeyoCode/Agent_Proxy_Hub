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
  formatRate,
  normalizeAgyQuotaBuckets,
  seatIdToAccountPlatform
} from '../api';
import { maskEmail, maskEndpoint, maskIp, maskSensitiveText } from '../privacy';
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

const COUNTRY_GUARD_OPTIONS: SelectOption[] = [
  { value: '', label: '不限制出口地区', sublabel: '按绑定节点直接放行' },
  { value: 'US', label: '🇺🇸 美国 (US)', sublabel: '推荐用于 Claude / OpenAI / Cursor' },
  { value: 'JP', label: '🇯🇵 日本 (JP)', sublabel: '亚洲低延迟干净原生出口' },
  { value: 'SG', label: '🇸🇬 新加坡 (SG)', sublabel: '东南亚低延迟节点' },
  { value: 'GB', label: '🇬🇧 英国 (GB)', sublabel: '欧洲纯净住宅/原生 IP' },
  { value: 'DE', label: '🇩🇪 德国 (DE)', sublabel: '欧洲原生出口' },
  { value: 'CA', label: '🇨🇦 加拿大 (CA)', sublabel: '北美合规出口' },
  { value: 'TW', label: '🇹🇼 台湾 (TW)', sublabel: '部分 Gemini 服务适用' }
];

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
  const expectedRouteLabel = relay && relay.enabled && bound && !isDirectPhysicalBound
    ? `${relay.name} → ${bound.name}`
    : (bound?.name ?? '');
  const isDoubleHopConfigured = Boolean(relay && relay.enabled && bound && !isDirectPhysicalBound);
  const isDoubleHopRoute = Boolean(isDoubleHopConfigured && snap?.effectiveNodeName === expectedRouteLabel);
  const isFailoverRoute = Boolean(
    snap?.effectiveNodeName &&
    expectedRouteLabel &&
    snap.effectiveNodeName !== expectedRouteLabel
  );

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
      label: n.name,
      sublabel: n.protocol === 'DIRECT_PHYSICAL'
        ? '本机物理硬件直出'
        : `${maskEndpoint(n.host, n.port, privacyMode)}${n.requiresSidecarEngine ? ' · sing-box' : ''}${n.allowInsecure && !n.insecureApproved ? ' · 待批准' : ''}`,
      tag: n.protocol === 'DIRECT_PHYSICAL' ? 'DIRECT' : n.protocol,
      dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
    }));
  }, [selectableNodes, privacyMode]);

  const relayOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: '直连落地（无中转）',
        sublabel: '不经二次跳板，直接由物理网卡连向绑定线路',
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
      base.push({
        value: n.id,
        label: n.enabled ? n.name : `${n.name}（已禁用）`,
        sublabel: !n.enabled
          ? '该中转节点已被禁用，请切换可用节点或恢复直连'
          : `${n.protocol} · ${maskEndpoint(n.host, n.port, privacyMode)}`,
        tag: protoTag,
        dotColor: !n.enabled ? '#EF4444' : (n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8'))
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId, seat?.relayNodeId, isDirectPhysicalBound, isUdpOnlyL2Bound, bound?.requiresSidecarEngine, privacyMode]);

  async function handleBindRelay(relayNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { relayNodeId });
      await onReload();
      if (!relayNodeId) {
        onToast(`${seat.name} 已恢复直连落地（取消前置中转）`);
      } else {
        const target = nodes.find(n => n.id === relayNodeId);
        const hopHint = bound?.requiresSidecarEngine ? '（sing-box 原生 detour 双跳）' : '';
        onToast(`${seat.name} 已开启双跳链式加速${hopHint}：${target?.name ?? relayNodeId} → ${bound?.name ?? '落地线路'}`);
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '设置前置中转失败');
    }
  }

  const fallbackOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: '无显式备用',
        sublabel: '主线路失败时仅依同分组策略容灾或直接熔断',
        dotColor: '#64748B'
      }
    ];
    for (const n of selectableNodes) {
      if (n.id === seat?.boundNodeId) continue;
      base.push({
        value: n.id,
        label: n.name,
        sublabel: `${n.protocol} · ${maskEndpoint(n.host, n.port, privacyMode)}`,
        tag: n.requiresSidecarEngine ? 'L2' : 'L1',
        dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId, privacyMode]);

  async function handleBindFallback(fallbackNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { fallbackNodeId });
      await onReload();
      if (!fallbackNodeId) {
        onToast(`${seat.name} 已清除显式备用容灾线路`);
      } else {
        const target = nodes.find(n => n.id === fallbackNodeId);
        onToast(`${seat.name} 显式备用线路已设为：${target?.name ?? fallbackNodeId}`);
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '设置备用线路失败');
    }
  }

  const devSplitOptions: SelectOption[] = useMemo(() => {
    const base: SelectOption[] = [
      {
        value: '',
        label: '关闭（全走主线路）',
        sublabel: '全部流量走主节点；开启后 GitHub/npm/插件商店自动分流机房省流',
        dotColor: '#64748B'
      }
    ];
    for (const n of selectableNodes) {
      if (n.id === seat?.boundNodeId) continue;
      base.push({
        value: n.id,
        label: n.name,
        sublabel: `${n.protocol} · 仅承载开发下载，AI 域名永远锁定主线路`,
        tag: n.requiresSidecarEngine ? 'L2' : 'L1',
        dotColor: n.status === 'offline' ? '#F27973' : (n.status === 'online' ? '#34D399' : '#94A3B8')
      });
    }
    return base;
  }, [selectableNodes, seat?.boundNodeId]);

  async function handleBindDevSplit(devSplitNodeId: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { devSplitNodeId });
      await onReload();
      if (!devSplitNodeId) {
        onToast(`${seat.name} 已关闭省流智能分流`);
      } else {
        const target = nodes.find(n => n.id === devSplitNodeId);
        onToast(`${seat.name} 省流分流已指向「${target?.name ?? devSplitNodeId}」（AI 域名仍锁死主线路）`);
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '设置省流分流节点失败');
    }
  }

  async function handleRunRiskCheck() {
    if (!seat || checkingRisk) return;
    const targetSeatId = seat.id;
    setCheckingRisk(true);
    try {
      onToast(`正在为 ${seat.name} 执行 5 维防泄露风控体检...`);
      const res = await api.runSeatRiskCheck(targetSeatId);
      if (selectedSeatId === targetSeatId) {
        setRiskReport(res);
      }
      await onReload();
      const label = res.overall === 'ok' ? '全项健康' : (res.overall === 'warn' ? '存在优化项' : '检出高危风险');
      onToast(`${seat.name} 5 维防泄露体检完成：${label}`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '风控体检执行失败');
    } finally {
      setCheckingRisk(false);
    }
  }

  async function handleToggleSeat(enabled: boolean) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { enabled });
      await onReload();
      onToast(`${seat.name} 已${enabled ? '启用独立端口' : '暂停监听'}`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '切换席位状态失败');
    }
  }

  async function handleBindNode(nodeId: string) {
    if (!seat) return;
    const hadRelay = Boolean(seat.relayNodeId);
    try {
      const updated = await api.updateSeat(seat.id, { boundNodeId: nodeId });
      await onReload();
      const target = nodes.find(n => n.id === nodeId);
      const relayAutoCleared = hadRelay && !updated.relayNodeId;
      onToast(
        relayAutoCleared
          ? `${seat.name} 已切换出口：${target?.name ?? nodeId}（已自动关闭冲突的前置中转）`
          : `${seat.name} 已切换出口：${target?.name ?? nodeId}`
      );
    } catch (err) {
      onToast(err instanceof Error ? err.message : '绑定失败');
    }
  }

  async function handleExpectedCountryChange(code: string) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { expectedCountryCode: code });
      await onReload();
      onToast(code ? `${seat.name} 已启用出口国家硬门禁：仅允许 ${code}` : `${seat.name} 已取消出口国家限制`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新出口国家门禁失败');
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
      onToast(maskSensitiveText(res.check.reason, privacyMode));
    } catch (err) {
      onToast(err instanceof Error ? err.message : '出口国家检测失败');
    } finally {
      setCheckingCountry(false);
    }
  }

  async function handleAckDrift() {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { acknowledgeDrift: true });
      await onReload();
      onToast(`${seat.name} 已确认锁定当前快照线路`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '确认快照线路失败');
    }
  }

  async function handleToggleKillSwitch(killSwitchEnabled: boolean) {
    if (!seat) return;
    try {
      await api.updateSeat(seat.id, { killSwitchEnabled });
      await onReload();
      onToast(`${seat.name} 防串 IP 熔断锁已${killSwitchEnabled ? '开启' : '关闭'}`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新熔断锁失败');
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
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '接管操作失败');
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
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '启动失败');
    } finally {
      setLaunching(false);
    }
  }

  async function handleFocusWindow() {
    if (!seat || focusing) return;
    setFocusing(true);
    try {
      const res = await api.focusSeatApp(seat.id);
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '唤起窗口失败');
    } finally {
      setFocusing(false);
    }
  }

  async function handleRestartSeatWithGuard() {
    if (!seat || restarting) return;
    if ((seat.id === 'agy' || seat.id === 'antigravity') && !window.confirm('检测到 Antigravity 正在运行，重启会中断未保存会话。确定要优雅重启并重连专线吗？')) {
      return;
    }
    setRestarting(true);
    try {
      const res = await api.restartSeatApp(seat.id);
      await onReload();
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '重启重连失败');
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
        ? '已封禁'
        : tierShort && minPct !== null
          ? `${tierShort} · ${minPct}%`
          : (tierShort || (minPct !== null ? `${minPct}%` : undefined));
      return {
        value: a.id,
        label: maskEmail(a.email, privacyMode),
        sublabel: isBanned
          ? '账号已封禁 / 停用 · 禁止切换'
          : `${a.label ? `${a.label} · ` : ''}${n ? n.name : '跟随席位默认'}`,
        tag,
        dotColor: (isBanned || a.status === 'revoked') ? '#F27973' : (a.isActive ? '#34D399' : '#6C78FF')
      };
    });
  }, [seatPlatformAccounts, nodes, privacyMode]);

  async function handleQuickSwitchAccount(accountId: string) {
    if (!seatAccountPlatform || !accountId || switchingAccount || accountId === activePlatformAccountId) return;
    const target = seatPlatformAccounts.find(a => a.id === accountId);
    if (target?.status === 'banned') {
      onToast('该账号已检测到封禁/停用状态，已锁定禁止切换');
      return;
    }
    setSwitchingAccount(true);
    try {
      if (seatAccountPlatform === 'antigravity') {
        onToast('正在切换 Antigravity 账号并联动专线重启...');
        const res = await api.switchAgyAccount(accountId, { autoRestart: true, syncSeatNode: true });
        await onReload();
        onToast(maskSensitiveText(res.message, privacyMode));
      } else {
        const shouldCloseIde = ['cursor', 'windsurf', 'trae', 'codebuddy'].includes(seatAccountPlatform);
        onToast(`正在切换 ${activeSeatPool?.displayName ?? seatAccountPlatform} 激活账号...`);
        const res = await api.switchPlatformAccount(seatAccountPlatform, accountId, {
          syncSeatNode: true,
          launchTerminal: false,
          closeRunningApp: shouldCloseIde
        });
        await onReload();
        onToast(maskSensitiveText(res.message, privacyMode));
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '快捷切号失败');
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
    onToast(`已复制 ${seat.name} (:${seat.localPort}) 环境变量`);
  }

  async function handleVerifyTunnelOrNode() {
    if (!seat || verifying) return;
    setVerifying(true);
    try {
      if (seat.enabled) {
        onToast(`正在经由 :${seat.localPort} 发起全链路实流验真...`);
        const res = await api.verifySeatTunnel(seat.id);
        await onReload();
        const safeMsg = privacyMode && res.exitIp && res.exitIp !== '—'
          ? res.message.split(res.exitIp).join(maskIp(res.exitIp, true))
          : res.message;
        onToast(safeMsg);
      } else if (bound) {
        onToast(`正在直绑物理网卡验真 ${bound.name}...`);
        const res = await api.verifyNode(bound.id);
        await onReload();
        onToast(res.status === 'online'
          ? `验真通过：${maskIp(res.exitIp, privacyMode)} (${res.latencyMs ?? 1} ms)`
          : `验真失败：${res.ispSummary}`);
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '验真超时或失败，已自动停止');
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
  const geminiIsModeA = Boolean(takeover?.modeSummary?.includes('模式 A'));

  let takeoverDotClass = 'idle';
  let takeoverHintText = '仅端口监听 · 点击上方「一键接管」接入流量';
  if (isGeminiDesktopSeat) {
    if (takeover?.isTakenOver) {
      takeoverDotClass = 'ok';
      takeoverHintText = geminiIsModeA
        ? `Clash 进程热桥接已生效 · 原版客户端直通 :${seat?.localPort}`
        : `独立桌面容器直连已就绪 · 免 Clash 直通 :${seat?.localPort}`;
    } else if (takeover?.isProcessRunning && totalBytes === 0) {
      takeoverDotClass = 'warn';
      takeoverHintText = `进程运行中尚未接入 · 点击上方重启切入 :${seat?.localPort}`;
    } else {
      takeoverHintText = geminiIsModeA
        ? `检测到 Clash 引流 · 点击「专线启动」自动热桥接原版客户端`
        : `免 Clash 独立桌面容器模式 · 点击「专线启动」直通 :${seat?.localPort}`;
    }
  } else if (takeover?.isTakenOver) {
    takeoverDotClass = 'ok';
    takeoverHintText = totalBytes === 0 && takeover.isProcessRunning
      ? `已接管配置 · 重启 ${seat?.name ?? ''} 后即走 :${seat?.localPort}`
      : `已接管配置 · 自动导流至 :${seat?.localPort}`;
  } else if (takeover?.isProcessRunning && totalBytes === 0) {
    takeoverDotClass = 'warn';
    takeoverHintText = `进程正在运行但未接管 · 需接入 :${seat?.localPort}`;
  } else if (!seat?.enabled) {
    takeoverHintText = '席位未启用 · 打开右上开关或一键接管';
  }

  return (
    <aside className="right-inspector" aria-label="选中席位规格与线路雷达">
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
            title="最小化到任务栏"
            aria-label="最小化"
            onClick={() => sendWindowCommand({ type: 'window:minimize' })}
          >
            <WinMinIcon />
          </button>
          <button
            type="button"
            className="win-ctrl-btn"
            title={maximized ? '还原窗口大小' : '最大化窗口'}
            aria-label="最大化或还原"
            onClick={() => sendWindowCommand({ type: 'window:toggleMaximize' })}
          >
            <WinMaxIcon maximized={maximized} />
          </button>
          <button
            type="button"
            className="win-ctrl-btn close"
            title="收起至系统托盘（保持后台独立代理在线）"
            aria-label="关闭并收起至托盘"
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
                  <span className="mono">127.0.0.1:{seat.localPort}</span> · {seat.enabled ? '独立端口监听中' : '已暂停'}
                </div>
              </div>
              <label className="nordic-switch" title="启停该 AI 独立端口">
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
                      title={`携带 127.0.0.1:${seat.localPort} 独立专线环境变量新开终端`}
                      onClick={handleLaunchWithProxy}
                    >
                      <PlayLaunchIcon size={13} />
                      <span>{launching ? '正在打开专线终端...' : `新开专线终端 (:${seat.localPort})`}</span>
                    </button>
                    <button
                      type="button"
                      className="smart-cta-icon-btn"
                      title="复制终端代理环境变量"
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
                      title={`携带 127.0.0.1:${seat.localPort} 专线代理与防泄露参数启动 ${seat.name}`}
                      onClick={handleLaunchWithProxy}
                    >
                      <PlayLaunchIcon size={13} />
                      <span>{launching ? `正在启动 ${seat.name}...` : `专线启动 ${seat.name} (:${seat.localPort})`}</span>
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
                      title={`${seat.name} 已在专线保护下运行，点击立即还原并置顶窗口`}
                      onClick={handleFocusWindow}
                    >
                      <span>{focusing ? '正在唤起窗口...' : `唤起 ${seat.name} 窗口`}</span>
                    </button>
                    <button
                      type="button"
                      className="smart-cta-icon-btn"
                      disabled={restarting}
                      title={`优雅重启并重连 ${seat.name} 独立专线 (:${seat.localPort})`}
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
                    title={`检测到 ${seat.name} 正在运行但尚未走本席位专线，点击重启并切入 :${seat.localPort}`}
                    onClick={handleRestartSeatWithGuard}
                  >
                    <RefreshSpinIcon size={13} spinning={restarting} />
                    <span>{restarting ? '正在重启切入专线...' : `重启并切入专线 (:${seat.localPort})`}</span>
                  </button>
                  <button
                    type="button"
                    className="smart-cta-icon-btn"
                    disabled={focusing}
                    title={`直接唤起已有 ${seat.name} 窗口`}
                    aria-label={`唤起 ${seat.name} 窗口`}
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
              title={takeover?.statusHint ?? '一键无损写入或还原该应用的独立代理配置'}
              onClick={handleToggleTakeover}
            >
              <span className="takeover-cta-left">
                <PlugTakeoverIcon size={14} />
                <span className="takeover-cta-label">
                  {togglingTakeover
                    ? '正在处理代理接管...'
                    : (takeover?.isTakenOver
                        ? `已接管 ${seat.name} 代理配置`
                        : `一键接管 ${seat.name} 代理配置`)}
                </span>
              </span>
              <span className="takeover-cta-pill">
                {togglingTakeover ? '...' : (takeover?.isTakenOver ? '点击还原' : '立即接管')}
              </span>
            </button>

            <div>
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                <span className="inspector-kicker">
                  {throughputMode === 'realtime' ? '实时直出吞吐' : '累计直出吞吐'}
                </span>
                <div className="inspector-mode-switch" role="group" aria-label="切换实时或累计吞吐显示">
                  <button
                    type="button"
                    className={`inspector-mode-btn ${throughputMode === 'realtime' ? 'active' : ''}`}
                    onClick={() => onChangeThroughputMode('realtime')}
                  >
                    实时
                  </button>
                  <button
                    type="button"
                    className={`inspector-mode-btn ${throughputMode === 'cumulative' ? 'active' : ''}`}
                    onClick={() => onChangeThroughputMode('cumulative')}
                  >
                    累计
                  </button>
                </div>
              </div>

              <div
                className="inspector-big-metric num"
                style={{ cursor: 'pointer' }}
                title="点击切换「实时速率 / 累计总量」"
                onClick={() => onChangeThroughputMode(throughputMode === 'realtime' ? 'cumulative' : 'realtime')}
              >
                {throughputMode === 'realtime'
                  ? `↑ ${formatRate(snap?.bytesTxPerSec ?? 0)} / ↓ ${formatRate(snap?.bytesRxPerSec ?? 0)}`
                  : `↑ ${formatBytes(snap?.bytesTx ?? 0)} / ↓ ${formatBytes(snap?.bytesRx ?? 0)}`}
              </div>

              <div className="inspector-takeover-sub" title={takeover?.statusHint ?? ''}>
                <span className={`inspector-takeover-dot ${takeoverDotClass}`} />
                <span className="num">
                  {throughputMode === 'realtime' && totalBytes > 0
                    ? `累计 ↑ ${formatBytes(snap?.bytesTx ?? 0)} / ↓ ${formatBytes(snap?.bytesRx ?? 0)}`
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
                ? '月度配额'
                : seatAccountPlatform === 'copilot'
                  ? '高级请求'
                  : seatAccountPlatform === 'kiro' || seatAccountPlatform === 'windsurf'
                    ? 'Credits 配额'
                    : seatAccountPlatform === 'zed'
                      ? 'AI 用量'
                      : seatAccountPlatform === 'trae'
                        ? '快速请求'
                        : seatAccountPlatform === 'codebuddy'
                          ? '资源包额度'
                          : '官方 5h / 7d';
              const providerTitle = hasManagedLiveBuckets
                ? `${activePlatformAccount?.quota?.planLabel || activeSeatPool?.displayName || seat.name} · ${managedQuotaSuffix}`
                : seatLower === 'chatgpt' || seatLower === 'codex'
                  ? 'Codex · 官方 5h / 7d'
                  : seatLower === 'claude'
                    ? 'Claude · 官方 5h / 7d'
                    : seatLower === 'cursor'
                      ? 'Cursor · 月度配额'
                      : seatLower.includes('copilot') || seatLower === 'vscode'
                        ? 'Copilot · 高级请求'
                        : seatLower === 'kiro'
                          ? 'Kiro · Credits 配额'
                          : seatLower === 'windsurf'
                            ? 'Windsurf · Credits 配额'
                            : seatLower === 'zed'
                              ? 'Zed · AI 用量'
                              : seatLower === 'trae'
                                ? 'Trae · 快速请求'
                                : seatLower === 'codebuddy'
                                  ? 'CodeBuddy · 资源包额度'
                                  : `${seat.name} · 5h / 7d`;

              const agyRefreshMin = overview?.preferences?.accountQuotaRefreshMinutes ?? 5;
              const smartRealtime = overview?.preferences?.accountQuotaSmartRealtime !== false && agyRefreshMin > 0;
              const refreshTag = smartRealtime ? '智能实时' : (agyRefreshMin > 0 ? `每${agyRefreshMin}m刷` : '手动刷');
              const managedSyncHint = (() => {
                const iso = activePlatformAccount?.quota?.fetchedAt ?? activePlatformAccount?.lastRefreshedAt;
                if (!iso) return refreshTag;
                const ts = Date.parse(iso);
                if (!Number.isFinite(ts)) return smartRealtime ? '智能实时' : (agyRefreshMin > 0 ? `每${agyRefreshMin}m刷` : '实时');
                const mins = Math.max(0, Math.floor((Date.now() - ts) / 60000));
                const age = mins < 1 ? '刚刚' : mins < 60 ? `${mins}m前` : `${Math.floor(mins / 60)}h前`;
                return agyRefreshMin > 0 ? `${age} · ${refreshTag}` : age;
              })();

              const sourceLabel = hasManagedLiveBuckets
                ? managedSyncHint
                : seatQuotaCard?.sourceKind === 'oauth_api'
                  ? (seatLower === 'chatgpt' || seatLower === 'codex' ? 'wham/usage' : '官方 OAuth')
                  : seatQuotaCard?.sourceKind === 'external_cli'
                    ? 'CLI 实时'
                    : seatQuotaCard?.sourceKind === 'native_log'
                      ? '会话实测'
                      : '本地遥测';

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
                        const shortLabel = CANONICAL_AGY_BUCKET_META[b.key]?.shortLabel ?? b.label.replace(/\s*·\s*/g, ' ');
                        const shortReset = (b.resetHint ?? '').replace(/\s*重置$/, '');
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
                                {isBlocked ? '7d 耗尽' : isUnlimited ? '无限制' : '余'}
                              </span>
                              {!isBlocked && <span className="mono">{shortReset || (isUnlimited ? '不限量' : '实时')}</span>}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : seatWindows.length > 0 ? (
                    <div className={`ipq-bars ${seatWindows.length === 1 ? 'single' : ''}`}>
                      {seatWindows.slice(0, 2).map(w => {
                        const usedPct = w.usedPercent != null ? Math.max(0, Math.min(100, Math.round(w.usedPercent))) : null;
                        const isRemainMode = w.usedDisplay.startsWith('余 ');
                        const barPct = usedPct != null ? (isRemainMode ? Math.max(0, 100 - usedPct) : usedPct) : null;
                        const topRight = isRemainMode && barPct != null
                          ? `${barPct}%`
                          : (usedPct != null ? `${usedPct}%` : w.usedDisplay.replace(/\s*Tokens$/i, ''));
                        const shortSub = (w.subDisplay ?? (w.isNativeServerPercent ? '官方' : '本地')).replace(/\s*后重置$/, '');
                        return (
                          <div key={w.key} className="q-cell">
                            <div className="q-metric-top">
                              <span className="q-name">{w.label}</span>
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
                              <span className="cell-ellipsis">{isRemainMode ? '剩余' : w.usedDisplay.replace(/\s*Tokens$/i, '')}</span>
                              <span className="mono">{shortSub}</span>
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
                          ? `今日 ${formatCompactTokens(seatQuotaCard.todayTokens)}${seatQuotaCard.todayRequests ? ` · ${seatQuotaCard.todayRequests} 次` : ''}`
                          : (seatQuotaCard.creditsBadge ?? '用量同步中')}
                      </span>
                      <span style={{ color: (seatQuotaCard.todayCacheSavedUsd > 0 || seatQuotaCard.creditsBadge) ? 'var(--insp-latency-ok)' : 'var(--insp-sub)' }}>
                        {seatQuotaCard.todayCacheSavedUsd > 0
                          ? `缓存省 $${seatQuotaCard.todayCacheSavedUsd.toFixed(2)}`
                          : seatQuotaCard.creditsBadge
                            ? seatQuotaCard.creditsBadge
                            : seatQuotaCard.todayCostUsd > 0
                              ? `估算 $${seatQuotaCard.todayCostUsd.toFixed(2)}`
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
              const ctxPct = Math.min(100, Math.round((ctxTokens * 100) / ctxCap));
              const ctxTone = ctxPct >= 85 ? 'critical' : (ctxPct >= 65 ? 'warn' : 'indigo');
              const leftLabel = `上下文 ${formatCompactTokens(ctxTokens)} / ${ctxCap === 1_000_000 ? '1M' : '512K'}`;
              return (
              <div
                className="insp-quota-strip"
                title={`最近会话上下文: ${formatCompactTokens(ctxTokens)} / ${ctxCap === 1_000_000 ? '1M' : '512K'} (${ctxPct}%)`}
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
                return (
                  <div className={`insp-risk-banner ${seatRisk.level === 'critical' ? 'is-critical' : 'is-warn'}`}>
                    <div style={{ display: 'flex', alignItems: 'flex-start', gap: 5, minWidth: 0 }}>
                      <span style={{ flexShrink: 0, display: 'inline-flex', marginTop: 2 }}>
                        <AlertTriangleIcon size={12} />
                      </span>
                      <span style={{ lineHeight: 1.35 }} title={[...seatRisk.reasons, seatRisk.timezoneMismatchHint].filter(Boolean).join('\n')}>
                        {seatRisk.summary || seatRisk.reasons[0] || seatRisk.timezoneMismatchHint}
                      </span>
                    </div>
                    {seatRisk.recommendedNodeId && (
                      <button
                        type="button"
                        className="btn-pill btn-indigo btn-sm btn-tbl"
                        style={{ flexShrink: 0, height: 22, padding: '0 8px', fontSize: 10.5 }}
                        title={`一键切换至池内最高分纯净节点：${seatRisk.recommendedNodeName}`}
                        onClick={() => void handleBindNode(seatRisk.recommendedNodeId!)}
                      >
                        换纯净线 ({seatRisk.recommendedNodeScore}分)
                      </button>
                    )}
                  </div>
                );
              })()}
              {seat.hasNodeDrift && (
                <div className="insp-drift-banner">
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 5 }}>
                    <AlertTriangleIcon size={12} />
                    <span>订阅已更新，仍锁定原出口快照防漂移</span>
                  </span>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    style={{ height: 22, padding: '0 8px', fontSize: 10.5 }}
                    onClick={handleAckDrift}
                  >
                    确认
                  </button>
                </div>
              )}

              {seatAccountPlatform && seatPlatformAccounts.length > 0 && (
                <div className="spec-row">
                  <span className="spec-key">当前账号</span>
                  <CustomSelect
                    variant="light"
                    size="sm"
                    minMenuWidth={240}
                    value={activePlatformAccountId}
                    options={platformAccountOptions}
                    onChange={id => void handleQuickSwitchAccount(id)}
                    ariaLabel={`快切 ${activeSeatPool?.displayName ?? seat.name} 激活账号`}
                  />
                </div>
              )}

              <div className="spec-row">
                <span className="spec-key">绑定线路</span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.boundNodeId ?? ''}
                  options={nodeOptions}
                  onChange={handleBindNode}
                  ariaLabel="为当前选中席位选择出口线路"
                />
              </div>

              <div className="spec-row">
                <span className="spec-key">前置中转</span>
                {isDirectPhysicalBound ? (
                  <span className="spec-val" style={{ color: '#94A3B8', fontSize: 12 }}>
                    物理直出无需前置中转
                  </span>
                ) : (
                  <CustomSelect
                    variant="light"
                    size="sm"
                    minMenuWidth={252}
                    value={seat.relayNodeId ?? ''}
                    options={relayOptions}
                    onChange={handleBindRelay}
                    ariaLabel="为当前席位选择可选前置高速中转节点"
                  />
                )}
              </div>

              <div className="spec-row">
                <span className="spec-key">备用容灾</span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.fallbackNodeId ?? ''}
                  options={fallbackOptions}
                  onChange={handleBindFallback}
                  ariaLabel="为主线路宕机时指定显式备用容灾线路"
                />
              </div>

              <div className="spec-row">
                <span className="spec-key" title="AI 认证与推理域名永远锁死主住宅线路，GitHub / npm / PyPI / 插件商店等大流量自动走廉价机房节点">
                  省流分流
                </span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  minMenuWidth={252}
                  value={seat.devSplitNodeId ?? ''}
                  options={devSplitOptions}
                  onChange={handleBindDevSplit}
                  ariaLabel="为开发下载资源选择省流分流节点"
                />
              </div>

              {relayMissingOrDisabled && (
                <div
                  className="insp-drift-banner"
                  style={{ padding: '5px 9px' }}
                  title="所选前置中转节点已禁用或不存在；熔断锁开启时将拒绝回退直连"
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    中转不可用：<strong>前置中转已禁用或缺失（熔断保护中）</strong>
                  </span>
                </div>
              )}

              {!relayMissingOrDisabled && isDoubleHopConfigured && !isFailoverRoute && (
                <div
                  className="insp-route-banner"
                  style={{ padding: '5px 9px' }}
                  title={expectedRouteLabel}
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    {isDoubleHopRoute ? '双跳生效：' : (bound?.requiresSidecarEngine ? '原生双跳就绪：' : '双跳已配置：')}
                    <strong className="mono">{expectedRouteLabel}</strong>
                  </span>
                </div>
              )}

              {!relayMissingOrDisabled && isFailoverRoute && snap?.effectiveNodeName && (
                <div
                  className="insp-drift-banner"
                  style={{ padding: '5px 9px' }}
                  title={snap.effectiveNodeName}
                >
                  <span className="cell-ellipsis" style={{ maxWidth: '100%' }}>
                    容灾切换：<strong className="mono">{snap.effectiveNodeName}</strong>
                  </span>
                </div>
              )}

              <div className="spec-row">
                <span className="spec-key">真实出口 IP</span>
                <span className="spec-val num">{maskIp(bound?.exitIp, privacyMode)}</span>
              </div>

              <div className="spec-row">
                <span className="spec-key">国家门禁</span>
                <div style={{ display: 'flex', alignItems: 'center', gap: 5, minWidth: 0 }}>
                  <div style={{ flex: 1, minWidth: 0 }}>
                    <CustomSelect
                      variant="light"
                      size="sm"
                      minMenuWidth={228}
                      value={seat.expectedCountryCode ?? ''}
                      options={COUNTRY_GUARD_OPTIONS}
                      onChange={handleExpectedCountryChange}
                      ariaLabel="设置启动前出口国家门禁"
                    />
                  </div>
                  <button
                    type="button"
                    className="inspector-mini-btn off"
                    style={{ padding: '0 7px', flexShrink: 0 }}
                    disabled={checkingCountry}
                    title={lastCountryCheck?.reason ?? '立即核验出口国家/地区'}
                    onClick={handleCheckCountryNow}
                  >
                    <GlobeGuardIcon size={11} />
                    <span>{checkingCountry ? '测' : (lastCountryCheck?.observedCountry ?? '核验')}</span>
                  </button>
                </div>
              </div>

              <div className="spec-row">
                <span className="spec-key">延迟 / 状态</span>
                <span
                  className="spec-val num"
                  style={{ color: bound?.status === 'offline' ? 'var(--insp-latency-err)' : (bound?.latencyMs ? 'var(--insp-latency-ok)' : 'var(--insp-latency-idle)') }}
                  title={
                    bound?.jitterMs != null || bound?.lossRatePct != null
                      ? `历史抖动: ±${bound.jitterMs ?? 0}ms · 近期丢包/失败率: ${bound.lossRatePct ?? 0}%`
                      : undefined
                  }
                >
                  {bound?.latencyMs
                    ? `${bound.latencyMs} ms${bound.jitterMs ? ` · ±${bound.jitterMs}` : ''}${bound.lossRatePct && bound.lossRatePct > 0 ? ` · 丢${bound.lossRatePct}%` : ' · 在线'}`
                    : (bound?.status === 'offline' ? '连接超时' : '待验真')}
                </span>
              </div>

              <div className="spec-row">
                <span className="spec-key">并发 / 熔断</span>
                <span className="spec-val num">
                  {snap?.activeConnections ?? 0} 活跃流 · {snap?.killSwitchBlockedCount ?? 0} 次拦截
                </span>
              </div>

              <div className="spec-row">
                <span className="spec-key">防串熔断锁</span>
                <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                  <label className="nordic-switch" title="开启后断线绝不回退本地宽带或 Clash">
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
                <span>{copied ? '已复制' : '复制变量'}</span>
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
                title={seat.enabled ? `通过 127.0.0.1:${seat.localPort} 实流验证全链路连通并测试直出吞吐` : '直绑物理网卡验真绑定线路'}
                onClick={handleVerifyTunnelOrNode}
              >
                {verifying ? <RefreshSpinIcon size={13} spinning /> : <RadarVerifyIcon size={13} />}
                <span>{verifying ? '验真中' : (seat.enabled ? '全链路验真' : '出口验真')}</span>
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
              title="一键执行 5 维防泄露风控体检：IP 资产与 Spamhaus 黑名单 / CF 拦截盾 / DNS 泄露 / 时区与 WebRTC / 并发与同 IP 撞车"
              onClick={() => void handleRunRiskCheck()}
            >
              {checkingRisk ? <RefreshSpinIcon size={12} spinning /> : <GlobeGuardIcon size={12} />}
              <span>{checkingRisk ? '正在执行 5 维防泄露体检...' : '一键 5 维防泄露风控体检'}</span>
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
                    风控体检报告 · {riskReport.overall === 'ok' ? '健康' : (riskReport.overall === 'warn' ? '需留意' : '高危')}
                  </span>
                  <button
                    type="button"
                    style={{ border: 'none', background: 'transparent', color: 'var(--insp-sub)', fontSize: 10.5, cursor: 'pointer', padding: 0 }}
                    onClick={() => setRiskReport(null)}
                  >
                    收起
                  </button>
                </div>
                {riskReport.checks.map(item => {
                  const dotColor = item.status === 'ok' ? '#34D399' : (item.status === 'warn' ? '#FBBF24' : '#F27973');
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
                        <span style={{ fontWeight: 600, color: 'var(--insp-val)' }}>{item.title}</span>
                        <span style={{ color: dotColor, fontWeight: 700, flexShrink: 0 }}>
                          {item.status === 'ok' ? '通过' : (item.status === 'warn' ? '提醒' : '高危')}
                        </span>
                      </div>
                      <div style={{ fontSize: 10.5, color: dotColor, lineHeight: 1.35 }}>{item.summary}</div>
                      <div style={{ fontSize: 10, color: 'var(--insp-sub)', lineHeight: 1.35 }}>
                        {privacyMode ? item.detail.replace(/\b\d{1,3}(?:\.\d{1,3}){3}\b/g, m => maskIp(m, true)) : item.detail}
                      </div>
                      {item.status !== 'ok' && (
                        <div style={{ fontSize: 10, color: 'var(--insp-val)', opacity: 0.88, lineHeight: 1.35 }}>
                          建议：{item.advice}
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
                <span>近期穿透审计 ({recentConns.length})</span>
                <span>{showConnections ? '收起 ▲' : '展开 ▼'}</span>
              </button>
              {showConnections && (
                <div className="insp-conn-list" style={{ marginTop: 6 }}>
                  {recentConns.length === 0 ? (
                    <div style={{ fontSize: 10.5, color: 'var(--insp-sub)', padding: '6px 4px' }}>
                      暂无连接记录（接管后发起对话或点「全链路验真」即可观测）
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
          <div style={{ color: 'var(--insp-sub)', fontSize: 12 }}>正在同步席位配置...</div>
        )}
      </div>

      {/* 底部极简出口状态栏（释放原 260px 装饰雷达占用的垂直空间） */}
      <div className="inspector-footer-dock">
        <div
          className="inspector-footer-node"
          title={
            bound
              ? `${bound.name}${bound.exitIp && bound.exitIp !== '—' ? ` · ${maskIp(bound.exitIp, privacyMode)}` : ''}${bound.ispSummary ? ` · ${bound.ispSummary}` : ''}`
              : '未绑定独立出口线路'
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
            {bound?.name ?? '未绑定线路'}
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
          title="快速导入静态代理线路或机场订阅"
        >
          <PlusIcon size={12} />
          <span>导入线路</span>
        </button>
      </div>
    </aside>
  );
};
