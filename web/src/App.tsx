import React, { useCallback, useEffect, useRef, useState } from 'react';
import { HubLogEntry, OverviewResponse, UpdateCheckResult, UpgradeProgressDto, api, connectOverviewStream } from './api';
import {
  AppsNavIcon,
  BrandLogoIcon,
  GitHubIcon,
  IsolationNavIcon,
  MiniFloatIcon,
  MoonIcon,
  NodesNavIcon,
  OverviewNavIcon,
  RefreshSpinIcon,
  SettingsNavIcon,
  ShieldPrivacyIcon,
  SunIcon,
  SystemThemeIcon,
  TerminalLogIcon,
  UsageNavIcon
} from './components/Icons';
import { SegmentedTabs } from './components/SegmentedTabs';
import { loadPrivacyMode, maskEmail, maskIp, maskSensitiveText, savePrivacyMode } from './privacy';
import {
  ResolvedTheme,
  ThemePreference,
  applyResolvedTheme,
  loadThemePreference,
  nextThemePreference,
  resolveTheme,
  saveThemePreference
} from './theme';
import { RightInspector } from './components/RightInspector';
import { AppsCliView } from './views/AppsCliView';
import type { AgyVerifyFocusTarget } from './components/AntigravityAccountPool';
import { IsolationView } from './views/IsolationView';
import { NodesView } from './views/NodesView';
import { OverviewView } from './views/OverviewView';
import { SettingsView } from './views/SettingsView';
import { UsageStatsView } from './views/UsageStatsView';
import {
  WindowResizeHandles,
  isDesktopShell,
  sendWindowCommand,
  startWindowDrag,
  subscribeMaximizedState,
  toggleWindowMaximizeOnDoubleClick
} from './windowBridge';

type TabKey = 'overview' | 'usage' | 'nodes' | 'apps' | 'isolation' | 'settings';

const FALLBACK_PROJECT = {
  name: 'Agent Proxy Hub',
  version: '2.2.0',
  repoOwner: 'HeyoCode',
  repoName: 'Agent_Proxy_Hub',
  repoSlug: 'HeyoCode/Agent_Proxy_Hub',
  repoUrl: 'https://github.com/HeyoCode/Agent_Proxy_Hub',
  cloneUrl: 'https://github.com/HeyoCode/Agent_Proxy_Hub.git',
  author: 'Heyo (@HeyoCode)',
  description: 'AI 专用独立出口代理与双源用量统计桌面网关 (Windows / macOS)'
};

const TAB_TITLES: Record<TabKey, string> = {
  overview: '控制台',
  usage: '用量统计',
  nodes: '独立线路池',
  apps: '多账号与应用接管',
  isolation: '网卡隔离与熔断',
  settings: '系统设置'
};

type ToastTone = 'success' | 'error' | 'warn' | 'info';

interface ToastItem {
  id: number;
  message: string;
  tone: ToastTone;
  durationMs: number;
  paused: boolean;
}

function classifyToast(msg: string): { tone: ToastTone; durationMs: number } {
  const m = msg.trim();
  const isError = /失败|错误|异常|超时|吊销|无效|未找到|拒绝|中断|无法|拦截|报错|出错|请先|不支持/.test(m);
  if (isError) {
    return { tone: 'error', durationMs: 8500 };
  }
  const isWarn = /⚠|待验证|受限|暂停|离线|偏低|跳过|回滚|未检测到|已取消|暂不|注意/.test(m);
  if (isWarn) {
    return { tone: 'warn', durationMs: 7000 };
  }
  const isSuccess = /🎉|成功|完成|已接管|已还原|已开启|已关闭|已启用|已保存|已复制|已切换|已刷新|已同步|已恢复|已更新|已移除|已清除|已加密|已打开|已启动|已写入|已是最新/.test(m);
  const longText = m.length > 34;
  if (isSuccess) {
    return { tone: 'success', durationMs: longText ? 6500 : 5000 };
  }
  return { tone: 'info', durationMs: longText ? 6500 : 5200 };
}

