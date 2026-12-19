import React, { useEffect, useRef, useState } from 'react';
import { AppSeat, OverviewResponse, SeatTakeoverStatus, api, formatBytes } from '../api';
import {
  CheckTinyIcon,
  CopyIcon,
  LayersInstanceIcon,
  PinStarIcon,
  PlayLaunchIcon,
  PlugTakeoverIcon,
  RefreshSpinIcon,
  SeatBrandIcon
} from '../components/Icons';
import { SegmentedTabs } from '../components/SegmentedTabs';
import { MultiPlatformAccountPool } from '../components/MultiPlatformAccountPool';
import type { AgyVerifyFocusTarget } from '../components/AntigravityAccountPool';
import { useI18n } from '../i18n';
import { maskIp } from '../privacy';

interface Props {
  data: OverviewResponse;
  selectedSeatId?: string;
  onSelectSeat?: (seatId: string) => void;
  privacyMode?: boolean;
  focusVerifyTarget?: AgyVerifyFocusTarget | null;
  onReload: () => Promise<void>;
  onApplyTakeover?: (seatId: string, updatedSeat?: AppSeat, seatTakeovers?: SeatTakeoverStatus[]) => void;
  onOpenNodes?: () => void;
  onOpenSettings?: () => void;
  onToast: (msg: string) => void;
}

