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
import {
  LANGUAGE_LABELS,
  LANGUAGE_SHORT_CODES,
  useI18n,
  type LanguagePreference
} from './i18n';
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
  const isError =
    /失败|错误|异常|超时|吊销|无效|未找到|拒绝|中断|无法|拦截|报错|出错|请先|不支持|failed|error|timeout|timed out|revoked|invalid|not found|denied|unable|cannot|blocked|ошибк|не удалось|истек|отозван|некоррект|не найден|запрещ|невозмож/i.test(m);
  if (isError) {
    return { tone: 'error', durationMs: 8500 };
  }
  const isWarn =
    /⚠|待验证|受限|暂停|离线|偏低|跳过|回滚|未检测到|已取消|暂不|注意|verify|restricted|paused|offline|skipped|rolled back|cancelled|muted|проверк|огранич|пауза|офлайн|пропущ|отмен|скрыт/i.test(m);
  if (isWarn) {
    return { tone: 'warn', durationMs: 7000 };
  }
  const isSuccess =
    /🎉|成功|完成|已接管|已还原|已开启|已关闭|已启用|已保存|已复制|已切换|已刷新|已同步|已恢复|已更新|已移除|已清除|已加密|已打开|已启动|已写入|已是最新|success|completed|enabled|disabled|saved|copied|switched|refreshed|synced|restored|updated|removed|cleared|opened|started|latest|успешно|выполн|включен|выключен|сохранен|скопирован|изменён|переключ|обновлен|синхрониз|восстановлен|очищен|открыт|актуальна/i.test(m);
  const longText = m.length > 42;
  if (isSuccess) {
    return { tone: 'success', durationMs: longText ? 6500 : 5000 };
  }
  return { tone: 'info', durationMs: longText ? 6500 : 5200 };
}