export const App: React.FC = () => {
  const query = new URLSearchParams(window.location.search);
  const initialTab = (query.get('view') as TabKey) || 'overview';

  const [tab, setTab] = useState<TabKey>(
    ['overview', 'usage', 'nodes', 'apps', 'isolation', 'settings'].includes(initialTab) ? initialTab : 'overview'
  );
  const [themePref, setThemePref] = useState<ThemePreference>(() => loadThemePreference());
  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() => resolveTheme(loadThemePreference()));
  const [overview, setOverview] = useState<OverviewResponse | null>(null);
  const [selectedSeatId, setSelectedSeatId] = useState<string>(() => {
    try {
      const saved = window.localStorage.getItem('aph_last_selected_seat_id')?.trim();
      return saved || 'claude';
    } catch {
      return 'claude';
    }
  });
  const [throughputMode, setThroughputMode] = useState<'realtime' | 'cumulative'>(() => {
    try {
      return window.localStorage.getItem('aph_throughput_mode') === 'cumulative' ? 'cumulative' : 'realtime';
    } catch {
      return 'realtime';
    }
  });
  const [maximized, setMaximized] = useState<boolean>(false);
  const [showManual, setShowManual] = useState(query.get('manual') === '1');
  const [showBatch, setShowBatch] = useState(query.get('batch') === '1');
  const [showRepoModal, setShowRepoModal] = useState(query.get('about') === '1');
  const [showLogsModal, setShowLogsModal] = useState(false);
  const [privacyMode, setPrivacyMode] = useState<boolean>(() => loadPrivacyMode());
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [upgradeProgress, setUpgradeProgress] = useState<UpgradeProgressDto | null>(null);
  const [startingUpgrade, setStartingUpgrade] = useState(false);
  const [versionJump, setVersionJump] = useState<{ previousVersion?: string | null; currentVersion: string; highlights: string[] } | null>(null);
  const [dismissedUpdateVer, setDismissedUpdateVer] = useState<string>(() => {
    try { return localStorage.getItem('aph_dismissed_update_ver') ?? ''; } catch { return ''; }
  });
  const [logs, setLogs] = useState<HubLogEntry[]>([]);
  const [logsLoading, setLogsLoading] = useState(false);
  const [logsError, setLogsError] = useState<string | null>(null);
  const [logLevel, setLogLevel] = useState<'ALL' | 'INFO' | 'WARN' | 'ERROR'>('ALL');
  const [logSearch, setLogSearch] = useState('');
  const [wsConnected, setWsConnected] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastTimersRef = useRef<Map<number, number>>(new Map());
  const toastMetaRef = useRef<Map<number, { remainingMs: number; startedAt: number; paused: boolean }>>(new Map());
  const toastSeqRef = useRef(0);
  const [focusVerifyTarget, setFocusVerifyTarget] = useState<AgyVerifyFocusTarget | null>(null);
  const [dismissedActiveVerifyKey, setDismissedActiveVerifyKey] = useState<string>('');
  const [dismissedStandbyVerifyCount, setDismissedStandbyVerifyCount] = useState<number>(0);
  const [launchingGlobalVerify, setLaunchingGlobalVerify] = useState<boolean>(false);
  const prevAgyStatusMapRef = useRef<Map<string, string> | null>(null);
  const overviewInFlightRef = useRef(false);
  const overviewPendingRef = useRef(false);
  const overviewSeqRef = useRef(0);
  const lastWsRevRef = useRef(-1);
  const lastTakeoverLocalAtRef = useRef(0);
  const logsInFlightRef = useRef(false);

  useEffect(() => {
    const apply = () => {
      const next = resolveTheme(themePref);
      setResolvedTheme(next);
      applyResolvedTheme(next);
    };
    apply();
    if (themePref !== 'system' || !window.matchMedia) return;
    const mql = window.matchMedia('(prefers-color-scheme: dark)');
    mql.addEventListener?.('change', apply);
    return () => mql.removeEventListener?.('change', apply);
  }, [themePref]);

  useEffect(() => {
    return subscribeMaximizedState(setMaximized);
  }, []);

  const dismissedUpdateVerRef = useRef(dismissedUpdateVer);
  dismissedUpdateVerRef.current = dismissedUpdateVer;

  const dismissToast = useCallback((id: number) => {
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    toastMetaRef.current.delete(id);
    setToasts(prev => prev.filter(item => item.id !== id));
  }, []);

  const scheduleToastDismiss = useCallback((id: number, delayMs: number) => {
    const prevTimer = toastTimersRef.current.get(id);
    if (prevTimer !== undefined) {
      window.clearTimeout(prevTimer);
    }
    const timer = window.setTimeout(() => {
      toastTimersRef.current.delete(id);
      toastMetaRef.current.delete(id);
      setToasts(prev => prev.filter(item => item.id !== id));
    }, Math.max(800, delayMs));
    toastTimersRef.current.set(id, timer);
  }, []);

  const pauseToast = useCallback((id: number) => {
    const meta = toastMetaRef.current.get(id);
    if (!meta || meta.paused) return;
    const timer = toastTimersRef.current.get(id);
    if (timer !== undefined) {
      window.clearTimeout(timer);
      toastTimersRef.current.delete(id);
    }
    const elapsed = Math.max(0, Date.now() - meta.startedAt);
    meta.remainingMs = Math.max(1200, meta.remainingMs - elapsed);
    meta.paused = true;
    setToasts(prev => prev.map(item => (item.id === id ? { ...item, paused: true } : item)));
  }, []);

  const resumeToast = useCallback((id: number) => {
    const meta = toastMetaRef.current.get(id);
    if (!meta || !meta.paused) return;
    meta.paused = false;
    meta.startedAt = Date.now();
    scheduleToastDismiss(id, meta.remainingMs);
    setToasts(prev => prev.map(item => (item.id === id ? { ...item, paused: false } : item)));
  }, [scheduleToastDismiss]);

  useEffect(() => {
    const timers = toastTimersRef.current;
    const metas = toastMetaRef.current;
    return () => {
      timers.forEach(t => window.clearTimeout(t));
      timers.clear();
      metas.clear();
    };
  }, []);

  const toast = useCallback((msg: string) => {
    const text = (msg ?? '').trim();
    if (!text) return;
    const { tone, durationMs } = classifyToast(text);
    const id = ++toastSeqRef.current;
    toastMetaRef.current.set(id, { remainingMs: durationMs, startedAt: Date.now(), paused: false });
    setToasts(prev => {
      // 同文案去重并保留最多 3 条堆叠，避免长文本或并发提醒互相吞没
      const filtered = prev.filter(item => {
        if (item.message === text) {
          const oldTimer = toastTimersRef.current.get(item.id);
          if (oldTimer !== undefined) {
            window.clearTimeout(oldTimer);
            toastTimersRef.current.delete(item.id);
          }
          toastMetaRef.current.delete(item.id);
          return false;
        }
        return true;
      });
      const next = [
        ...filtered,
        { id, message: text, tone, durationMs, paused: false }
      ];
      if (next.length > 3) {
        const dropped = next.slice(0, next.length - 3);
        for (const d of dropped) {
          const t = toastTimersRef.current.get(d.id);
          if (t !== undefined) {
            window.clearTimeout(t);
            toastTimersRef.current.delete(d.id);
          }
          toastMetaRef.current.delete(d.id);
        }
        return next.slice(-3);
      }
      return next;
    });
    scheduleToastDismiss(id, durationMs);
  }, [scheduleToastDismiss]);

  const reloadOverview = useCallback(async () => {
    // 若已有轮询/刷新在途，不再静默丢弃，而是标记补刷，确保接管/切换后一定拿到最新快照
    if (overviewInFlightRef.current) {
      overviewPendingRef.current = true;
      return;
    }
    overviewInFlightRef.current = true;
    try {
      do {
        overviewPendingRef.current = false;
        const seq = ++overviewSeqRef.current;
        try {
          const res = await api.getOverview();
          if (seq === overviewSeqRef.current) {
            setOverview(res);
          }
        } catch {
          // 保留上次正常状态，等待下轮刷新
        }
      } while (overviewPendingRef.current);
    } finally {
      overviewInFlightRef.current = false;
    }
  }, []);

  const applyTakeoverSnapshot = useCallback((
    seatId: string,
    updatedSeat?: OverviewResponse['seats'][number],
    seatTakeovers?: OverviewResponse['seatTakeovers']
  ) => {
    // 推进序号并记录本地接管时间戳，防止更早发出的 HTTP/WS 旧帧回写覆盖刚接管的状态
    overviewSeqRef.current += 1;
    lastTakeoverLocalAtRef.current = Date.now();
    setOverview(prev => {
      if (!prev) return prev;
      return {
        ...prev,
        seats: updatedSeat
          ? prev.seats.map(s => (s.id === seatId ? { ...s, ...updatedSeat } : s))
          : prev.seats,
        seatTakeovers: seatTakeovers && seatTakeovers.length > 0 ? seatTakeovers : prev.seatTakeovers
      };
    });
  }, []);

  const handleChangeThroughputMode = useCallback((mode: 'realtime' | 'cumulative') => {
    setThroughputMode(mode);
    try {
      window.localStorage.setItem('aph_throughput_mode', mode);
    } catch { }
  }, []);

  const handleTogglePrivacyMode = useCallback(() => {
    setPrivacyMode(prev => {
      const next = !prev;
      savePrivacyMode(next);
      toast(next ? '已开启隐私护盾：IP、主机与订阅地址已全局打码' : '已关闭隐私护盾：恢复完整网络地址显示');
      return next;
    });
  }, [toast]);

  const loadDiagnosticLogs = useCallback(async (lv = logLevel, kw = logSearch, silent = false) => {
    if (logsInFlightRef.current) return;
    logsInFlightRef.current = true;
    if (!silent) {
      setLogsLoading(true);
      setLogsError(null);
    }
    try {
      const list = await api.getDiagnosticLogs({ level: lv, keyword: kw, limit: 200 });
      setLogs(list);
      setLogsError(null);
    } catch (err) {
      setLogsError(err instanceof Error ? err.message : '读取运行日志失败');
    } finally {
      logsInFlightRef.current = false;
      if (!silent) setLogsLoading(false);
    }
  }, [logLevel, logSearch]);

  const handleCheckUpdate = useCallback(async (force = false) => {
    setCheckingUpdate(true);
    try {
      const res = await api.checkUpdate(force);
      setUpdateInfo(res);
      if (force) {
        if (res.hasUpdate) toast(`发现新版本 v${res.latestVersion}（当前 v${res.currentVersion}）`);
        else if (res.ok) toast(`当前 v${res.currentVersion} 已是最新版本`);
        else toast(`检查更新失败：${res.error || '请确认网络'}`);
      }
    } finally {
      setCheckingUpdate(false);
    }
  }, [toast]);

  useEffect(() => {
    const vj = window.setTimeout(() => {
      void api.checkVersionJump().then(res => {
        if (res.jumped) setVersionJump(res);
      }).catch(() => {});
    }, 1400);
    const t = window.setTimeout(() => {
      void api.checkUpdate(false).then(res => {
        setUpdateInfo(res);
        if (res.hasUpdate && res.latestVersion !== dismissedUpdateVerRef.current) {
          toast(`发现新版本 v${res.latestVersion}，点击顶栏「升级」即可一键更新`);
        }
      }).catch(() => {});
    }, 3000);
    return () => {
      window.clearTimeout(vj);
      window.clearTimeout(t);
    };
  }, [toast]);

  const isUpgrading = upgradeProgress?.state === 'downloading' || upgradeProgress?.state === 'verifying';

  useEffect(() => {
    if (!isUpgrading) return;
    const timer = window.setInterval(() => {
      void api.getUpgradeStatus().then(st => {
        setUpgradeProgress(st);
        if (st.state === 'launching') {
          toast(st.message || '安装包校验通过，正在自动覆盖升级并重启...');
        } else if (st.state === 'ready_manual') {
          toast(st.message || '已下载更新包，请按提示完成安装');
        } else if (st.state === 'error') {
          toast(st.message || '一键升级失败');
        }
      }).catch(() => {});
    }, 600);
    return () => window.clearInterval(timer);
  }, [isUpgrading, toast]);

  async function handleStartOneClickUpgrade() {
    if (startingUpgrade) return;
    setStartingUpgrade(true);
    try {
      const res = await api.startUpgrade();
      setUpgradeProgress(res.progress);
      if (res.started) {
        toast(`已启动 v${res.progress.targetVersion ?? updateInfo?.latestVersion ?? ''} 一键升级下载...`);
      } else {
        toast(res.progress.message || '当前无法启动一键升级');
      }
    } catch (err) {
      toast(err instanceof Error ? err.message : '启动一键升级失败');
    } finally {
      setStartingUpgrade(false);
    }
  }

  function handleDismissUpdateVersion(ver: string) {
    setDismissedUpdateVer(ver);
    try { localStorage.setItem('aph_dismissed_update_ver', ver); } catch { }
    setShowRepoModal(false);
    toast(`已暂不主动提示 v${ver}，随时可在左下角 GitHub 图标检查更新`);
  }

  useEffect(() => {
    if (!showLogsModal) return;
    void loadDiagnosticLogs(logLevel, logSearch, false);
    const timer = window.setInterval(() => {
      if (!document.hidden) {
        void loadDiagnosticLogs(logLevel, logSearch, true);
      }
    }, 3000);
    return () => window.clearInterval(timer);
  }, [showLogsModal, logLevel, logSearch, loadDiagnosticLogs]);

  useEffect(() => {
    void reloadOverview();
    const unsubWs = connectOverviewStream((ov, rev) => {
      const isStalePreMutationFrame =
        typeof rev === 'number'
        && rev <= lastWsRevRef.current
        && Date.now() - lastTakeoverLocalAtRef.current < 1200;
      if (typeof rev === 'number' && rev > lastWsRevRef.current) {
        lastWsRevRef.current = rev;
      }
      if (isStalePreMutationFrame) {
        setOverview(prev => (prev ? { ...prev, trafficSnapshots: ov.trafficSnapshots } : ov));
        return;
      }
      // 推送完整 WS 帧时同步递增 HTTP 序号，防止滞后在途 getOverview 响应覆盖更新的 WS 快照
      overviewSeqRef.current += 1;
      setOverview(ov);
    }, connected => {
      setWsConnected(connected);
      if (!connected) {
        lastWsRevRef.current = -1;
      }
    });
    return () => unsubWs();
  }, [reloadOverview]);

  useEffect(() => {
    // WebSocket 在线时仅 15s 低频兜底；断线时自动回退高频轮询；标签不可见时挂起
    const intervalMs = wsConnected ? 15000 : (throughputMode === 'realtime' ? 1500 : 4000);
    const timer = window.setInterval(() => {
      if (!document.hidden) {
        void reloadOverview();
      }
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [reloadOverview, throughputMode, wsConnected]);

  useEffect(() => {
    if (!selectedSeatId) return;
    try {
      window.localStorage.setItem('aph_last_selected_seat_id', selectedSeatId);
    } catch {
      // ignore storage quota / private mode
    }
  }, [selectedSeatId]);

  useEffect(() => {
    if (!overview?.seats.length) return;
    if (!overview.seats.some(s => s.id === selectedSeatId)) {
      setSelectedSeatId(overview.seats[0].id);
    }
  }, [overview, selectedSeatId]);

  const hasAnyModalOpen = Boolean(versionJump || showRepoModal || showLogsModal || showManual || showBatch);

  useEffect(() => {
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === 'Escape') {
        if (versionJump) { setVersionJump(null); return; }
        if (showRepoModal) { setShowRepoModal(false); return; }
        if (showLogsModal) { setShowLogsModal(false); return; }
        if (showManual || showBatch) { setShowManual(false); setShowBatch(false); return; }
        return;
      }
      if (!(e.ctrlKey || e.metaKey) || hasAnyModalOpen) return;
      const targetTag = (e.target as HTMLElement | null)?.tagName;
      if (targetTag === 'INPUT' || targetTag === 'TEXTAREA' || targetTag === 'SELECT') return;
      const map: Record<string, TabKey> = {
        '1': 'overview',
        '2': 'usage',
        '3': 'nodes',
        '4': 'apps',
        '5': 'isolation',
        '6': 'settings'
      };
      if (map[e.key]) {
        e.preventDefault();
        setTab(map[e.key]);
      }
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [hasAnyModalOpen, versionJump, showRepoModal, showLogsModal, showManual, showBatch]);

  const project = overview?.project ?? FALLBACK_PROJECT;

  async function handleOpenGitHub() {
    if (isDesktopShell()) {
      sendWindowCommand({ type: 'window:openUrl', url: project.repoUrl });
      toast(`已在系统浏览器打开 ${project.repoSlug}`);
      return;
    }
    try {
      const res = await api.openRepo();
      if (res.opened) {
        toast(`已在系统浏览器打开 ${project.repoSlug}`);
        return;
      }
    } catch {
      // ignore and fall back
    }
    window.open(project.repoUrl, '_blank', 'noopener,noreferrer');
    toast(`已打开 ${project.repoSlug}`);
  }

  async function handleCopyText(text: string, label: string) {
    await navigator.clipboard?.writeText(text);
    toast(`已复制${label}`);
  }

  const lockedNicLabel = overview?.lockedNic
    ? `${overview.lockedNic.name} (${overview.lockedNic.iPv4Address ? maskIp(overview.lockedNic.iPv4Address, privacyMode) : '在线'})`
    : '扫描中';
  const activeSeatsCount = overview?.seats.filter(s => s.enabled).length ?? 0;
  const totalSeatsCount = overview?.seats.length ?? 4;
  const bypassedCount = overview?.excludedVirtualNics.length ?? 0;

  const agyAccounts = overview?.accountPool?.accounts ?? [];
  const pendingVerifyAccounts = agyAccounts.filter(
    a => a.status === 'verify_required' || a.status === 'region_blocked'
  );
  const activePendingVerifyAcct = pendingVerifyAccounts.find(a => a.isActive) ?? null;
  const standbyPendingVerifyCount = pendingVerifyAccounts.filter(a => !a.isActive).length;
  const activeVerifyBannerKey = activePendingVerifyAcct
    ? `${activePendingVerifyAcct.id}:${activePendingVerifyAcct.status}`
    : '';

  // 全自动状态边沿监测：
  // 1) 当账号从正常突变为 verify_required / region_blocked 时立即 Toast 提示，激活号额外温和点亮任务栏图标
  // 2) 当待验证账号经伴随 8s 检测 / 关窗复检 / 换线自愈恢复为 valid 时，主动弹出成功报喜 Toast
  useEffect(() => {
    if (!overview) return;
    const currentMap = new Map<string, string>();
    for (const a of agyAccounts) {
      currentMap.set(a.id, a.status);
    }
    const prevMap = prevAgyStatusMapRef.current;
    prevAgyStatusMapRef.current = currentMap;
    if (!prevMap) return;

    for (const a of agyAccounts) {
      const prev = prevMap.get(a.id);
      if (!prev || prev === a.status) continue;
      const nowPending = a.status === 'verify_required' || a.status === 'region_blocked';
      const wasPending = prev === 'verify_required' || prev === 'region_blocked';
      if (nowPending && !wasPending) {
        if (a.isActive) {
          setDismissedActiveVerifyKey('');
          toast(
            a.status === 'region_blocked'
              ? `⚠ 当前 Antigravity 账号 (${maskEmail(a.email, privacyMode)}) 出口地区受限，请更换节点`
              : `⚠ 当前 Antigravity 账号 (${maskEmail(a.email, privacyMode)}) 需完成 Google 安全验证，请点击顶部横幅一键过验`
          );
          if (isDesktopShell()) {
            sendWindowCommand({ type: 'window:requestAttention' });
          }
        } else {
          setDismissedStandbyVerifyCount(0);
          toast(
            a.status === 'region_blocked'
              ? `⚠ 后台巡检发现待命账号 (${maskEmail(a.email, privacyMode)}) 出口地区受限`
              : `⚠ 后台巡检发现待命账号 (${maskEmail(a.email, privacyMode)}) 需完成 Google 验证`
          );
        }
      } else if (wasPending && a.status === 'valid') {
        toast(`🎉 账号 ${maskEmail(a.email, privacyMode)} 已通过 Google 验证，配额已自动恢复！`);
      }
    }
  }, [overview, agyAccounts, privacyMode, toast]);

  function openVerifyAccountsPanel(opts?: { accountId?: string; openVault?: boolean; filterVerify?: boolean }) {
    setSelectedSeatId('agy');
    setTab('apps');
    setFocusVerifyTarget({
      accountId: opts?.accountId,
      openVault: opts?.openVault,
      filterVerify: opts?.filterVerify,
      seq: Date.now()
    });
  }

  async function handleGlobalQuickVerify(accountId: string, hasVault: boolean) {
    if (launchingGlobalVerify) return;
    setLaunchingGlobalVerify(true);
    try {
      const res = await api.launchAgyVerifyBrowser(accountId, { mode: 'verify' });
      openVerifyAccountsPanel({ accountId, openVault: hasVault, filterVerify: false });
      toast(maskSensitiveText(res.message, privacyMode));
    } catch (err) {
      toast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '拉起专线隔离验证浏览器失败');
      openVerifyAccountsPanel({ accountId, openVault: hasVault, filterVerify: false });
    } finally {
      setLaunchingGlobalVerify(false);
    }
  }

  const navItems: { key: TabKey; label: string; icon: React.ReactNode }[] = [
    { key: 'overview', label: '控制台', icon: <OverviewNavIcon /> },
    { key: 'usage', label: '用量统计', icon: <UsageNavIcon /> },
    { key: 'nodes', label: `独立线路 (${overview?.nodes.length ?? 0})`, icon: <NodesNavIcon /> },
    {
      key: 'apps',
      label:
        pendingVerifyAccounts.length > 0
          ? `多账号与应用接管 · ${pendingVerifyAccounts.length} 个账号待验证`
          : '多账号与应用接管',
      icon: <AppsNavIcon />
    },
    { key: 'isolation', label: '网卡隔离与熔断', icon: <IsolationNavIcon /> },
    { key: 'settings', label: '系统设置 (WebDAV / 偏好)', icon: <SettingsNavIcon /> }
  ];

  const activeNavIdx = Math.max(0, navItems.findIndex(item => item.key === tab));

  return (
    <div className="app-shell">
      <WindowResizeHandles />

      {/* 1. 左侧纯白极简图标栏 (72px) */}
      <aside className="left-rail" aria-label="主导航">
        <div
          className="rail-logo-slot"
          title={`${project.name} v${project.version} · 按住可拖动窗口`}
          onMouseDown={startWindowDrag}
          onDoubleClick={toggleWindowMaximizeOnDoubleClick}
        >
          <BrandLogoIcon size={25} />
        </div>

        <nav className="rail-nav">
          <div
            className="rail-active-indicator"
            style={{ transform: `translate3d(0, ${activeNavIdx * 54}px, 0)` }}
            aria-hidden="true"
          />
          {navItems.map(item => (
            <button
              key={item.key}
              type="button"
              className={`rail-btn ${tab === item.key ? 'active' : ''}`}
              aria-label={item.label}
              onClick={() => setTab(item.key)}
            >
              {item.icon}
              {item.key === 'apps' && pendingVerifyAccounts.length > 0 && (
                <span className="rail-verify-badge num" aria-hidden="true">
                  {pendingVerifyAccounts.length > 9 ? '9+' : pendingVerifyAccounts.length}
                </span>
              )}
              <span className="rail-tooltip">{item.label}</span>
            </button>
          ))}
        </nav>

        <div className="rail-bottom">
          <button
            type="button"
            className="rail-utility-btn"
            aria-label="打开或隐藏置顶极简悬浮监控卡片"
            onClick={() => {
              if (isDesktopShell()) {
                sendWindowCommand({ type: 'window:toggleMini' });
                toast('已切换桌面置顶悬浮监控窗');
              } else {
                window.open('/?mini=1', 'aph_mini', 'width=300,height=170');
              }
            }}
          >
            <MiniFloatIcon size={17} />
            <span className="rail-tooltip">置顶悬浮监控窗</span>
          </button>

          <button
            type="button"
            className={`rail-utility-btn ${privacyMode ? 'active-privacy' : ''}`}
            aria-label="切换全局隐私护盾打码模式"
            onClick={handleTogglePrivacyMode}
          >
            <ShieldPrivacyIcon masked={privacyMode} size={17} />
            <span className="rail-tooltip">
              {privacyMode ? '隐私护盾已开启 · 截屏防泄密' : '隐私护盾 · 隐藏真实 IP 与地址'}
            </span>
          </button>

          <button
            type="button"
            className="rail-utility-btn"
            aria-label="打开脱敏运行日志与诊断中心"
            onClick={() => setShowLogsModal(true)}
          >
            <TerminalLogIcon size={17} />
            <span className="rail-tooltip">运行日志 &amp; 诊断</span>
          </button>

          <button
            type="button"
            className={`rail-utility-btn ${updateInfo?.hasUpdate ? 'has-badge' : ''}`}
            aria-label="打开 GitHub 开源项目信息"
            onClick={() => setShowRepoModal(true)}
          >
            <GitHubIcon size={17} />
            <span className="rail-tooltip">
              {updateInfo?.hasUpdate
                ? `发现新版本 v${updateInfo.latestVersion} · 点击查看`
                : `${project.repoSlug} v${project.version}`}
            </span>
          </button>

          <button
            type="button"
            className="rail-utility-btn"
            aria-label="切换主题模式（跟随系统 / 浅色 / 深色）"
            onClick={() => {
              const next = nextThemePreference(themePref);
              setThemePref(next);
              saveThemePreference(next);
              toast(
                next === 'system'
                  ? `已切换：跟随系统（当前${resolveTheme('system') === 'dark' ? '深色' : '浅色'}）`
                  : next === 'light'
                    ? '已切换：浅色模式'
                    : '已切换：深色模式'
              );
            }}
          >
            {themePref === 'system' ? (
              <SystemThemeIcon size={17} />
            ) : themePref === 'light' ? (
              <SunIcon size={17} />
            ) : (
              <MoonIcon size={17} />
            )}
            <span className="rail-tooltip">
              {themePref === 'system'
                ? `跟随系统（当前${resolvedTheme === 'dark' ? '深色' : '浅色'}）· 点按切浅色`
                : themePref === 'light'
                  ? '浅色模式 · 点按切深色'
                  : '深色模式 · 点按跟随系统'}
            </span>
          </button>
        </div>
      </aside>

      {/* 2. 中间冷灰雾白主画布 */}
      <div className="center-column">
        <header
          className="top-bar"
          onMouseDown={startWindowDrag}
          onDoubleClick={toggleWindowMaximizeOnDoubleClick}
        >
          <h1 className="top-title">{TAB_TITLES[tab]}</h1>

          <div className="top-telemetry-row">
            <span className="top-metric-item top-metric-nic" title={`物理网卡: ${lockedNicLabel}`}>
              <span className="top-dot-live" />
              <span className="top-metric-label">物理网卡:</span>
              <span className="top-metric-val num">{lockedNicLabel}</span>
            </span>
            <span className="top-metric-item">
              <span className="top-metric-label">绕过隧道:</span>
              <span className="top-metric-val num">{bypassedCount} 个</span>
            </span>
            <span className="top-metric-item">
              <span className="top-metric-label">活跃席位:</span>
              <span className="top-metric-val num">{activeSeatsCount}/{totalSeatsCount}</span>
            </span>
            <span className="top-metric-item top-metric-ipv6">
              <span className="top-metric-label">IPv6:</span>
              <span
                className="top-metric-val"
                style={{ color: overview?.isolation.enableIpv6 ? 'var(--accent-indigo)' : 'var(--text-secondary)' }}
              >
                {overview?.isolation.enableIpv6 ? '已开启' : '已关闭'}
              </span>
            </span>
            <span
              className="top-metric-item"
              title={
                overview?.totalMemoryMb
                  ? `Rust 核心服务: ${overview.memoryMb} MB\n含 WebView2 界面进程树 (${overview.processTreeCount ?? 1} 个进程) 合计: ${overview.totalMemoryMb} MB`
                  : `Rust 核心服务内存: ${overview?.memoryMb ?? '—'} MB`
              }
            >
              <span className="top-metric-label">核心内存:</span>
              <span className="top-metric-val num">{overview?.memoryMb ?? '—'} MB</span>
            </span>
            {activePendingVerifyAcct && (
              <button
                type="button"
                className="pill-tag pill-tag--xs tag-amber"
                style={{ border: 'none', cursor: 'pointer', flexShrink: 0 }}
                title="当前正在使用的 Antigravity 账号需要验证或切换地区节点，点击立即前往处理"
                onClick={() =>
                  openVerifyAccountsPanel({
                    accountId: activePendingVerifyAcct.id,
                    openVault:
                      activePendingVerifyAcct.hasPassword ||
                      activePendingVerifyAcct.hasTotp ||
                      activePendingVerifyAcct.hasRecoveryEmail
                  })
                }
              >
                {activePendingVerifyAcct.status === 'region_blocked' ? '⚠ 节点地区受限' : '⚠ 当前号需验证'}
              </button>
            )}
            {overview?.quotaSummary && (
              <button
                type="button"
                className={`pill-tag pill-tag--xs ${overview.quotaSummary.headlineTone === 'critical' ? 'tag-coral' : (overview.quotaSummary.headlineTone === 'warn' ? 'tag-amber' : 'tag-emerald')}`}
                style={{ border: 'none', cursor: 'pointer', flexShrink: 0 }}
                title="点击查看多 Agent 额度窗口与订阅流量详情"
                onClick={() => setTab('usage')}
              >
                {overview.quotaSummary.headlineStatus}
              </button>
            )}
            {updateInfo?.hasUpdate && updateInfo.latestVersion !== dismissedUpdateVer && (
              <button
                type="button"
                className="update-pill-btn num"
                title={`GitHub 发现新版本 v${updateInfo.latestVersion}（当前 v${project.version}），点击查看详情并一键升级`}
                onClick={() => setShowRepoModal(true)}
              >
                <span className="update-pill-dot" />
                <span>
                  {upgradeProgress?.state === 'downloading' || upgradeProgress?.state === 'verifying'
                    ? `升级中 ${upgradeProgress.percent}%`
                    : `v${updateInfo.latestVersion} 升级`}
                </span>
              </button>
            )}
          </div>
        </header>

        <main className="canvas-scroll">
          {overview && activePendingVerifyAcct && dismissedActiveVerifyKey !== activeVerifyBannerKey && (
            <div className="global-verify-banner is-active-urgent" role="alert">
              <div className="global-verify-banner-text">
                <span className="agy-verify-badge">
                  {activePendingVerifyAcct.status === 'region_blocked' ? '⚠ 出口地区受限' : '⚠ 当前使用中账号需验证'}
                </span>
                <span>
                  Antigravity 当前账号{' '}
                  <strong>{maskEmail(activePendingVerifyAcct.email, privacyMode)}</strong>{' '}
                  {activePendingVerifyAcct.status === 'region_blocked'
                    ? '当前绑定出口地区不受 Google 支持，切换美/日/新节点后自动复检恢复。'
                    : '触发了 Google Cloud Code 安全验证，可能导致 IDE 对话中断。'}
                </span>
              </div>
              <div className="global-verify-banner-actions">
                {activePendingVerifyAcct.status === 'verify_required' && (
                  <button
                    type="button"
                    className="btn-pill btn-amber-solid btn-xs"
                    disabled={launchingGlobalVerify}
                    onClick={() =>
                      void handleGlobalQuickVerify(
                        activePendingVerifyAcct.id,
                        activePendingVerifyAcct.hasPassword ||
                          activePendingVerifyAcct.hasTotp ||
                          activePendingVerifyAcct.hasRecoveryEmail
                      )
                    }
                  >
                    {launchingGlobalVerify ? '启动中...' : '🛡 立即专线隔离验证'}
                  </button>
                )}
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={() =>
                    openVerifyAccountsPanel({
                      accountId: activePendingVerifyAcct.id,
                      openVault:
                        activePendingVerifyAcct.hasPassword ||
                        activePendingVerifyAcct.hasTotp ||
                        activePendingVerifyAcct.hasRecoveryEmail
                    })
                  }
                >
                  {activePendingVerifyAcct.status === 'region_blocked' ? '去切换出口节点' : '去账号池切换备用号'}
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={() => setDismissedActiveVerifyKey(activeVerifyBannerKey)}
                >
                  稍后
                </button>
              </div>
            </div>
          )}

          {overview &&
            !activePendingVerifyAcct &&
            standbyPendingVerifyCount > 0 &&
            tab !== 'apps' &&
            dismissedStandbyVerifyCount !== standbyPendingVerifyCount && (
              <div className="global-verify-banner is-standby-soft">
                <div className="global-verify-banner-text">
                  <span className="agy-verify-badge">⚠ 巡检提醒</span>
                  <span>
                    后台自动巡检检测到 <strong>{standbyPendingVerifyCount}</strong> 个待命 Antigravity 账号需完成 Google 验证或切换节点地区（不影响当前使用中的主号）。
                  </span>
                </div>
                <div className="global-verify-banner-actions">
                  <button
                    type="button"
                    className="btn-pill btn-amber-soft btn-xs"
                    onClick={() => openVerifyAccountsPanel({ filterVerify: true })}
                  >
                    前往一键处理 →
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-xs"
                    onClick={() => setDismissedStandbyVerifyCount(standbyPendingVerifyCount)}
                  >
                    忽略
                  </button>
                </div>
              </div>
            )}

          {!overview ? (
            <div className="surface-card surface-card-pad" style={{ textAlign: 'center', color: 'var(--text-secondary)' }}>
              正在连接 Agent Proxy Hub 本地核心网关...
            </div>
          ) : (
            <div key={tab} className="view-stage-enter">
              {tab === 'overview' && (
                <OverviewView
                  data={overview}
                  selectedSeatId={selectedSeatId}
                  privacyMode={privacyMode}
                  onSelectSeat={setSelectedSeatId}
                  onReload={reloadOverview}
                  onToast={toast}
                  onOpenBatch={() => { setTab('nodes'); setShowBatch(true); }}
                  onGoStats={() => setTab('usage')}
                />
              )}
              {tab === 'usage' && <UsageStatsView privacyMode={privacyMode} onToast={toast} />}
              {tab === 'nodes' && (
                <NodesView
                  nodes={overview.nodes}
                  subscriptions={overview.subscriptions ?? []}
                  trafficPools={overview.quotaSummary?.trafficPools ?? []}
                  privacyMode={privacyMode}
                  autoHealthCheckEnabled={overview.isolation.autoHealthCheckEnabled ?? true}
                  autoHealthCheckMinutes={overview.isolation.autoHealthCheckMinutes ?? 5}
                  showManual={showManual}
                  showBatch={showBatch}
                  onCloseModals={() => { setShowManual(false); setShowBatch(false); }}
                  onOpenManual={() => setShowManual(true)}
                  onOpenBatch={() => setShowBatch(true)}
                  onToggleAutoHealthCheck={async () => {
                    const next = !(overview.isolation.autoHealthCheckEnabled ?? true);
                    await api.updateIsolation({ autoHealthCheckEnabled: next });
                    await reloadOverview();
                    toast(next
                      ? `已开启每 ${overview.isolation.autoHealthCheckMinutes ?? 5} 分钟后台无感自动验真`
                      : '已暂停后台自动验真');
                  }}
                  onReload={reloadOverview}
                  onToast={toast}
                />
              )}
              {tab === 'apps' && (
                <AppsCliView
                  data={overview}
                  selectedSeatId={selectedSeatId}
                  onSelectSeat={setSelectedSeatId}
                  privacyMode={privacyMode}
                  focusVerifyTarget={focusVerifyTarget}
                  onReload={reloadOverview}
                  onApplyTakeover={applyTakeoverSnapshot}
                  onOpenSettings={() => setTab('settings')}
                  onToast={toast}
                />
              )}
              {tab === 'isolation' && (
                <IsolationView
                  privacyMode={privacyMode}
                  onReloadOverview={reloadOverview}
                  onOpenSettings={() => setTab('settings')}
                  onToast={toast}
                />
              )}
              {tab === 'settings' && (
                <SettingsView
                  privacyMode={privacyMode}
                  onReloadOverview={reloadOverview}
                  onToast={toast}
                />
              )}
            </div>
          )}
        </main>
      </div>

      {/* 3. 右侧主题自适应常驻检视栏 (308px) */}
      <RightInspector
        project={project}
        overview={overview}
        selectedSeatId={selectedSeatId}
        privacyMode={privacyMode}
        throughputMode={throughputMode}
        onChangeThroughputMode={handleChangeThroughputMode}
        maximized={maximized}
        onReload={reloadOverview}
        onApplyTakeover={applyTakeoverSnapshot}
        onToast={toast}
        onOpenBatch={() => { setTab('nodes'); setShowBatch(true); }}
      />

      {/* 升级后首次启动版本跃迁更新日志弹窗 */}
      {versionJump && (
        <div className="modal-backdrop" onClick={() => setVersionJump(null)}>
          <div className="modal-surface narrow" style={{ maxWidth: 520 }} onClick={e => e.stopPropagation()}>
            <div style={{ padding: '18px 22px 12px', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <strong style={{ fontSize: 15 }}>已成功升级至 v{versionJump.currentVersion}</strong>
                {versionJump.previousVersion && (
                  <span className="pill-tag pill-tag--xs tag-emerald num">
                    v{versionJump.previousVersion} → v{versionJump.currentVersion}
                  </span>
                )}
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setVersionJump(null)}>知道了</button>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '14px 22px 18px', display: 'flex', flexDirection: 'column', gap: 8 }}>
              <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>本版本核心升级亮点：</div>
              <ul style={{ margin: 0, paddingLeft: 18, maxHeight: '55vh', overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6, fontSize: 12.5, color: 'var(--text-primary)', lineHeight: 1.55 }}>
                {versionJump.highlights.map((h, i) => <li key={i}>{h}</li>)}
              </ul>
            </div>
          </div>
        </div>
      )}

      {/* 单层极简 GitHub 项目信息与更新检查浮窗 */}
      {showRepoModal && (
        <div className="modal-backdrop" onClick={() => setShowRepoModal(false)}>
          <div className="modal-surface narrow" style={{ maxWidth: 560 }} onClick={e => e.stopPropagation()}>
            <div style={{ padding: '20px 22px 16px', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 12 }}>
                <div
                  style={{
                    width: 42,
                    height: 42,
                    borderRadius: 12,
                    background: 'var(--bg-subtle)',
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'center',
                    color: 'var(--text-primary)'
                  }}
                >
                  <GitHubIcon size={20} />
                </div>
                <div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                    <strong style={{ fontSize: 15.5 }}>{project.name}</strong>
                    <span className="pill-tag tag-indigo num">v{project.version}</span>
                    {updateInfo?.hasUpdate && (
                      <span className="pill-tag tag-emerald num">新版 v{updateInfo.latestVersion}</span>
                    )}
                  </div>
                  <div className="num" style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                    <span className="mono">{project.repoSlug}</span> · {project.author}
                  </div>
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setShowRepoModal(false)}>关闭</button>
            </div>

            <div className="soft-divider" />

            <div style={{ padding: '16px 22px', display: 'flex', flexDirection: 'column', gap: 12 }}>
              <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', lineHeight: 1.6 }}>
                {project.description}。支持物理网卡直绑绕过 Clash/Wintun、Fake-IP TLS SNI 还原、出口国家门禁、全协议静态代理调度与免解密双源 AI 用量统计。
              </div>

              {updateInfo?.hasUpdate && (
                <div style={{ background: 'var(--bg-subtle)', borderRadius: 10, padding: '10px 12px', display: 'flex', flexDirection: 'column', gap: 8 }}>
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                    <div style={{ fontSize: 12, fontWeight: 700, color: 'var(--accent-emerald-text)' }}>
                      🎉 发现新版本 v{updateInfo.latestVersion}
                      {updateInfo.assetSizeBytes ? ` · ${(updateInfo.assetSizeBytes / 1024 / 1024).toFixed(1)} MB` : ''}
                    </div>
                    {updateInfo.publishedAt && (
                      <span className="num" style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                        {new Date(updateInfo.publishedAt).toLocaleDateString('zh-CN')}
                      </span>
                    )}
                  </div>
                  {updateInfo.releaseNotes && (
                    <pre style={{ margin: 0, maxHeight: 130, overflowY: 'auto', fontFamily: 'var(--font-sans)', fontSize: 11.5, whiteSpace: 'pre-wrap', color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                      {updateInfo.releaseNotes.slice(0, 800)}
                    </pre>
                  )}
                  {upgradeProgress && upgradeProgress.state !== 'idle' && (
                    <div style={{ display: 'flex', flexDirection: 'column', gap: 5, paddingTop: 4, borderTop: '1px solid var(--divider)' }}>
                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 11.5 }}>
                        <span style={{ color: upgradeProgress.state === 'error' ? 'var(--accent-coral-text)' : 'var(--text-primary)', fontWeight: 600 }}>
                          {upgradeProgress.message}
                        </span>
                        <span className="num" style={{ fontWeight: 700, color: 'var(--accent-indigo)' }}>
                          {upgradeProgress.percent}%
                        </span>
                      </div>
                      <div className="meter-track" style={{ height: 6 }}>
                        <div
                          className={`meter-fill ${upgradeProgress.state === 'error' ? 'tone-critical' : 'tone-ok'}`}
                          style={{ width: `${Math.max(4, upgradeProgress.percent)}%` }}
                        />
                      </div>
                    </div>
                  )}
                </div>
              )}

              <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
                <span className="pill-tag tag-emerald">IP_UNICAST_IF / IP_BOUND_IF 直绑</span>
                <span className="pill-tag tag-indigo mono">AES-256-GCM 凭据加密</span>
                <span className="pill-tag tag-neutral">Windows &amp; macOS</span>
              </div>

              <div className="code-surface" style={{ padding: '11px 14px' }}>
                {`git clone ${project.cloneUrl}`}
              </div>
            </div>

            <div className="modal-footer-bar" style={{ justifyContent: 'space-between', flexWrap: 'wrap', gap: 8 }}>
              <div style={{ display: 'flex', gap: 8 }}>
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => handleCopyText(project.repoUrl, '仓库链接')}>复制链接</button>
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => handleCheckUpdate(true)} disabled={checkingUpdate}>
                  <RefreshSpinIcon size={12} spinning={checkingUpdate} />
                  <span>{checkingUpdate ? '检查中' : '检查更新'}</span>
                </button>
                {updateInfo?.hasUpdate && (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => handleDismissUpdateVersion(updateInfo.latestVersion)}
                  >
                    暂不提醒
                  </button>
                )}
              </div>
              {updateInfo?.hasUpdate ? (
                <div style={{ display: 'flex', gap: 8 }}>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => void api.openRepo(updateInfo.htmlUrl).then(() => toast('已在浏览器打开发布页'))}
                  >
                    打开发布页
                  </button>
                  {updateInfo.canOneClickUpgrade && (
                    <button
                      type="button"
                      className="btn-pill btn-indigo"
                      disabled={startingUpgrade || upgradeProgress?.state === 'downloading' || upgradeProgress?.state === 'verifying' || upgradeProgress?.state === 'launching'}
                      onClick={() => void handleStartOneClickUpgrade()}
                    >
                      <span>
                        {upgradeProgress?.state === 'downloading'
                          ? `下载中 ${upgradeProgress.percent}%`
                          : upgradeProgress?.state === 'verifying'
                            ? '校验 SHA-256...'
                            : upgradeProgress?.state === 'launching'
                              ? '正在覆盖安装...'
                              : `一键升级 v${updateInfo.latestVersion}`}
                      </span>
                    </button>
                  )}
                </div>
              ) : (
                <button type="button" className="btn-pill btn-indigo" onClick={handleOpenGitHub}>
                  <GitHubIcon size={14} />
                  <span>打开 GitHub 仓库</span>
                </button>
              )}
            </div>
          </div>
        </div>
      )}

      {/* 脱敏运行日志与诊断中心弹窗 */}
      {showLogsModal && (
        <div className="modal-backdrop" onClick={() => setShowLogsModal(false)}>
          <div className="modal-surface wide-import" onClick={e => e.stopPropagation()}>
            <div style={{ padding: '16px 22px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
              <div>
                <div style={{ fontSize: 15.5, fontWeight: 700, color: 'var(--text-primary)' }}>运行日志与脱敏诊断中心</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  自动过滤所有代理密码、Bearer Token 与加密载荷；记录 NIC 锁定、订阅同步、国家门禁与熔断事件
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setShowLogsModal(false)}>关闭</button>
            </div>
            <div className="soft-divider" />

            <div style={{ padding: '12px 22px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
              <SegmentedTabs<'ALL' | 'INFO' | 'WARN' | 'ERROR'>
                value={logLevel}
                onChange={setLogLevel}
                items={[
                  { value: 'ALL', label: '全部' },
                  { value: 'INFO', label: 'INFO' },
                  { value: 'WARN', label: 'WARN' },
                  { value: 'ERROR', label: 'ERROR' }
                ]}
              />
              <div style={{ display: 'flex', gap: 8, flex: 1, justifyContent: 'flex-end', minWidth: 220 }}>
                <input
                  className="clean-input"
                  style={{ maxWidth: 240, height: 32, fontSize: 12 }}
                  placeholder="搜索分类或关键字（如 GUARD / SUB）..."
                  value={logSearch}
                  onChange={e => setLogSearch(e.target.value)}
                />
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => void loadDiagnosticLogs()}>刷新</button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  onClick={() => void api.clearDiagnosticLogs().then(() => { setLogs([]); toast('已清空内存运行日志'); })}
                >
                  清空
                </button>
              </div>
            </div>

            <div style={{ padding: '0 22px 16px', maxHeight: '54vh', overflowY: 'auto' }}>
              {logsError ? (
                <div style={{ padding: 28, textAlign: 'center', color: 'var(--accent-coral-text)', fontSize: 12.5, display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 10 }}>
                  <span>读取运行日志失败：{logsError}</span>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => void loadDiagnosticLogs(logLevel, logSearch, false)}
                  >
                    立即重试
                  </button>
                </div>
              ) : logsLoading && logs.length === 0 ? (
                <div style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)', fontSize: 12.5 }}>
                  正在加载运行事件日志...
                </div>
              ) : logs.length === 0 ? (
                <div style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)', fontSize: 12.5 }}>
                  暂无匹配的运行事件记录
                </div>
              ) : (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                  {logs.map((item, idx) => (
                    <div
                      key={`${item.timestamp}-${idx}`}
                      style={{
                        background: 'var(--bg-subtle)',
                        borderRadius: 9,
                        padding: '8px 12px',
                        display: 'grid',
                        gridTemplateColumns: '76px 56px 64px minmax(0, 1fr)',
                        gap: 10,
                        alignItems: 'center',
                        fontSize: 11.5
                      }}
                    >
                      <span className="num" style={{ color: 'var(--text-muted)' }}>
                        {new Date(item.timestamp).toLocaleTimeString('zh-CN', { hour12: false })}
                      </span>
                      <span className={`pill-tag ${item.level === 'ERROR' ? 'tag-coral' : (item.level === 'WARN' ? 'tag-amber' : 'tag-emerald')} mono`}>
                        {item.level}
                      </span>
                      <span className="pill-tag tag-neutral mono">{item.category}</span>
                      <span style={{ color: 'var(--text-primary)', wordBreak: 'break-all' }}>{item.message}</span>
                    </div>
                  ))}
                </div>
              )}
            </div>

            <div className="modal-footer-bar" style={{ justifyContent: 'space-between' }}>
              <span className="num" style={{ fontSize: 12, color: 'var(--text-muted)' }}>
                当前显示 {logs.length} 条脱敏事件 · 日志目录 ~/.agent-proxy-hub/logs/
              </span>
              <button
                type="button"
                className="btn-pill btn-indigo btn-sm"
                onClick={() => {
                  const summary = logs.slice(0, 60).map(l => `[${l.timestamp}] [${l.level}] [${l.category}] ${l.message}`).join('\n');
                  void handleCopyText(summary || '暂无日志', '脱敏诊断摘要');
                }}
              >
                复制脱敏诊断摘要
              </button>
            </div>
          </div>
        </div>
      )}

      {toasts.length > 0 && (
        <div className="toast-stack" role="status" aria-live="polite">
          {toasts.map(item => (
            <div
              key={item.id}
              className={`toast-card tone-${item.tone} ${item.paused ? 'is-paused' : ''}`}
              onMouseEnter={() => pauseToast(item.id)}
              onMouseLeave={() => resumeToast(item.id)}
            >
              <span className="toast-icon" aria-hidden="true">
                {item.tone === 'success' ? '✓' : item.tone === 'error' ? '!' : item.tone === 'warn' ? '!' : 'i'}
              </span>
              <span className="toast-text">{item.message}</span>
              <button
                type="button"
                className="toast-close"
                aria-label="关闭提示"
                title="关闭提示（鼠标悬停可暂停自动消失）"
                onClick={() => dismissToast(item.id)}
              >
                ×
              </button>
              <span className="toast-progress-track" aria-hidden="true">
                <span
                  className="toast-progress-fill"
                  style={{ animationDuration: `${item.durationMs}ms` }}
                />
              </span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
