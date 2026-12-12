import React, { useCallback, useEffect, useRef, useState } from 'react';
import { AppSeat, OverviewResponse, api, formatBytes, formatRate } from '../api';
import { useI18n } from '../i18n';
import { loadPrivacyMode, maskEmail, maskEndpoint, maskIp } from '../privacy';
import { applyResolvedTheme, loadThemePreference, resolveTheme } from '../theme';
import { isDesktopShell, sendWindowCommand, subscribeTrayVisibility } from '../windowBridge';
import { CheckTinyIcon, GitHubIcon, RefreshSpinIcon } from './Icons';

export const TrayQuickPanel: React.FC = () => {
  const { t, translateBackend, translateNodeName } = useI18n();
  const traySeatTitles: Record<string, string> = {
    claude: 'Claude (Desktop + Code)',
    chatgpt: 'ChatGPT (Desktop + Codex)',
    agy: 'Antigravity (IDE + Agent)',
    antigravity: 'Antigravity (IDE + Agent)',
    cursor: t('common.tray.cursorTitle')
  };
  const rootRef = useRef<HTMLDivElement>(null);
  const inFlightRef = useRef(false);
  const [visible, setVisible] = useState<boolean>(
    () => !isDesktopShell() || new URLSearchParams(window.location.search).get('shown') === '1'
  );
  const [privacyMode, setPrivacyMode] = useState<boolean>(() => loadPrivacyMode());
  const [overview, setOverview] = useState<OverviewResponse | null>(null);
  const [busySeatId, setBusySeatId] = useState<string | null>(null);
  const [copiedEnv, setCopiedEnv] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [syncedDone, setSyncedDone] = useState(false);
  const [inlineNote, setInlineNote] = useState<string | null>(null);

  const reload = useCallback(async () => {
    if (inFlightRef.current) return;
    inFlightRef.current = true;
    try {
      const res = await api.getOverview();
      setOverview(res);
    } catch {
      // 等待本地网关就绪
    } finally {
      inFlightRef.current = false;
    }
  }, []);

  useEffect(() => {
    void reload();
    const unsub = subscribeTrayVisibility(nextVisible => {
      setVisible(nextVisible);
      setPrivacyMode(loadPrivacyMode());
      applyResolvedTheme(resolveTheme(loadThemePreference()));
      if (nextVisible) void reload();
    });
    const onStorage = (e: StorageEvent) => {
      if (!e.key || e.key === 'aph_privacy_mode') setPrivacyMode(loadPrivacyMode());
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        sendWindowCommand({ type: 'tray:hide' });
      }
    };
    window.addEventListener('storage', onStorage);
    window.addEventListener('keydown', onKey);
    return () => {
      unsub();
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('keydown', onKey);
    };
  }, [reload]);

  useEffect(() => {
    if (!visible) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) {
        void reload();
      }
    }, 3500);
    return () => window.clearInterval(timer);
  }, [visible, reload]);

  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;

    const postHeight = () => {
      const h = Math.ceil(el.getBoundingClientRect().height);
      if (h > 100) {
        sendWindowCommand({ type: 'tray:resize', height: h });
      }
    };
    postHeight();

    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(postHeight);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  function flashNote(msg: string) {
    setInlineNote(msg);
    window.setTimeout(() => setInlineNote(prev => (prev === msg ? null : prev)), 2200);
  }

  async function handleToggleSeat(seat: AppSeat) {
    setBusySeatId(seat.id);
    try {
      const next = !seat.enabled;
      await api.updateSeat(seat.id, { enabled: next });
      await reload();
    } finally {
      setBusySeatId(null);
    }
  }

  async function handleQuickTakeover(seat: AppSeat) {
    const takeover = overview?.seatTakeovers?.find(t => t.seatId === seat.id);
    setBusySeatId(seat.id);
    try {
      const res = await api.setSeatTakeover(seat.id, !(takeover?.isTakenOver ?? false));
      await reload();
      flashNote(
        res.ok
          ? `${seat.name} ${takeover?.isTakenOver ? t('common.tray.restoredStatus') : t('common.tray.takenOver')}`
          : translateBackend(res.message)
      );
    } finally {
      setBusySeatId(null);
    }
  }

  async function handleCopyEnv() {
    const seats = overview?.seats ?? [];
    const primary = seats.find(s => s.enabled) ?? seats[0];
    if (!primary) return;

    const isMac = overview?.os === 'mac';
    const cmd = isMac
      ? `export HTTPS_PROXY="http://127.0.0.1:${primary.localPort}" HTTP_PROXY="http://127.0.0.1:${primary.localPort}" ALL_PROXY="socks5h://127.0.0.1:${primary.localPort}"`
      : `$env:HTTPS_PROXY="http://127.0.0.1:${primary.localPort}"; $env:HTTP_PROXY="http://127.0.0.1:${primary.localPort}"; $env:ALL_PROXY="socks5h://127.0.0.1:${primary.localPort}"`;

    await navigator.clipboard?.writeText(cmd);
    setCopiedEnv(true);
    window.setTimeout(() => setCopiedEnv(false), 1600);
  }

  async function handleSyncStats() {
    if (syncing) return;
    setSyncing(true);
    try {
      const res = await api.syncStatsNow();
      setSyncedDone(true);
      flashNote(t('common.tray.syncedEntriesNote', { count: res.parsedEntries }));
      window.setTimeout(() => setSyncedDone(false), 1800);
    } finally {
      setSyncing(false);
    }
  }

  const seats = overview?.seats ?? [];
  const nodes = overview?.nodes ?? [];
  const anyEnabled = seats.some(s => s.enabled);
  const lockedNicText = overview?.lockedNic
    ? `${overview.lockedNic.name} (${overview.lockedNic.iPv4Address ? maskIp(overview.lockedNic.iPv4Address, privacyMode) : t('common.topbar.online')})`
    : t('common.tray.autoScanning');
  const tunnelBypassed = (overview?.excludedVirtualNics?.length ?? 0) > 0;
  const project = overview?.project;
  const pendingVerifyAccounts = (overview?.accountPool?.accounts ?? []).filter(
    a => a.status === 'verify_required' || a.status === 'region_blocked'
  );
  const activeVerifyAccount = pendingVerifyAccounts.find(a => a.isActive) ?? null;

  return (
    <div ref={rootRef} className="tray-panel-shell">
      {/* 顶部标题栏（对标图1：呼吸状态点 + 标题 + 翠绿胶囊徽章） */}
      <div className="tray-header-row">
        <div className="tray-title-group">
          <span className={`tray-live-dot ${anyEnabled ? 'on' : 'idle'}`} />
          <span className="tray-title-text">{t('common.tray.title')}</span>
        </div>
        <span className="tray-mode-badge">
          {overview?.isolation.enableIpv6 ? t('common.tray.badgeIpv6') : t('common.tray.badgeDirect')}
        </span>
      </div>

      {/* 物理网卡与防串状态行 */}
      <div className="tray-nic-row">
        <span className="tray-nic-left num">
          {t('common.tray.lockedNicLabel')} <strong>{lockedNicText}</strong>
        </span>
        <span className="tray-nic-right">
          {tunnelBypassed ? t('common.tray.tunnelBypassed') : t('common.tray.zeroSystemProxy')}
        </span>
      </div>

      {pendingVerifyAccounts.length > 0 && (
        <button
          type="button"
          className="tray-verify-alert"
          onClick={() => sendWindowCommand({ type: 'tray:openMain' })}
        >
          <span>
            {activeVerifyAccount
              ? t('common.tray.activeVerifyAlert', { email: maskEmail(activeVerifyAccount.email, privacyMode) })
              : t('common.tray.pendingVerifyAlert', { count: pendingVerifyAccounts.length })}
          </span>
          <span className="tray-verify-alert-cta">{t('common.tray.goHandle')}</span>
        </button>
      )}

      {/* AI 席位独立开关列表（展示核心席位 + 所有已启用/已接管席位） */}
      <div className="tray-seat-list" style={{ maxHeight: 332, overflowY: 'auto' }}>
        {seats
          .filter(s => {
            if (s.isHidden) return false;
            const tk = overview?.seatTakeovers?.find(item => item.seatId === s.id);
            return ['claude', 'chatgpt', 'agy', 'antigravity', 'cursor'].includes(s.id) || s.enabled || s.isPinned || tk?.isTakenOver;
          })
          .map(seat => {
          const bound = nodes.find(n => n.id === seat.boundNodeId);
          const snap = overview?.trafficSnapshots.find(item => item.seatId === seat.id);
          const takeover = overview?.seatTakeovers?.find(item => item.seatId === seat.id);
          const totalBytes = (snap?.bytesTx ?? 0) + (snap?.bytesRx ?? 0);
          const totalRate = (snap?.bytesTxPerSec ?? 0) + (snap?.bytesRxPerSec ?? 0);

          let subLine: string;
          if (!bound || bound.protocol === 'DIRECT_PHYSICAL') {
            subLine = t('common.tray.directExitSub', { port: seat.localPort });
          } else {
            const parts: string[] = [
              bound.exitIp !== '—' ? maskIp(bound.exitIp, privacyMode) : maskEndpoint(bound.host, bound.port, privacyMode),
              bound.group ? translateNodeName(bound.group) : bound.protocol
            ];
            if (bound.latencyMs) parts.push(`${bound.latencyMs}ms`);
            subLine = parts.join(' · ');
          }

          if (totalRate > 0 && snap) {
            subLine += ` · ${t('common.tray.livePrefix')} ↑${formatRate(snap.bytesTxPerSec ?? 0)} ↓${formatRate(snap.bytesRxPerSec ?? 0)}`;
          } else if (totalBytes > 0 && snap) {
            subLine += ` · ↑${formatBytes(snap.bytesTx)} ↓${formatBytes(snap.bytesRx)}`;
          }

          if ((seat.id === 'agy' || seat.id === 'antigravity') && overview?.accountPool?.activeEmail) {
            subLine = `${maskEmail(overview.accountPool.activeEmail, privacyMode)} · ${subLine}`;
          }

          return (
            <div key={seat.id} className={`tray-seat-item ${seat.enabled ? 'is-on' : ''}`}>
              <div className="tray-seat-meta">
                <div className="tray-seat-title-line">
                  <span className="tray-seat-name">{traySeatTitles[seat.id] ?? seat.name}</span>
                  {takeover?.supportsConfigTakeover && (
                    <button
                      type="button"
                      className={`tray-takeover-chip ${takeover.isTakenOver ? 'taken' : ''}`}
                      disabled={busySeatId === seat.id}
                      title={translateBackend(takeover.statusHint)}
                      onClick={() => handleQuickTakeover(seat)}
                    >
                      {takeover.isTakenOver ? t('common.tray.takenOver') : t('common.tray.takeover')}
                    </button>
                  )}
                </div>
                <div className="tray-seat-sub num">{subLine}</div>
              </div>

              <label className="tray-green-switch" title={t('common.tray.toggleSeatTitle', { name: seat.name, port: seat.localPort })}>
                <input
                  type="checkbox"
                  checked={seat.enabled}
                  disabled={busySeatId === seat.id}
                  onChange={() => handleToggleSeat(seat)}
                />
                <span className="tray-green-slider" />
              </label>
            </div>
          );
        })}
      </div>

      {/* 主操作按钮栏（对标图1：复制变量 + 控制台 + 收起） */}
      <div className="tray-actions-row">
        <button
          type="button"
          className={`tray-btn-secondary ${copiedEnv ? 'is-copied' : ''}`}
          onClick={handleCopyEnv}
        >
          {copiedEnv && <CheckTinyIcon size={12} />}
          <span>{copiedEnv ? t('common.tray.copiedEnvBtn') : t('common.tray.copyEnvBtn')}</span>
        </button>

        <button
          type="button"
          className="tray-btn-console"
          onClick={() => sendWindowCommand({ type: 'tray:openMain' })}
        >
          {t('common.tray.consoleBtn')}
        </button>

        <button
          type="button"
          className="tray-btn-dark"
          onClick={() => sendWindowCommand({ type: 'tray:hide' })}
        >
          {t('common.actions.hide')}
        </button>
      </div>

      {/* 极简底部工具栏：替代传统系统右键菜单中的同步、仓库与彻底退出 */}
      <div className="tray-footer-bar">
        <div className="tray-footer-left">
          <button
            type="button"
            className="tray-link-btn"
            disabled={syncing}
            onClick={handleSyncStats}
          >
            {syncing ? <RefreshSpinIcon size={11} spinning /> : null}
            <span>
              {syncedDone
                ? t('common.tray.syncedStatsBtn')
                : (syncing ? t('common.tray.syncingBtn') : t('common.tray.syncUsageBtn'))}
            </span>
          </button>
          <span className="tray-footer-sep">·</span>
          <button
            type="button"
            className="tray-link-btn version-btn"
            title={t('common.tray.viewRepoTitle', { version: project?.version ?? '2.1.0' })}
            onClick={() => {
              sendWindowCommand({
                type: 'window:openUrl',
                url: project?.repoUrl ?? 'https://github.com/HeyoCode/Agent_Proxy_Hub'
              });
              sendWindowCommand({ type: 'tray:hide' });
            }}
          >
            <GitHubIcon size={11} />
            <span>v{project?.version ?? '2.1.0'}</span>
          </button>
          <span className="tray-footer-sep">·</span>
          <button
            type="button"
            className="tray-link-btn"
            onClick={() => sendWindowCommand({ type: 'tray:toggleMini' })}
          >
            <span>{t('common.tray.miniFloatBtn')}</span>
          </button>
        </div>

        <button
          type="button"
          className="tray-link-btn danger"
          onClick={() => sendWindowCommand({ type: 'tray:exitApp' })}
        >
          {t('common.tray.exitBtn')}
        </button>
      </div>

      {inlineNote && <div className="tray-inline-note">{inlineNote}</div>}
    </div>
  );
};