export const App: React.FC = () => {
  const {
    t,
    tp,
    locale,
    preference: langPref,
    setLanguage,
    formatDate,
    formatTime,
    translateBackend
  } = useI18n();
  const query = new URLSearchParams(window.location.search);
  const initialTab = (query.get('view') as TabKey) || 'overview';

  const tabTitles: Record<TabKey, string> = {
    overview: t('common.nav.overview'),
    usage: t('common.nav.usage'),
    nodes: t('common.nav.nodes'),
    apps: t('common.nav.apps'),
    isolation: t('common.nav.isolation'),
    settings: t('common.nav.settings')
  };
  const [showLangMenu, setShowLangMenu] = useState(false);
  const langWrapRef = useRef<HTMLDivElement>(null);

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
    const raw = (msg ?? '').trim();
    if (!raw) return;
    const text = translateBackend(raw);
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
  }, [scheduleToastDismiss, translateBackend]);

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
      toast(next ? t('common.rail.privacyOnToast') : t('common.rail.privacyOffToast'));
      return next;
    });
  }, [toast, t]);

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
      setLogsError(err instanceof Error ? translateBackend(err.message) : t('common.logs.loadFailed'));
    } finally {
      logsInFlightRef.current = false;
      if (!silent) setLogsLoading(false);
    }
  }, [logLevel, logSearch, t, translateBackend]);

  const handleCheckUpdate = useCallback(async (force = false) => {
    setCheckingUpdate(true);
    try {
      const res = await api.checkUpdate(force);
      setUpdateInfo(res);
      if (force) {
        if (res.hasUpdate) {
          toast(t('common.about.updateFoundToast', { latest: res.latestVersion, current: res.currentVersion }));
        } else if (res.ok) {
          toast(t('common.about.updateLatestToast', { current: res.currentVersion }));
        } else {
          toast(t('common.about.updateFailedToast', { error: res.error ? translateBackend(res.error) : t('common.about.checkNetworkFallback') }));
        }
      }
    } finally {
      setCheckingUpdate(false);
    }
  }, [toast, t, translateBackend]);

  useEffect(() => {
    const vj = window.setTimeout(() => {
      void api.checkVersionJump(locale).then(res => {
        if (res.jumped) setVersionJump(res);
      }).catch(() => {});
    }, 1400);
    const tTimer = window.setTimeout(() => {
      void api.checkUpdate(false).then(res => {
        setUpdateInfo(res);
        if (res.hasUpdate && res.latestVersion !== dismissedUpdateVerRef.current) {
          toast(t('common.about.updateBannerToast', { version: res.latestVersion }));
        }
      }).catch(() => {});
    }, 3000);
    return () => {
      window.clearTimeout(vj);
      window.clearTimeout(tTimer);
    };
    // 仅在首次挂载后触发一次版本跃迁与自动更新检查
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!showLangMenu) return;
    const onDown = (ev: MouseEvent) => {
      if (langWrapRef.current && !langWrapRef.current.contains(ev.target as Node)) {
        setShowLangMenu(false);
      }
    };
    document.addEventListener('mousedown', onDown);
    return () => document.removeEventListener('mousedown', onDown);
  }, [showLangMenu]);

  const isUpgrading = upgradeProgress?.state === 'downloading' || upgradeProgress?.state === 'verifying';

  useEffect(() => {
    if (!isUpgrading) return;
    const timer = window.setInterval(() => {
      void api.getUpgradeStatus().then(st => {
        setUpgradeProgress(st);
        if (st.state === 'launching') {
          toast(st.message || t('common.about.upgradeVerifiedToast'));
        } else if (st.state === 'ready_manual') {
          toast(st.message || t('common.about.upgradeManualToast'));
        } else if (st.state === 'error') {
          toast(st.message || t('common.about.upgradeErrorToast'));
        }
      }).catch(() => {});
    }, 600);
    return () => window.clearInterval(timer);
  }, [isUpgrading, toast, t]);

  async function handleStartOneClickUpgrade() {
    if (startingUpgrade) return;
    setStartingUpgrade(true);
    try {
      const res = await api.startUpgrade();
      setUpgradeProgress(res.progress);
      if (res.started) {
        toast(t('common.about.upgradeStartedToast', { version: res.progress.targetVersion ?? updateInfo?.latestVersion ?? '' }));
      } else {
        toast(res.progress.message || t('common.about.upgradeCannotStartToast'));
      }
    } catch (err) {
      toast(err instanceof Error ? err.message : t('common.about.upgradeStartErrorToast'));
    } finally {
      setStartingUpgrade(false);
    }
  }

  function handleDismissUpdateVersion(ver: string) {
    setDismissedUpdateVer(ver);
    try { localStorage.setItem('aph_dismissed_update_ver', ver); } catch { }
    setShowRepoModal(false);
    toast(t('common.about.dismissedVersionToast', { version: ver }));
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
        if (showLangMenu) { setShowLangMenu(false); return; }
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
  }, [hasAnyModalOpen, showLangMenu, versionJump, showRepoModal, showLogsModal, showManual, showBatch]);

  const project = overview?.project ?? FALLBACK_PROJECT;

  async function handleOpenGitHub() {
    if (isDesktopShell()) {
      sendWindowCommand({ type: 'window:openUrl', url: project.repoUrl });
      toast(t('common.about.openedInBrowserToast', { slug: project.repoSlug }));
      return;
    }
    try {
      const res = await api.openRepo();
      if (res.opened) {
        toast(t('common.about.openedInBrowserToast', { slug: project.repoSlug }));
        return;
      }
    } catch {
      // ignore and fall back
    }
    window.open(project.repoUrl, '_blank', 'noopener,noreferrer');
    toast(t('common.about.openedRepoToast', { slug: project.repoSlug }));
  }

  async function handleCopyText(text: string, label: string) {
    await navigator.clipboard?.writeText(text);
    toast(t('common.about.copiedItemToast', { label }));
  }

  const lockedNicLabel = overview?.lockedNic
    ? `${overview.lockedNic.name} (${overview.lockedNic.iPv4Address ? maskIp(overview.lockedNic.iPv4Address, privacyMode) : t('common.topbar.online')})`
    : t('common.topbar.scanning');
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
              ? t('common.verifyBanner.edgeActiveRegionToast', { email: maskEmail(a.email, privacyMode) })
              : t('common.verifyBanner.edgeActiveVerifyToast', { email: maskEmail(a.email, privacyMode) })
          );
          if (isDesktopShell()) {
            sendWindowCommand({ type: 'window:requestAttention' });
          }
        } else {
          setDismissedStandbyVerifyCount(0);
          toast(
            a.status === 'region_blocked'
              ? t('common.verifyBanner.edgeStandbyRegionToast', { email: maskEmail(a.email, privacyMode) })
              : t('common.verifyBanner.edgeStandbyVerifyToast', { email: maskEmail(a.email, privacyMode) })
          );
        }
      } else if (wasPending && a.status === 'valid') {
        toast(t('common.verifyBanner.edgeRecoveredToast', { email: maskEmail(a.email, privacyMode) }));
      }
    }
  }, [overview, agyAccounts, privacyMode, toast, t]);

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
      toast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : t('common.verifyBanner.launchVerifyFailed'));
      openVerifyAccountsPanel({ accountId, openVault: hasVault, filterVerify: false });
    } finally {
      setLaunchingGlobalVerify(false);
    }
  }

  const navItems: { key: TabKey; label: string; icon: React.ReactNode }[] = [
    { key: 'overview', label: t('common.nav.overview'), icon: <OverviewNavIcon /> },
    { key: 'usage', label: t('common.nav.usage'), icon: <UsageNavIcon /> },
    { key: 'nodes', label: t('common.nav.nodesRail', { count: overview?.nodes.length ?? 0 }), icon: <NodesNavIcon /> },
    {
      key: 'apps',
      label:
        pendingVerifyAccounts.length > 0
          ? t('common.nav.appsRailVerify', { count: pendingVerifyAccounts.length })
          : t('common.nav.apps'),
      icon: <AppsNavIcon />
    },
    { key: 'isolation', label: t('common.nav.isolation'), icon: <IsolationNavIcon /> },
    { key: 'settings', label: t('common.nav.settingsRail'), icon: <SettingsNavIcon /> }
  ];

  const activeNavIdx = Math.max(0, navItems.findIndex(item => item.key === tab));

  async function handleSelectLanguage(next: LanguagePreference) {
    setShowLangMenu(false);
    await setLanguage(next);
    const label =
      next === 'system'
        ? t('common.lang.system')
        : LANGUAGE_LABELS[next];
    toast(t('common.lang.switchedToast', { label }));
  }

  const currentLangDisplay =
    langPref === 'system'
      ? t('common.lang.systemWithResolved', { lang: LANGUAGE_LABELS[locale] })
      : LANGUAGE_LABELS[locale];

  return (
    <div className="app-shell">
      <WindowResizeHandles />

      {/* 1. 左侧纯白极简图标栏 (72px) */}
      <aside className="left-rail" aria-label={t('common.nav.ariaLabel')}>
        <div
          className="rail-logo-slot"
          title={t('common.nav.logoTooltip', { name: project.name, version: project.version })}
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
            aria-label={t('common.rail.miniAria')}
            onClick={() => {
              if (isDesktopShell()) {
                sendWindowCommand({ type: 'window:toggleMini' });
                toast(t('common.rail.miniToggledToast'));
              } else {
                window.open('/?mini=1', 'aph_mini', 'width=300,height=170');
              }
            }}
          >
            <MiniFloatIcon size={17} />
            <span className="rail-tooltip">{t('common.rail.miniTooltip')}</span>
          </button>

          <button
            type="button"
            className={`rail-utility-btn ${privacyMode ? 'active-privacy' : ''}`}
            aria-label={t('common.rail.privacyAria')}
            onClick={handleTogglePrivacyMode}
          >
            <ShieldPrivacyIcon masked={privacyMode} size={17} />
            <span className="rail-tooltip">
              {privacyMode ? t('common.rail.privacyOnTooltip') : t('common.rail.privacyOffTooltip')}
            </span>
          </button>

          <button
            type="button"
            className="rail-utility-btn"
            aria-label={t('common.rail.logsAria')}
            onClick={() => setShowLogsModal(true)}
          >
            <TerminalLogIcon size={17} />
            <span className="rail-tooltip">{t('common.rail.logsTooltip')}</span>
          </button>

          <button
            type="button"
            className={`rail-utility-btn ${updateInfo?.hasUpdate ? 'has-badge' : ''}`}
            aria-label={t('common.rail.githubAria')}
            onClick={() => setShowRepoModal(true)}
          >
            <GitHubIcon size={17} />
            <span className="rail-tooltip">
              {updateInfo?.hasUpdate
                ? t('common.rail.githubNewVerTooltip', { version: updateInfo.latestVersion })
                : `${project.repoSlug} v${project.version}`}
            </span>
          </button>

          {/* 快捷语言切换按钮（中 / EN / RU / 跟随系统） */}
          <div className="rail-lang-wrap" ref={langWrapRef}>
            <button
              type="button"
              className="rail-utility-btn"
              aria-label={t('common.lang.switchTitle')}
              aria-expanded={showLangMenu}
              onClick={() => setShowLangMenu(v => !v)}
            >
              <span className="rail-lang-code">{LANGUAGE_SHORT_CODES[locale]}</span>
              {!showLangMenu && (
                <span className="rail-tooltip">
                  {t('common.lang.tooltip', { current: currentLangDisplay })}
                </span>
              )}
            </button>
            {showLangMenu && (
              <div className="rail-lang-popover" role="menu" aria-label={t('common.lang.switchTitle')}>
                <div className="rail-lang-popover-title">{t('common.lang.switchTitle')}</div>
                {(
                  [
                    { value: 'system', label: t('common.lang.system') },
                    { value: 'zh-CN', label: LANGUAGE_LABELS['zh-CN'] },
                    { value: 'en', label: LANGUAGE_LABELS.en },
                    { value: 'ru', label: LANGUAGE_LABELS.ru }
                  ] as const
                ).map(opt => (
                  <button
                    key={opt.value}
                    type="button"
                    role="menuitemradio"
                    aria-checked={langPref === opt.value}
                    className={`rail-lang-option ${langPref === opt.value ? 'is-active' : ''}`}
                    onClick={() => void handleSelectLanguage(opt.value)}
                  >
                    <span>{opt.label}</span>
                    {langPref === opt.value && <span className="rail-lang-check">✓</span>}
                  </button>
                ))}
              </div>
            )}
          </div>

          <button
            type="button"
            className="rail-utility-btn"
            aria-label={t('common.rail.themeAria')}
            onClick={() => {
              const next = nextThemePreference(themePref);
              setThemePref(next);
              saveThemePreference(next);
              toast(
                next === 'system'
                  ? t('common.rail.themeSwitchedSystem', {
                      mode: resolveTheme('system') === 'dark' ? t('common.rail.themeDark') : t('common.rail.themeLight')
                    })
                  : next === 'light'
                    ? t('common.rail.themeSwitchedLight')
                    : t('common.rail.themeSwitchedDark')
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
                ? t('common.rail.themeSystemTooltip', {
                    mode: resolvedTheme === 'dark' ? t('common.rail.themeDark') : t('common.rail.themeLight')
                  })
                : themePref === 'light'
                  ? t('common.rail.themeLightTooltip')
                  : t('common.rail.themeDarkTooltip')}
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
          <h1 className="top-title">{tabTitles[tab]}</h1>

          <div className="top-telemetry-row">
            <span className="top-metric-item top-metric-nic" title={t('common.topbar.physicalNicTooltip', { nic: lockedNicLabel })}>
              <span className="top-dot-live" />
              <span className="top-metric-label">{t('common.topbar.physicalNic')}</span>
              <span className="top-metric-val num">{lockedNicLabel}</span>
            </span>
            <span className="top-metric-item">
              <span className="top-metric-label">{t('common.topbar.bypassedTunnels')}</span>
              <span className="top-metric-val num">{tp('common.plural.tunnels', bypassedCount)}</span>
            </span>
            <span className="top-metric-item">
              <span className="top-metric-label">{t('common.topbar.activeSeats')}</span>
              <span className="top-metric-val num">{activeSeatsCount}/{totalSeatsCount}</span>
            </span>
            <span className="top-metric-item top-metric-ipv6">
              <span className="top-metric-label">{t('common.topbar.ipv6')}</span>
              <span
                className="top-metric-val"
                style={{ color: overview?.isolation.enableIpv6 ? 'var(--accent-indigo)' : 'var(--text-secondary)' }}
              >
                {overview?.isolation.enableIpv6 ? t('common.topbar.enabled') : t('common.topbar.disabled')}
              </span>
            </span>
            <span
              className="top-metric-item"
              title={
                overview?.totalMemoryMb
                  ? t('common.topbar.coreMemoryTooltipFull', {
                      coreMb: overview.memoryMb,
                      count: overview.processTreeCount ?? 1,
                      totalMb: overview.totalMemoryMb
                    })
                  : t('common.topbar.coreMemoryTooltipCore', { coreMb: overview?.memoryMb ?? '—' })
              }
            >
              <span className="top-metric-label">{t('common.topbar.coreMemory')}</span>
              <span className="top-metric-val num">{overview?.memoryMb ?? '—'} MB</span>
            </span>
            {activePendingVerifyAcct && (
              <button
                type="button"
                className="pill-tag pill-tag--xs tag-amber"
                style={{ border: 'none', cursor: 'pointer', flexShrink: 0 }}
                title={t('common.topbar.verifyBadgeTooltip')}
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
                {activePendingVerifyAcct.status === 'region_blocked'
                  ? t('common.topbar.regionBlockedChip')
                  : t('common.topbar.verifyRequiredChip')}
              </button>
            )}
            {overview?.quotaSummary && (
              <button
                type="button"
                className={`pill-tag pill-tag--xs ${overview.quotaSummary.headlineTone === 'critical' ? 'tag-coral' : (overview.quotaSummary.headlineTone === 'warn' ? 'tag-amber' : 'tag-emerald')}`}
                style={{ border: 'none', cursor: 'pointer', flexShrink: 0 }}
                title={t('common.topbar.quotaSummaryTooltip')}
                onClick={() => setTab('usage')}
              >
                {translateBackend(overview.quotaSummary.headlineStatus)}
              </button>
            )}
            {updateInfo?.hasUpdate && updateInfo.latestVersion !== dismissedUpdateVer && (
              <button
                type="button"
                className="update-pill-btn num"
                title={t('common.topbar.updateBtnTooltip', { latest: updateInfo.latestVersion, current: project.version })}
                onClick={() => setShowRepoModal(true)}
              >
                <span className="update-pill-dot" />
                <span>
                  {upgradeProgress?.state === 'downloading' || upgradeProgress?.state === 'verifying'
                    ? t('common.topbar.upgradingPct', { percent: upgradeProgress.percent })
                    : t('common.topbar.upgradeToVer', { version: updateInfo.latestVersion })}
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
                  {activePendingVerifyAcct.status === 'region_blocked'
                    ? t('common.verifyBanner.regionBlockedBadge')
                    : t('common.verifyBanner.activeVerifyBadge')}
                </span>
                <span>
                  {t('common.verifyBanner.activePrefix')}{' '}
                  <strong>{maskEmail(activePendingVerifyAcct.email, privacyMode)}</strong>{' '}
                  {activePendingVerifyAcct.status === 'region_blocked'
                    ? t('common.verifyBanner.regionBlockedDesc')
                    : t('common.verifyBanner.verifyRequiredDesc')}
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
                    {launchingGlobalVerify
                      ? t('common.verifyBanner.launching')
                      : t('common.verifyBanner.launchVerifyNow')}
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
                  {activePendingVerifyAcct.status === 'region_blocked'
                    ? t('common.verifyBanner.goSwitchNode')
                    : t('common.verifyBanner.goSwitchAccount')}
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-xs"
                  onClick={() => setDismissedActiveVerifyKey(activeVerifyBannerKey)}
                >
                  {t('common.actions.later')}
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
                  <span className="agy-verify-badge">{t('common.verifyBanner.standbyBadge')}</span>
                  <span>
                    {t('common.verifyBanner.standbyDescBefore')} <strong>{standbyPendingVerifyCount}</strong>{' '}
                    {t('common.verifyBanner.standbyDescAfter')}
                  </span>
                </div>
                <div className="global-verify-banner-actions">
                  <button
                    type="button"
                    className="btn-pill btn-amber-soft btn-xs"
                    onClick={() => openVerifyAccountsPanel({ filterVerify: true })}
                  >
                    {t('common.verifyBanner.goHandleAll')}
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-xs"
                    onClick={() => setDismissedStandbyVerifyCount(standbyPendingVerifyCount)}
                  >
                    {t('common.actions.ignore')}
                  </button>
                </div>
              </div>
            )}

          {!overview ? (
            <div className="surface-card surface-card-pad" style={{ textAlign: 'center', color: 'var(--text-secondary)' }}>
              {t('common.connectingGateway')}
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
                      ? t('common.autoHealthCheckOnToast', { minutes: overview.isolation.autoHealthCheckMinutes ?? 5 })
                      : t('common.autoHealthCheckOffToast'));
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
                  onOpenNodes={() => setTab('nodes')}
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
                <strong style={{ fontSize: 15 }}>{t('common.versionJump.title', { version: versionJump.currentVersion })}</strong>
                {versionJump.previousVersion && (
                  <span className="pill-tag pill-tag--xs tag-emerald num">
                    v{versionJump.previousVersion} → v{versionJump.currentVersion}
                  </span>
                )}
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setVersionJump(null)}>
                {t('common.actions.gotIt')}
              </button>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '14px 22px 18px', display: 'flex', flexDirection: 'column', gap: 8 }}>
              <div style={{ fontSize: 12, color: 'var(--text-muted)' }}>{t('common.versionJump.highlightsHeading')}</div>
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
                      <span className="pill-tag tag-emerald num">
                        {t('common.about.newVersionBadge', { version: updateInfo.latestVersion })}
                      </span>
                    )}
                  </div>
                  <div className="num" style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                    <span className="mono">{project.repoSlug}</span> · {project.author}
                  </div>
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setShowRepoModal(false)}>
                {t('common.actions.close')}
              </button>
            </div>

            <div className="soft-divider" />

            <div style={{ padding: '16px 22px', display: 'flex', flexDirection: 'column', gap: 12 }}>
              <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', lineHeight: 1.6 }}>
                {locale === 'zh-CN' ? project.description : t('common.about.fallbackDescription')}
                {t('common.about.fullDescriptionSuffix')}
              </div>

              {updateInfo?.hasUpdate && (
                <div style={{ background: 'var(--bg-subtle)', borderRadius: 10, padding: '10px 12px', display: 'flex', flexDirection: 'column', gap: 8 }}>
                  <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                    <div style={{ fontSize: 12, fontWeight: 700, color: 'var(--accent-emerald-text)' }}>
                      {t('common.about.foundNewVersion', { version: updateInfo.latestVersion })}
                      {updateInfo.assetSizeBytes ? ` · ${(updateInfo.assetSizeBytes / 1024 / 1024).toFixed(1)} MB` : ''}
                    </div>
                    {updateInfo.publishedAt && (
                      <span className="num" style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                        {formatDate(updateInfo.publishedAt)}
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
                          {translateBackend(upgradeProgress.message)}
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
                <span className="pill-tag tag-emerald">{t('common.about.tagNicBind')}</span>
                <span className="pill-tag tag-indigo mono">{t('common.about.tagCrypto')}</span>
                <span className="pill-tag tag-neutral">Windows &amp; macOS</span>
              </div>

              <div className="code-surface" style={{ padding: '11px 14px' }}>
                {`git clone ${project.cloneUrl}`}
              </div>
            </div>

            <div className="modal-footer-bar" style={{ justifyContent: 'space-between', flexWrap: 'wrap', gap: 8 }}>
              <div style={{ display: 'flex', gap: 8 }}>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  onClick={() => handleCopyText(project.repoUrl, t('common.about.repoLinkLabel'))}
                >
                  {t('common.about.copyRepoUrl')}
                </button>
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => handleCheckUpdate(true)} disabled={checkingUpdate}>
                  <RefreshSpinIcon size={12} spinning={checkingUpdate} />
                  <span>{checkingUpdate ? t('common.about.checkingUpdate') : t('common.about.checkUpdate')}</span>
                </button>
                {updateInfo?.hasUpdate && (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => handleDismissUpdateVersion(updateInfo.latestVersion)}
                  >
                    {t('common.about.dismissVersion')}
                  </button>
                )}
              </div>
              {updateInfo?.hasUpdate ? (
                <div style={{ display: 'flex', gap: 8 }}>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => void api.openRepo(updateInfo.htmlUrl).then(() => toast(t('common.about.openedReleasePageToast')))}
                  >
                    {t('common.about.openReleasePage')}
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
                          ? t('common.about.downloadingPct', { percent: upgradeProgress.percent })
                          : upgradeProgress?.state === 'verifying'
                            ? t('common.about.verifyingSha')
                            : upgradeProgress?.state === 'launching'
                              ? t('common.about.launchingInstaller')
                              : t('common.about.oneClickUpgrade', { version: updateInfo.latestVersion })}
                      </span>
                    </button>
                  )}
                </div>
              ) : (
                <button type="button" className="btn-pill btn-indigo" onClick={handleOpenGitHub}>
                  <GitHubIcon size={14} />
                  <span>{t('common.about.openGitHubRepo')}</span>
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
                <div style={{ fontSize: 15.5, fontWeight: 700, color: 'var(--text-primary)' }}>{t('common.logs.title')}</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {t('common.logs.subtitle')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setShowLogsModal(false)}>
                {t('common.actions.close')}
              </button>
            </div>
            <div className="soft-divider" />

            <div style={{ padding: '12px 22px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
              <SegmentedTabs<'ALL' | 'INFO' | 'WARN' | 'ERROR'>
                value={logLevel}
                onChange={setLogLevel}
                items={[
                  { value: 'ALL', label: t('common.actions.all') },
                  { value: 'INFO', label: 'INFO' },
                  { value: 'WARN', label: 'WARN' },
                  { value: 'ERROR', label: 'ERROR' }
                ]}
              />
              <div style={{ display: 'flex', gap: 8, flex: 1, justifyContent: 'flex-end', minWidth: 220 }}>
                <input
                  className="clean-input"
                  style={{ maxWidth: 240, height: 32, fontSize: 12 }}
                  placeholder={t('common.logs.searchPlaceholder')}
                  value={logSearch}
                  onChange={e => setLogSearch(e.target.value)}
                />
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => void loadDiagnosticLogs()}>
                  {t('common.actions.refresh')}
                </button>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  onClick={() => void api.clearDiagnosticLogs().then(() => { setLogs([]); toast(t('common.logs.clearedToast')); })}
                >
                  {t('common.actions.clear')}
                </button>
              </div>
            </div>

            <div style={{ padding: '0 22px 16px', maxHeight: '54vh', overflowY: 'auto' }}>
              {logsError ? (
                <div style={{ padding: 28, textAlign: 'center', color: 'var(--accent-coral-text)', fontSize: 12.5, display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 10 }}>
                  <span>{t('common.logs.loadFailedPrefix', { error: logsError })}</span>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    onClick={() => void loadDiagnosticLogs(logLevel, logSearch, false)}
                  >
                    {t('common.actions.retry')}
                  </button>
                </div>
              ) : logsLoading && logs.length === 0 ? (
                <div style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)', fontSize: 12.5 }}>
                  {t('common.logs.loading')}
                </div>
              ) : logs.length === 0 ? (
                <div style={{ padding: 36, textAlign: 'center', color: 'var(--text-muted)', fontSize: 12.5 }}>
                  {t('common.logs.empty')}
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
                        {formatTime(item.timestamp)}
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
                {t('common.logs.footerCount', { count: logs.length })}
              </span>
              <button
                type="button"
                className="btn-pill btn-indigo btn-sm"
                onClick={() => {
                  const summary = logs.slice(0, 60).map(l => `[${l.timestamp}] [${l.level}] [${l.category}] ${l.message}`).join('\n');
                  void handleCopyText(summary || t('common.logs.noLogsText'), t('common.logs.summaryLabel'));
                }}
              >
                {t('common.logs.copySummaryBtn')}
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
                aria-label={t('common.toast.closeAria')}
                title={t('common.toast.closeTitle')}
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