export const AppsCliView: React.FC<Props> = ({
  data,
  selectedSeatId,
  onSelectSeat,
  privacyMode = false,
  focusVerifyTarget,
  onReload,
  onApplyTakeover,
  onOpenNodes,
  onOpenSettings,
  onToast
}) => {
  const { t, tp, translateBackend, translateNodeName, translateSeatSubtitle, translateTakeoverMode } = useI18n();
  const [cliTab, setCliTab] = useState<'ps' | 'zsh' | 'ssh' | 'claude' | 'agy'>(data.os === 'mac' ? 'zsh' : 'ps');
  const [subView, setSubView] = useState<'accounts' | 'takeover'>('accounts');
  const [sshHost, setSshHost] = useState('dev@your-remote-server');
  const [copied, setCopied] = useState(false);
  const [busySeat, setBusySeat] = useState<string | null>(null);
  const [focusedSeatId, setFocusedSeatId] = useState<string>(selectedSeatId ?? data.seats[0]?.id ?? 'claude');

  // 与右侧常驻检视栏双向同步当前选中席位，避免在左页点击 ChatGPT 后右栏仍指向其他应用
  useEffect(() => {
    if (selectedSeatId && data.seats.some(s => s.id === selectedSeatId)) {
      setFocusedSeatId(selectedSeatId);
    }
  }, [selectedSeatId, data.seats]);

  useEffect(() => {
    if (focusVerifyTarget) {
      setSubView('accounts');
    }
  }, [focusVerifyTarget?.seq]);

  function focusSeat(seatId: string) {
    setFocusedSeatId(seatId);
    onSelectSeat?.(seatId);
  }
  const [appSearch, setAppSearch] = useState('');
  const [appFilter, setAppFilter] = useState<'all' | 'active'>('all');
  const [showHidden, setShowHidden] = useState(false);
  const [draggingSeatId, setDraggingSeatId] = useState<string | null>(null);
  const [dragOverSeatId, setDragOverSeatId] = useState<string | null>(null);
  const draggingSeatRef = useRef<string | null>(null);

  const seatSortMode: 'frequency' | 'manual' =
    data.preferences?.seatSortMode === 'manual' ? 'manual' : 'frequency';

  const [instBaseSeat, setInstBaseSeat] = useState('cursor');
  const [instName, setInstName] = useState('');
  const [instNodeId, setInstNodeId] = useState(data.nodes[0]?.id ?? 'direct-phy');
  const [instProfileDir, setInstProfileDir] = useState('');
  const [creatingInst, setCreatingInst] = useState(false);
  const [busyInstId, setBusyInstId] = useState<string | null>(null);

  const focusedSeat = data.seats.find(s => s.id === focusedSeatId) ?? data.seats[0];
  const [customExeDraft, setCustomExeDraft] = useState('');
  const [customNoProxyDraft, setCustomNoProxyDraft] = useState('');
  const [savingSeatPrefs, setSavingSeatPrefs] = useState(false);

  useEffect(() => {
    setCustomExeDraft(focusedSeat?.customExecutablePath ?? '');
    setCustomNoProxyDraft(focusedSeat?.customNoProxy ?? '');
  }, [focusedSeat?.id, focusedSeat?.customExecutablePath, focusedSeat?.customNoProxy]);

  const focusedCmdWin = focusedSeat?.launchCommandWin || focusedSeat?.id || 'claude';
  const focusedCmdMac = focusedSeat?.launchCommandMac || focusedSeat?.id || 'claude';
  const focusedPort = focusedSeat?.localPort ?? 17891;
  const claudePort = data.seats.find(s => s.id === 'claude')?.localPort ?? 17891;
  const agyPort = data.seats.find(s => s.id === 'agy')?.localPort ?? 17893;
  const codeShellPort = cliTab === 'claude' ? claudePort : cliTab === 'agy' ? agyPort : focusedPort;
  const effectiveNoProxyWin = [
    'localhost,127.0.0.1,::1,192.168.0.0/16,10.0.0.0/8',
    ...(focusedSeat?.customNoProxy ? focusedSeat.customNoProxy.split(',').map(s => s.trim()).filter(Boolean) : [])
  ].join(',');
  const effectiveNoProxyMac = [
    'localhost,127.0.0.1,::1',
    ...(focusedSeat?.customNoProxy ? focusedSeat.customNoProxy.split(',').map(s => s.trim()).filter(Boolean) : [])
  ].join(',');

  const codeText = (() => {
    if (cliTab === 'ps' && focusedSeat) {
      if (focusedSeat.id === 'gemini-desktop') {
        return [
          t('appsIsolation.cli.psGeminiComment1'),
          t('appsIsolation.cli.psGeminiComment2', { port: focusedPort }),
          t('appsIsolation.cli.psGeminiComment3', { port: focusedPort }),
          `$profileDir = Join-Path $HOME ".agent-proxy-hub\\profiles\\gemini-desktop\\default"`,
          `$hostExe = @("$env:ProgramFiles\\Google\\Chrome\\Application\\chrome.exe", "\${env:ProgramFiles(x86)}\\Microsoft\\Edge\\Application\\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1`,
          `Start-Process -FilePath $hostExe -ArgumentList "--app=https://gemini.google.com","--user-data-dir=$profileDir","--proxy-server=http://127.0.0.1:${focusedPort}","--force-webrtc-ip-handling-policy=disable_non_proxied_udp","--no-first-run"`
        ].join('\n');
      }
      return [
        t('appsIsolation.cli.psHeader', { name: focusedSeat.name }),
        `$env:HTTPS_PROXY="http://127.0.0.1:${focusedPort}"`,
        `$env:HTTP_PROXY="http://127.0.0.1:${focusedPort}"`,
        `$env:ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"`,
        `$env:NO_PROXY="${effectiveNoProxyWin}"`,
        focusedCmdWin
      ].join('\n');
    }
    if (cliTab === 'zsh' && focusedSeat) {
      if (focusedSeat.id === 'gemini-desktop') {
        return [
          t('appsIsolation.cli.zshGeminiComment1'),
          t('appsIsolation.cli.zshGeminiComment2', { port: focusedPort }),
          t('appsIsolation.cli.zshGeminiComment3', { port: focusedPort }),
          `PROFILE_DIR="$HOME/.agent-proxy-hub/profiles/gemini-desktop/default"`,
          `mkdir -p "$PROFILE_DIR"`,
          `"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --app="https://gemini.google.com" --user-data-dir="$PROFILE_DIR" --proxy-server="http://127.0.0.1:${focusedPort}" --force-webrtc-ip-handling-policy=disable_non_proxied_udp --no-first-run &`
        ].join('\n');
      }
      return [
        t('appsIsolation.cli.zshHeader', { name: focusedSeat.name }),
        `export HTTPS_PROXY="http://127.0.0.1:${focusedPort}"`,
        `export HTTP_PROXY="http://127.0.0.1:${focusedPort}"`,
        `export ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"`,
        `export NO_PROXY="${effectiveNoProxyMac}"`,
        focusedCmdMac
      ].join('\n');
    }
    if (cliTab === 'ssh' && focusedSeat) {
      const hostStr = sshHost.trim() || 'dev@your-remote-server';
      return [
        t('appsIsolation.cli.sshComment1', { port: focusedPort, name: focusedSeat.name }),
        `ssh -N -R 127.0.0.1:${focusedPort}:127.0.0.1:${focusedPort} ${hostStr}`,
        '',
        t('appsIsolation.cli.sshComment2'),
        `Host remote-ai`,
        `  HostName ${hostStr.includes('@') ? hostStr.split('@')[1] : hostStr}`,
        `  RemoteForward 127.0.0.1:${focusedPort} 127.0.0.1:${focusedPort}`,
        '',
        t('appsIsolation.cli.sshComment3'),
        `export HTTPS_PROXY="http://127.0.0.1:${focusedPort}" HTTP_PROXY="http://127.0.0.1:${focusedPort}" ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"`,
        focusedCmdMac
      ].join('\n');
    }
    if (cliTab === 'claude') {
      return [
        t('appsIsolation.cli.claudeComment'),
        '{',
        '  "env": {',
        `    "HTTPS_PROXY": "http://127.0.0.1:${claudePort}",`,
        `    "HTTP_PROXY": "http://127.0.0.1:${claudePort}",`,
        '    "NO_PROXY": "localhost,127.0.0.1"',
        '  }',
        '}'
      ].join('\n');
    }
    if (cliTab === 'agy') {
      return [
        t('appsIsolation.cli.agyComment1'),
        `Antigravity --proxy-server="socks5://127.0.0.1:${agyPort}"`,
        t('appsIsolation.cli.agyComment2'),
        `# http://127.0.0.1:${agyPort}`
      ].join('\n');
    }
    return translateBackend(data.cliSnippets[cliTab] ?? '');
  })();

  async function handleSaveSeatOverrides(e: React.FormEvent) {
    e.preventDefault();
    if (!focusedSeat || savingSeatPrefs) return;
    setSavingSeatPrefs(true);
    try {
      await api.updateSeat(focusedSeat.id, {
        customExecutablePath: customExeDraft.trim(),
        customNoProxy: customNoProxyDraft.trim()
      });
      await onReload();
      onToast(t('appsIsolation.seatOverrides.savedToast', { name: focusedSeat.name }));
    } finally {
      setSavingSeatPrefs(false);
    }
  }

  const filteredSeats = data.seats.filter(seat => {
    const tk = data.seatTakeovers?.find(item => item.seatId === seat.id);
    if (appFilter === 'active' && !seat.enabled && !tk?.isTakenOver && !tk?.isProcessRunning) return false;
    const kw = appSearch.trim().toLowerCase();
    if (!kw) return true;
    const localizedSubtitle = translateSeatSubtitle(seat.id, seat.subtitle);
    return `${seat.name} ${seat.id} ${seat.subtitle} ${localizedSubtitle} ${seat.processWin} ${seat.processMac} ${seat.localPort}`.toLowerCase().includes(kw);
  });

  async function handleCopy() {
    await navigator.clipboard?.writeText(codeText);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
    onToast(t('appsIsolation.cli.copiedToast'));
  }

  async function handleToggleTakeover(seatId: string, enable: boolean) {
    focusSeat(seatId);
    setBusySeat(seatId);
    try {
      const res = await api.setSeatTakeover(seatId, enable);
      onApplyTakeover?.(seatId, res.seat, res.seatTakeovers);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastTakeoverFailed'));
    } finally {
      setBusySeat(null);
    }
  }

  async function handleLaunch(seatId: string) {
    setBusySeat(seatId);
    try {
      const res = await api.launchSeatApp(seatId);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastLaunchFailed'));
    } finally {
      setBusySeat(null);
    }
  }

  async function handleRestartSeat(seatId: string) {
    setBusySeat(seatId);
    try {
      const res = await api.restartSeatApp(seatId);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastRestartFailed'));
    } finally {
      setBusySeat(null);
    }
  }

  async function handleTogglePin(seatId: string, currentPinned: boolean) {
    try {
      await api.updateSeat(seatId, { isPinned: !currentPinned });
      await onReload();
      onToast(!currentPinned ? t('appsIsolation.takeover.toastPinned') : t('appsIsolation.takeover.toastUnpinned'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastPinFailed'));
    }
  }

  async function handleToggleHide(seatId: string, currentHidden: boolean) {
    try {
      await api.updateSeat(seatId, { isHidden: !currentHidden });
      await onReload();
      onToast(!currentHidden ? t('appsIsolation.takeover.toastHidden') : t('appsIsolation.takeover.toastShown'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastHideFailed'));
    }
  }

  async function handleMoveSeat(seatId: string, direction: -1 | 1) {
    try {
      // 在当前可见列表内找相邻目标，避免筛选状态下与隐藏席位交换无视觉反馈
      const visibleIdx = filteredSeats.findIndex(s => s.id === seatId);
      const visibleSwap = visibleIdx + direction;
      if (visibleIdx < 0 || visibleSwap < 0 || visibleSwap >= filteredSeats.length) return;
      const targetSeatId = filteredSeats[visibleSwap].id;

      const ids = data.seats.map(s => s.id);
      const idx = ids.indexOf(seatId);
      const swapIdx = ids.indexOf(targetSeatId);
      if (idx < 0 || swapIdx < 0) return;
      [ids[idx], ids[swapIdx]] = [ids[swapIdx], ids[idx]];
      await api.reorderSeats(ids);
      await onReload();
      onToast(t('appsIsolation.takeover.toastOrderUpdated'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastOrderSaveFailed'));
    }
  }

  async function handleDropSeatRow(targetSeatId: string, transferredId?: string) {
    const sourceId = draggingSeatRef.current || transferredId || draggingSeatId;
    draggingSeatRef.current = null;
    setDraggingSeatId(null);
    setDragOverSeatId(null);
    if (!sourceId || sourceId === targetSeatId) return;
    const srcSeat = data.seats.find(s => s.id === sourceId);
    const dstSeat = data.seats.find(s => s.id === targetSeatId);
    if (srcSeat && dstSeat && Boolean(srcSeat.isPinned) !== Boolean(dstSeat.isPinned)) {
      onToast(t('appsIsolation.takeover.toastCrossGroupDrag'));
      return;
    }
    try {
      const ids = data.seats.map(s => s.id);
      const fromIdx = ids.indexOf(sourceId);
      const toIdx = ids.indexOf(targetSeatId);
      if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return;
      ids.splice(fromIdx, 1);
      ids.splice(toIdx, 0, sourceId);
      await api.reorderSeats(ids);
      await onReload();
      onToast(t('appsIsolation.takeover.toastOrderSaved'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastSeatOrderFailed'));
    }
  }

  async function handleSwitchSortMode(mode: 'frequency' | 'manual') {
    if (mode === seatSortMode) return;
    try {
      if (mode === 'frequency') {
        await api.updatePreferences({ seatSortMode: 'frequency' });
        await onReload();
        onToast(t('appsIsolation.takeover.toastSortFrequency'));
      } else {
        await api.reorderSeats(data.seats.map(s => s.id));
        await onReload();
        onToast(t('appsIsolation.takeover.toastSortManual'));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.takeover.toastSortSwitchFailed'));
    }
  }

  async function handleCreateInstance(e: React.FormEvent) {
    e.preventDefault();
    if (!instName.trim() || creatingInst) return;
    setCreatingInst(true);
    try {
      const created = await api.createInstance({
        baseSeatId: instBaseSeat,
        name: instName.trim(),
        boundNodeId: instNodeId,
        profileDir: instProfileDir.trim() || undefined
      });
      setInstName('');
      setInstProfileDir('');
      await onReload();
      onToast(t('appsIsolation.instances.createdToast', { name: created.name, port: created.localPort }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.instances.createFailedToast'));
    } finally {
      setCreatingInst(false);
    }
  }

  async function handleLaunchInstance(id: string) {
    setBusyInstId(id);
    try {
      const res = await api.launchInstance(id);
      await onReload();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.instances.launchFailedToast'));
    } finally {
      setBusyInstId(null);
    }
  }

  async function handleDeleteInstance(id: string, cleanupDir = false) {
    setBusyInstId(id);
    try {
      const res = await api.deleteInstance(id, cleanupDir);
      await onReload();
      onToast(translateBackend(res.message));
    } finally {
      setBusyInstId(null);
    }
  }

  const hiddenSeatsCount = data.seats.filter(s => s.isHidden).length;
  const visibleSeats = filteredSeats.filter(s => showHidden || !s.isHidden);
  const totalManagedAccounts = (data.platformPools && data.platformPools.length > 0)
    ? data.platformPools.reduce((sum, p) => sum + p.totalCount, 0)
    : (data.accountPool?.totalCount ?? 0);
  const activeOrTakenCount = data.seats.filter(s => {
    const tk = data.seatTakeovers?.find(t => t.seatId === s.id);
    return s.enabled || tk?.isTakenOver || tk?.isProcessRunning;
  }).length;
  const takenOverCount = (data.seatTakeovers ?? []).filter(t => t.isTakenOver).length;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 14 }}>
      <div className="apps-subview-bar">
        <SegmentedTabs<'accounts' | 'takeover'>
          value={subView}
          onChange={setSubView}
          items={[
            { value: 'accounts', label: t('appsIsolation.subview.accountsTab'), count: totalManagedAccounts },
            { value: 'takeover', label: t('appsIsolation.subview.takeoverTab'), count: data.seats.length }
          ]}
        />
        {subView === 'accounts' ? (
          <button
            type="button"
            className="btn-pill btn-soft btn-sm apps-subview-jump"
            onClick={() => setSubView('takeover')}
          >
            <span>
              {takenOverCount > 0
                ? tp('appsIsolation.subview.jumpTakeoverTaken', takenOverCount)
                : tp('appsIsolation.subview.jumpTakeoverActive', activeOrTakenCount)}
            </span>
            <span aria-hidden="true">→</span>
          </button>
        ) : (
          <button
            type="button"
            className="btn-pill btn-soft btn-sm apps-subview-jump"
            onClick={() => setSubView('accounts')}
          >
            <span aria-hidden="true">←</span>
            <span>
              {totalManagedAccounts > 0
                ? tp('appsIsolation.subview.backAccountsCount', totalManagedAccounts)
                : t('appsIsolation.subview.backAccounts')}
            </span>
          </button>
        )}
      </div>

      {subView === 'accounts' ? (
        <MultiPlatformAccountPool
          data={data}
          selectedSeatId={focusedSeatId}
          onSelectSeat={focusSeat}
          privacyMode={privacyMode}
          focusVerifyTarget={focusVerifyTarget}
          onReload={onReload}
          onOpenNodes={onOpenNodes}
          onOpenTakeover={() => setSubView('takeover')}
          onOpenSettings={onOpenSettings}
          onToast={onToast}
        />
      ) : (
        <div className="apps-takeover-grid">
          <div className="surface-card surface-card-pad apps-takeover-list-card">
            <div className="apps-card-header-row">
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                <span className="card-title-sm" style={{ whiteSpace: 'nowrap' }}>{t('appsIsolation.takeover.title')}</span>
                <span className="pill-tag pill-tag--xs tag-indigo num" style={{ flexShrink: 0 }}>
                  {tp('appsIsolation.takeover.appCount', data.seats.length)}
                </span>
              </div>
              <SegmentedTabs<'frequency' | 'manual'>
                size="sm"
                value={seatSortMode}
                onChange={m => void handleSwitchSortMode(m)}
                items={[
                  { value: 'frequency', label: t('appsIsolation.takeover.sortFrequency') },
                  { value: 'manual', label: t('appsIsolation.takeover.sortManual') }
                ]}
              />
            </div>
            <div className="card-subtitle-sm" style={{ marginBottom: 12 }}>
              {t('appsIsolation.takeover.subtitle')}
            </div>

            <div className="apps-filter-toolbar">
              <input
                className="clean-input apps-search-input"
                placeholder={t('appsIsolation.takeover.searchPlaceholder')}
                value={appSearch}
                onChange={e => setAppSearch(e.target.value)}
              />
              {hiddenSeatsCount > 0 && (
                <button
                  type="button"
                  className={`btn-pill btn-sm ${showHidden ? 'btn-indigo' : 'btn-soft'}`}
                  style={{ height: 30, fontSize: 11.5, flexShrink: 0 }}
                  onClick={() => setShowHidden(v => !v)}
                >
                  {showHidden
                    ? t('appsIsolation.takeover.collapseHidden')
                    : t('appsIsolation.takeover.showHiddenCount', { count: hiddenSeatsCount })}
                </button>
              )}
              <SegmentedTabs<'all' | 'active'>
                size="sm"
                value={appFilter}
                onChange={setAppFilter}
                items={[
                  { value: 'all', label: t('common.actions.all'), count: data.seats.length },
                  { value: 'active', label: t('appsIsolation.takeover.filterActive'), count: activeOrTakenCount }
                ]}
              />
            </div>

            <div className="apps-seat-list">
              {visibleSeats.map(seat => {
                const bound = data.nodes.find(n => n.id === seat.boundNodeId);
                const boundDisplayName = bound ? translateNodeName(bound.name) : t('appsIsolation.takeover.unboundNode');
                const boundLabel = `${boundDisplayName}${bound?.exitIp && bound.exitIp !== '—' ? ` (${maskIp(bound.exitIp, privacyMode)})` : ''}`;
                const proc = data.os === 'mac' ? seat.processMac : seat.processWin;
                const takeover = data.seatTakeovers?.find(item => item.seatId === seat.id);
                const snap = data.trafficSnapshots.find(item => item.seatId === seat.id);
                const modeSummaryText = takeover?.modeSummary
                  ? translateTakeoverMode(takeover.modeSummary)
                  : t('appsIsolation.takeover.defaultModeSummary');
                const isBusy = busySeat === seat.id;
                const isFocused = focusedSeat?.id === seat.id;
                const isAntigravity = seat.id === 'agy' || seat.id === 'antigravity';

                const isDragging = draggingSeatId === seat.id;
                const isDragOver = dragOverSeatId === seat.id && draggingSeatId !== seat.id;

                return (
                  <div
                    key={seat.id}
                    draggable
                    className={`apps-seat-row ${isFocused ? 'is-focused' : ''} ${seatSortMode === 'manual' ? 'is-manual-sort' : ''} ${seat.isHidden ? 'is-hidden-seat' : ''} ${isDragging ? 'dragging' : ''} ${isDragOver ? 'drag-over' : ''}`}
                    onClick={() => focusSeat(seat.id)}
                    onDragStart={e => {
                      draggingSeatRef.current = seat.id;
                      setDraggingSeatId(seat.id);
                      e.dataTransfer.effectAllowed = 'move';
                      e.dataTransfer.setData('text/plain', seat.id);
                    }}
                    onDragOver={e => {
                      e.preventDefault();
                      e.dataTransfer.dropEffect = 'move';
                      if (dragOverSeatId !== seat.id) setDragOverSeatId(seat.id);
                    }}
                    onDragLeave={() => {
                      if (dragOverSeatId === seat.id) setDragOverSeatId(null);
                    }}
                    onDrop={e => {
                      e.preventDefault();
                      const transferred = e.dataTransfer?.getData('text/plain') || undefined;
                      void handleDropSeatRow(seat.id, transferred);
                    }}
                    onDragEnd={() => {
                      draggingSeatRef.current = null;
                      setDraggingSeatId(null);
                      setDragOverSeatId(null);
                    }}
                  >
                    <div className="apps-seat-head">
                      <div className="apps-seat-ident">
                        <div className="apps-seat-avatar">
                          <SeatBrandIcon seatId={seat.id} size={19} />
                        </div>
                        <div style={{ minWidth: 0 }}>
                          <div className="apps-seat-title-line">
                            <span className="apps-seat-name">{seat.name}</span>
                            {seat.isPinned && (
                              <span className="pill-tag pill-tag--xs tag-indigo">{t('appsIsolation.takeover.badgePinned')}</span>
                            )}
                            {takeover?.isProcessRunning && (
                              <span className="pill-tag pill-tag--xs tag-emerald">{t('appsIsolation.takeover.badgeRunning')}</span>
                            )}
                          </div>
                          <div className="num cell-ellipsis apps-seat-proc" title={t('appsIsolation.takeover.targetProcessTitle', { proc })}>
                            <span className="mono">{proc}</span>
                          </div>
                        </div>
                      </div>

                      <div className="apps-seat-head-right" onClick={e => e.stopPropagation()}>
                        <div className="apps-seat-ops">
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={seat.isPinned ? t('appsIsolation.takeover.unpinTitle') : t('appsIsolation.takeover.pinTitle')}
                            aria-label={seat.isPinned ? t('appsIsolation.takeover.unpinTitle') : t('appsIsolation.takeover.pinTitle')}
                            style={{ color: seat.isPinned ? 'var(--accent-indigo)' : undefined }}
                            onClick={() => handleTogglePin(seat.id, Boolean(seat.isPinned))}
                          >
                            <PinStarIcon pinned={Boolean(seat.isPinned)} size={12} />
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={t('appsIsolation.takeover.moveUpTitle')}
                            aria-label={t('appsIsolation.takeover.moveUpTitle')}
                            onClick={() => handleMoveSeat(seat.id, -1)}
                          >
                            ↑
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={t('appsIsolation.takeover.moveDownTitle')}
                            aria-label={t('appsIsolation.takeover.moveDownTitle')}
                            onClick={() => handleMoveSeat(seat.id, 1)}
                          >
                            ↓
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={seat.isHidden ? t('appsIsolation.takeover.unhideTitle') : t('appsIsolation.takeover.hideTitle')}
                            aria-label={seat.isHidden ? t('appsIsolation.takeover.unhideTitle') : t('appsIsolation.takeover.hideTitle')}
                            onClick={() => handleToggleHide(seat.id, Boolean(seat.isHidden))}
                          >
                            {seat.isHidden ? t('appsIsolation.takeover.unhideShort') : t('appsIsolation.takeover.hideShort')}
                          </button>
                        </div>
                        <span className={`pill-tag pill-tag--xs ${takeover?.isTakenOver ? 'tag-emerald' : 'tag-amber'}`}>
                          {takeover?.isTakenOver ? t('appsIsolation.takeover.statusTakenOver') : t('appsIsolation.takeover.statusPending')}
                        </span>
                        <span className={`pill-tag pill-tag--xs mono ${seat.enabled ? 'tag-indigo' : 'tag-neutral'}`}>
                          {seat.enabled ? `:${seat.localPort}` : t('appsIsolation.takeover.statusPaused')}
                        </span>
                      </div>
                    </div>

                    <div className="apps-seat-metrics">
                      <div className="apps-seat-metric-item" style={{ minWidth: 0 }}>
                        <span className="apps-metric-k">{t('appsIsolation.takeover.metricBoundRoute')}</span>
                        <strong
                          className="cell-ellipsis apps-metric-v"
                          title={boundLabel}
                        >
                          {boundLabel}
                        </strong>
                      </div>
                      <div className="apps-seat-metric-item apps-seat-metric-right">
                        <span className="apps-metric-k">{t('appsIsolation.takeover.metricThroughput')}</span>
                        <strong className="num nowrap apps-metric-v">
                          ↑ {formatBytes(snap?.bytesTx ?? 0)} / ↓ {formatBytes(snap?.bytesRx ?? 0)}
                        </strong>
                      </div>
                    </div>

                    {takeover?.statusHint && (
                      <div className="apps-seat-hint">
                        {translateBackend(takeover.statusHint)}
                      </div>
                    )}

                    <div className="apps-seat-footer" onClick={e => e.stopPropagation()}>
                      <span className="mono apps-seat-mode" title={modeSummaryText}>
                        {modeSummaryText}
                      </span>
                      <div className="apps-seat-actions">
                        <button
                          type="button"
                          disabled={isBusy}
                          className={`btn-pill apps-takeover-btn ${takeover?.isTakenOver ? 'is-taken' : 'is-ready'}`}
                          onClick={() => handleToggleTakeover(seat.id, !(takeover?.isTakenOver ?? false))}
                        >
                          <PlugTakeoverIcon size={13} />
                          <span>{takeover?.isTakenOver ? t('appsIsolation.takeover.btnTakenRestore') : t('appsIsolation.takeover.btnTakeover')}</span>
                        </button>
                        {!isAntigravity && (
                          <button
                            type="button"
                            disabled={isBusy}
                            className="btn-pill btn-sm btn-soft"
                            title={t('appsIsolation.takeover.btnRestartTitle')}
                            onClick={() => handleRestartSeat(seat.id)}
                          >
                            <RefreshSpinIcon size={12} spinning={isBusy} />
                            <span>{t('appsIsolation.takeover.btnRestart')}</span>
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={isBusy}
                          className="btn-pill btn-sm btn-soft"
                          onClick={() => handleLaunch(seat.id)}
                        >
                          <PlayLaunchIcon size={12} />
                          <span>{t('appsIsolation.takeover.btnLaunch')}</span>
                        </button>
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          </div>

          <div className="apps-right-stack">
            <div className="surface-card surface-card-pad">
              <div className="apps-card-header-row" style={{ marginBottom: 4 }}>
                <span className="card-title-sm">{t('appsIsolation.cli.title')}</span>
                <span className="pill-tag pill-tag--xs tag-indigo mono">
                  {focusedSeat ? `${focusedSeat.name} · :${focusedSeat.localPort}` : t('appsIsolation.cli.antiCrossRouteTag')}
                </span>
              </div>
              <div className="card-subtitle-sm" style={{ marginBottom: 12 }}>
                {t('appsIsolation.cli.subtitle')}
              </div>

              <div style={{ marginBottom: 10 }}>
                <SegmentedTabs<'ps' | 'zsh' | 'ssh' | 'claude' | 'agy'>
                  size="sm"
                  value={cliTab}
                  onChange={setCliTab}
                  items={[
                    { value: 'ps', label: 'PowerShell' },
                    { value: 'zsh', label: 'Zsh / macOS' },
                    { value: 'ssh', label: 'SSH' },
                    { value: 'claude', label: 'Claude' },
                    { value: 'agy', label: 'AGY' }
                  ]}
                />
              </div>

              {cliTab === 'ssh' && (
                <div style={{ marginBottom: 10 }}>
                  <input
                    className="clean-input mono"
                    style={{ height: 32, fontSize: 12 }}
                    placeholder={t('appsIsolation.cli.sshPlaceholder')}
                    value={sshHost}
                    onChange={e => setSshHost(e.target.value)}
                  />
                </div>
              )}

              <div className="apps-code-shell">
                <div className="apps-code-shell-head">
                  <span className="mono apps-code-shell-title">
                    {cliTab === 'ps' ? 'PowerShell' : cliTab === 'zsh' ? 'Zsh / Bash' : cliTab === 'ssh' ? 'SSH Tunnel' : cliTab.toUpperCase()} · 127.0.0.1:{codeShellPort}
                  </span>
                  <button
                    type="button"
                    className={`apps-code-copy-btn ${copied ? 'is-copied' : ''}`}
                    onClick={handleCopy}
                  >
                    {copied ? <CheckTinyIcon size={12} /> : <CopyIcon size={12} />}
                    <span>{copied ? t('common.actions.copied') : t('appsIsolation.cli.copyCommand')}</span>
                  </button>
                </div>
                <div className="code-surface apps-code-body">{codeText}</div>
              </div>

              <div className="apps-inset-box" style={{ marginTop: 12 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 5 }}>
                  <strong style={{ fontSize: 12 }}>{t('appsIsolation.cli.telemetryTitle')}</strong>
                  <span className="pill-tag pill-tag--xs tag-emerald">{t('appsIsolation.cli.telemetryBadge')}</span>
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
                  {t('appsIsolation.cli.telemetryDescBefore')}<span className="mono">.claude / .codex / .gemini</span>{t('appsIsolation.cli.telemetryDescMiddle')}<span className="mono">127.0.0.1:1789x</span>{t('appsIsolation.cli.telemetryDescAfter')}
                </div>
              </div>
            </div>

            {focusedSeat && (
              <form onSubmit={handleSaveSeatOverrides} className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                <div className="apps-card-header-row">
                  <strong style={{ fontSize: 13 }}>{t('appsIsolation.seatOverrides.title', { name: focusedSeat.name })}</strong>
                  <span className="pill-tag pill-tag--xs tag-indigo mono">NO_PROXY</span>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginBottom: 4 }}>
                    {t('appsIsolation.seatOverrides.exeLabel')}
                  </div>
                  <input
                    className="clean-input mono"
                    style={{ fontSize: 11.5 }}
                    placeholder={
                      focusedSeat.id === 'gemini-desktop'
                        ? (data.os === 'mac'
                            ? t('appsIsolation.seatOverrides.exePlaceholderGeminiMac')
                            : t('appsIsolation.seatOverrides.exePlaceholderGeminiWin'))
                        : (data.os === 'mac'
                            ? t('appsIsolation.seatOverrides.exePlaceholderMac')
                            : t('appsIsolation.seatOverrides.exePlaceholderWin'))
                    }
                    value={customExeDraft}
                    onChange={e => setCustomExeDraft(e.target.value)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginBottom: 4 }}>
                    {t('appsIsolation.seatOverrides.noProxyLabel')}
                  </div>
                  <input
                    className="clean-input mono"
                    style={{ fontSize: 11.5 }}
                    placeholder={t('appsIsolation.seatOverrides.noProxyPlaceholder')}
                    value={customNoProxyDraft}
                    onChange={e => setCustomNoProxyDraft(e.target.value)}
                  />
                </div>
                <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                  <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={savingSeatPrefs}>
                    {savingSeatPrefs ? t('appsIsolation.seatOverrides.saving') : t('appsIsolation.seatOverrides.saveBtn')}
                  </button>
                </div>
              </form>
            )}

            {/* 多开账号隔离实例 (Profile Isolation) */}
            <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
              <div className="apps-card-header-row">
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <LayersInstanceIcon size={14} />
                  <strong style={{ fontSize: 13 }}>{t('appsIsolation.instances.title')}</strong>
                </div>
                <span className="pill-tag pill-tag--xs tag-indigo num">
                  {tp('appsIsolation.instances.createdCount', (data.instances ?? []).length)}
                </span>
              </div>
              <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                {t('appsIsolation.instances.descBefore')}<span className="mono">--user-data-dir / CLAUDE_CONFIG_DIR</span>{t('appsIsolation.instances.descAfter')}
              </div>

              {(data.instances ?? []).length > 0 && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                  {(data.instances ?? []).map(inst => {
                    const instBound = data.nodes.find(n => n.id === inst.boundNodeId);
                    const instBoundLabel = instBound ? translateNodeName(instBound.name) : inst.boundNodeId;
                    return (
                      <div key={inst.id} className="apps-instance-item">
                        <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                          <SeatBrandIcon seatId={inst.baseSeatId} size={16} />
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12, fontWeight: 600 }}>
                              {inst.name} <span className="mono" style={{ color: 'var(--accent-indigo)' }}>:{inst.localPort}</span>
                            </div>
                            <div className="mono" style={{ fontSize: 10.5, color: 'var(--text-muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', maxWidth: 230 }}>
                              {instBoundLabel} · {inst.profileDir}
                            </div>
                          </div>
                        </div>
                        <div style={{ display: 'flex', gap: 6, flexShrink: 0 }}>
                          <button
                            type="button"
                            className="btn-pill btn-indigo btn-sm"
                            disabled={busyInstId === inst.id}
                            onClick={() => handleLaunchInstance(inst.id)}
                          >
                            {t('appsIsolation.instances.btnLaunch')}
                          </button>
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-sm"
                            disabled={busyInstId === inst.id}
                            title={t('appsIsolation.instances.btnRemoveTitle')}
                            onClick={() => handleDeleteInstance(inst.id, false)}
                          >
                            {t('appsIsolation.instances.btnRemove')}
                          </button>
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-sm"
                            disabled={busyInstId === inst.id}
                            title={t('appsIsolation.instances.btnCleanupTitle')}
                            onClick={() => handleDeleteInstance(inst.id, true)}
                          >
                            {t('appsIsolation.instances.btnCleanup')}
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}

              <form onSubmit={handleCreateInstance} style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
                <select
                  className="clean-input"
                  style={{ height: 32, fontSize: 11.5 }}
                  aria-label={t('appsIsolation.instances.baseSeatAria')}
                  value={instBaseSeat}
                  onChange={e => setInstBaseSeat(e.target.value)}
                >
                  {data.seats.map(s => (
                    <option key={s.id} value={s.id}>{s.name}</option>
                  ))}
                </select>
                <input
                  className="clean-input"
                  style={{ height: 32, fontSize: 11.5 }}
                  placeholder={t('appsIsolation.instances.namePlaceholder')}
                  value={instName}
                  onChange={e => setInstName(e.target.value)}
                />
                <select
                  className="clean-input"
                  style={{ height: 32, fontSize: 11.5 }}
                  aria-label={t('appsIsolation.instances.boundNodeAria')}
                  value={instNodeId}
                  onChange={e => setInstNodeId(e.target.value)}
                >
                  {data.nodes.filter(n => !n.isInfoEntry).map(n => (
                    <option key={n.id} value={n.id}>{translateNodeName(n.name)}</option>
                  ))}
                </select>
                <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={creatingInst || !instName.trim()}>
                  {creatingInst ? t('appsIsolation.instances.creating') : t('appsIsolation.instances.createBtn')}
                </button>
              </form>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
