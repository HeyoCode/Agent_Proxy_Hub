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
import { maskIp } from '../privacy';

interface Props {
  data: OverviewResponse;
  selectedSeatId?: string;
  onSelectSeat?: (seatId: string) => void;
  privacyMode?: boolean;
  focusVerifyTarget?: AgyVerifyFocusTarget | null;
  onReload: () => Promise<void>;
  onApplyTakeover?: (seatId: string, updatedSeat?: AppSeat, seatTakeovers?: SeatTakeoverStatus[]) => void;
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
  onOpenSettings,
  onToast
}) => {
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
        return `# Gemini Desktop 智能双模（官方客户端封禁 --proxy-server 且忽略环境变量）\n# · 模式 A（Clash 活跃引流态）：点击左侧「一键接管 / 专线启动」自动热桥接 PROCESS-NAME,Gemini.exe -> 127.0.0.1:${focusedPort}\n# · 模式 B（免 Clash 直连态）：使用独立桌面容器直通 127.0.0.1:${focusedPort}（不影响日常浏览器）\n$profileDir = Join-Path $HOME ".agent-proxy-hub\\profiles\\gemini-desktop\\default"\n$hostExe = @("$env:ProgramFiles\\Google\\Chrome\\Application\\chrome.exe", "\${env:ProgramFiles(x86)}\\Microsoft\\Edge\\Application\\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1\nStart-Process -FilePath $hostExe -ArgumentList "--app=https://gemini.google.com","--user-data-dir=$profileDir","--proxy-server=http://127.0.0.1:${focusedPort}","--force-webrtc-ip-handling-policy=disable_non_proxied_udp","--no-first-run"`;
      }
      return `# PowerShell · ${focusedSeat.name} 独立专线注入\n$env:HTTPS_PROXY="http://127.0.0.1:${focusedPort}"\n$env:HTTP_PROXY="http://127.0.0.1:${focusedPort}"\n$env:ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"\n$env:NO_PROXY="${effectiveNoProxyWin}"\n${focusedCmdWin}`;
    }
    if (cliTab === 'zsh' && focusedSeat) {
      if (focusedSeat.id === 'gemini-desktop') {
        return `# Gemini Desktop 智能双模（macOS）\n# · 模式 A（Clash 活跃引流态）：点击「一键接管 / 专线启动」自动热桥接 PROCESS-NAME,Gemini -> 127.0.0.1:${focusedPort}\n# · 模式 B（免 Clash 直连态）：使用独立桌面容器直通 127.0.0.1:${focusedPort}\nPROFILE_DIR="$HOME/.agent-proxy-hub/profiles/gemini-desktop/default"\nmkdir -p "$PROFILE_DIR"\n"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --app="https://gemini.google.com" --user-data-dir="$PROFILE_DIR" --proxy-server="http://127.0.0.1:${focusedPort}" --force-webrtc-ip-handling-policy=disable_non_proxied_udp --no-first-run &`;
      }
      return `# Zsh / macOS · ${focusedSeat.name} 独立专线注入\nexport HTTPS_PROXY="http://127.0.0.1:${focusedPort}"\nexport HTTP_PROXY="http://127.0.0.1:${focusedPort}"\nexport ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"\nexport NO_PROXY="${effectiveNoProxyMac}"\n${focusedCmdMac}`;
    }
    if (cliTab === 'ssh' && focusedSeat) {
      const hostStr = sshHost.trim() || 'dev@your-remote-server';
      return `# 1) 在本地终端建立 SSH 反向代理隧道（将远端 :${focusedPort} 映射到本机 ${focusedSeat.name} 独立专线）\nssh -N -R 127.0.0.1:${focusedPort}:127.0.0.1:${focusedPort} ${hostStr}\n\n# 2) 或写入本地 ~/.ssh/config 长期自动映射\nHost remote-ai\n  HostName ${hostStr.includes('@') ? hostStr.split('@')[1] : hostStr}\n  RemoteForward 127.0.0.1:${focusedPort} 127.0.0.1:${focusedPort}\n\n# 3) 在远端服务器会话注入代理即可走本机静态住宅出口\nexport HTTPS_PROXY="http://127.0.0.1:${focusedPort}" HTTP_PROXY="http://127.0.0.1:${focusedPort}" ALL_PROXY="socks5h://127.0.0.1:${focusedPort}"\n${focusedCmdMac}`;
    }
    return data.cliSnippets[cliTab] ?? '';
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
      onToast(`已保存 ${focusedSeat.name} 自定义可执行路径与内网绕过规则`);
    } finally {
      setSavingSeatPrefs(false);
    }
  }

  const filteredSeats = data.seats.filter(seat => {
    const tk = data.seatTakeovers?.find(t => t.seatId === seat.id);
    if (appFilter === 'active' && !seat.enabled && !tk?.isTakenOver && !tk?.isProcessRunning) return false;
    const kw = appSearch.trim().toLowerCase();
    if (!kw) return true;
    return `${seat.name} ${seat.id} ${seat.subtitle} ${seat.processWin} ${seat.localPort}`.toLowerCase().includes(kw);
  });

  async function handleCopy() {
    await navigator.clipboard?.writeText(codeText);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
    onToast('已复制独立 CLI / IDE 隔离配置命令');
  }

  async function handleToggleTakeover(seatId: string, enable: boolean) {
    focusSeat(seatId);
    setBusySeat(seatId);
    try {
      const res = await api.setSeatTakeover(seatId, enable);
      onApplyTakeover?.(seatId, res.seat, res.seatTakeovers);
      await onReload();
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '接管操作失败');
    } finally {
      setBusySeat(null);
    }
  }

  async function handleLaunch(seatId: string) {
    setBusySeat(seatId);
    try {
      const res = await api.launchSeatApp(seatId);
      await onReload();
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '启动失败');
    } finally {
      setBusySeat(null);
    }
  }

  async function handleRestartSeat(seatId: string) {
    setBusySeat(seatId);
    try {
      const res = await api.restartSeatApp(seatId);
      await onReload();
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '重启重连失败');
    } finally {
      setBusySeat(null);
    }
  }

  async function handleTogglePin(seatId: string, currentPinned: boolean) {
    try {
      await api.updateSeat(seatId, { isPinned: !currentPinned });
      await onReload();
      onToast(!currentPinned ? '已置顶到列表前方' : '已取消置顶');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新置顶状态失败');
    }
  }

  async function handleToggleHide(seatId: string, currentHidden: boolean) {
    try {
      await api.updateSeat(seatId, { isHidden: !currentHidden });
      await onReload();
      onToast(!currentHidden ? '已隐藏该席位（主屏同步收纳）' : '已恢复显示该席位');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '更新显示状态失败');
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
      onToast('已更新手动排序');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '保存手动排序失败');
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
      onToast('置顶席位与普通席位分组独立，请先取消置顶或同组内拖拽排序');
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
      onToast('已保存手动席位排序');
    } catch (err) {
      onToast(err instanceof Error ? err.message : '保存席位排序失败');
    }
  }

  async function handleSwitchSortMode(mode: 'frequency' | 'manual') {
    if (mode === seatSortMode) return;
    try {
      if (mode === 'frequency') {
        await api.updatePreferences({ seatSortMode: 'frequency' });
        await onReload();
        onToast('已恢复按使用频率自动排序');
      } else {
        await api.reorderSeats(data.seats.map(s => s.id));
        await onReload();
        onToast('已切换为手动排序（支持拖拽或 ↑↓ 调整）');
      }
    } catch (err) {
      onToast(err instanceof Error ? err.message : '切换排序模式失败');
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
      onToast(`已创建隔离实例「${created.name}」(端口 :${created.localPort})`);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '创建多开实例失败');
    } finally {
      setCreatingInst(false);
    }
  }

  async function handleLaunchInstance(id: string) {
    setBusyInstId(id);
    try {
      const res = await api.launchInstance(id);
      await onReload();
      onToast(res.message);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '启动多开实例失败');
    } finally {
      setBusyInstId(null);
    }
  }

  async function handleDeleteInstance(id: string, cleanupDir = false) {
    setBusyInstId(id);
    try {
      const res = await api.deleteInstance(id, cleanupDir);
      await onReload();
      onToast(res.message);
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
            { value: 'accounts', label: '多应用账号池', count: totalManagedAccounts },
            { value: 'takeover', label: '应用接管与 CLI', count: data.seats.length }
          ]}
        />
        {subView === 'accounts' ? (
          <button
            type="button"
            className="btn-pill btn-soft btn-sm apps-subview-jump"
            onClick={() => setSubView('takeover')}
          >
            <span>应用接管与 CLI（{takenOverCount > 0 ? `${takenOverCount} 个已接管` : `${activeOrTakenCount} 个活跃`}）</span>
            <span aria-hidden="true">→</span>
          </button>
        ) : (
          <button
            type="button"
            className="btn-pill btn-soft btn-sm apps-subview-jump"
            onClick={() => setSubView('accounts')}
          >
            <span aria-hidden="true">←</span>
            <span>返回多应用账号池{totalManagedAccounts > 0 ? `（${totalManagedAccounts} 个已托管）` : ''}</span>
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
          onOpenSettings={onOpenSettings}
          onToast={onToast}
        />
      ) : (
        <div className="apps-takeover-grid">
          <div className="surface-card surface-card-pad apps-takeover-list-card">
            <div className="apps-card-header-row">
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                <span className="card-title-sm" style={{ whiteSpace: 'nowrap' }}>AI 应用无损接管</span>
                <span className="pill-tag pill-tag--xs tag-indigo num" style={{ flexShrink: 0 }}>
                  {data.seats.length} 款
                </span>
              </div>
              <SegmentedTabs<'frequency' | 'manual'>
                size="sm"
                value={seatSortMode}
                onChange={m => void handleSwitchSortMode(m)}
                items={[
                  { value: 'frequency', label: '按频率自动' },
                  { value: 'manual', label: '手动排序' }
                ]}
              />
            </div>
            <div className="card-subtitle-sm" style={{ marginBottom: 12 }}>
              不改系统全局代理；点击「一键接管」即可自动备份并绑定独立代理端口，随时支持无损还原。
            </div>

            <div className="apps-filter-toolbar">
              <input
                className="clean-input apps-search-input"
                placeholder="搜索应用、进程或端口..."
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
                  {showHidden ? '收起隐藏' : `隐藏 ${hiddenSeatsCount}`}
                </button>
              )}
              <SegmentedTabs<'all' | 'active'>
                size="sm"
                value={appFilter}
                onChange={setAppFilter}
                items={[
                  { value: 'all', label: '全部', count: data.seats.length },
                  { value: 'active', label: '已启用/接管', count: activeOrTakenCount }
                ]}
              />
            </div>

            <div className="apps-seat-list">
              {visibleSeats.map(seat => {
                const bound = data.nodes.find(n => n.id === seat.boundNodeId);
                const proc = data.os === 'mac' ? seat.processMac : seat.processWin;
                const takeover = data.seatTakeovers?.find(t => t.seatId === seat.id);
                const snap = data.trafficSnapshots.find(t => t.seatId === seat.id);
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
                              <span className="pill-tag pill-tag--xs tag-indigo">置顶</span>
                            )}
                            {takeover?.isProcessRunning && (
                              <span className="pill-tag pill-tag--xs tag-emerald">运行中</span>
                            )}
                          </div>
                          <div className="num cell-ellipsis apps-seat-proc" title={`目标进程：${proc}`}>
                            <span className="mono">{proc}</span>
                          </div>
                        </div>
                      </div>

                      <div className="apps-seat-head-right" onClick={e => e.stopPropagation()}>
                        <div className="apps-seat-ops">
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={seat.isPinned ? '取消置顶' : '置顶席位'}
                            style={{ color: seat.isPinned ? 'var(--accent-indigo)' : undefined }}
                            onClick={() => handleTogglePin(seat.id, Boolean(seat.isPinned))}
                          >
                            <PinStarIcon pinned={Boolean(seat.isPinned)} size={12} />
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title="上移排序"
                            onClick={() => handleMoveSeat(seat.id, -1)}
                          >
                            ↑
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title="下移排序"
                            onClick={() => handleMoveSeat(seat.id, 1)}
                          >
                            ↓
                          </button>
                          <button
                            type="button"
                            className="seat-mini-op-btn"
                            title={seat.isHidden ? '取消隐藏' : '隐藏此应用'}
                            onClick={() => handleToggleHide(seat.id, Boolean(seat.isHidden))}
                          >
                            {seat.isHidden ? '显' : '隐'}
                          </button>
                        </div>
                        <span className={`pill-tag pill-tag--xs ${takeover?.isTakenOver ? 'tag-emerald' : 'tag-amber'}`}>
                          {takeover?.isTakenOver ? '已接管' : '待接管'}
                        </span>
                        <span className={`pill-tag pill-tag--xs mono ${seat.enabled ? 'tag-indigo' : 'tag-neutral'}`}>
                          {seat.enabled ? `:${seat.localPort}` : '暂停'}
                        </span>
                      </div>
                    </div>

                    <div className="apps-seat-metrics">
                      <div className="apps-seat-metric-item" style={{ minWidth: 0 }}>
                        <span className="apps-metric-k">绑定专线</span>
                        <strong
                          className="cell-ellipsis apps-metric-v"
                          title={`${bound?.name ?? '未绑定'}${bound?.exitIp && bound.exitIp !== '—' ? ` (${maskIp(bound.exitIp, privacyMode)})` : ''}`}
                        >
                          {bound?.name ?? '未绑定'}{bound?.exitIp && bound.exitIp !== '—' ? ` (${maskIp(bound.exitIp, privacyMode)})` : ''}
                        </strong>
                      </div>
                      <div className="apps-seat-metric-item apps-seat-metric-right">
                        <span className="apps-metric-k">直出吞吐</span>
                        <strong className="num nowrap apps-metric-v">
                          ↑ {formatBytes(snap?.bytesTx ?? 0)} / ↓ {formatBytes(snap?.bytesRx ?? 0)}
                        </strong>
                      </div>
                    </div>

                    {takeover?.statusHint && (
                      <div className="apps-seat-hint">
                        {takeover.statusHint}
                      </div>
                    )}

                    <div className="apps-seat-footer" onClick={e => e.stopPropagation()}>
                      <span className="mono apps-seat-mode" title={takeover?.modeSummary ?? '独立端口模式'}>
                        {takeover?.modeSummary ?? '独立端口模式'}
                      </span>
                      <div className="apps-seat-actions">
                        <button
                          type="button"
                          disabled={isBusy}
                          className={`btn-pill apps-takeover-btn ${takeover?.isTakenOver ? 'is-taken' : 'is-ready'}`}
                          onClick={() => handleToggleTakeover(seat.id, !(takeover?.isTakenOver ?? false))}
                        >
                          <PlugTakeoverIcon size={13} />
                          <span>{takeover?.isTakenOver ? '已接管 · 还原' : '一键接管'}</span>
                        </button>
                        {!isAntigravity && (
                          <button
                            type="button"
                            disabled={isBusy}
                            className="btn-pill btn-sm btn-soft"
                            title="优雅关闭旧进程并携带独立代理端口重启"
                            onClick={() => handleRestartSeat(seat.id)}
                          >
                            <RefreshSpinIcon size={12} spinning={isBusy} />
                            <span>重启重连</span>
                          </button>
                        )}
                        <button
                          type="button"
                          disabled={isBusy}
                          className="btn-pill btn-sm btn-soft"
                          onClick={() => handleLaunch(seat.id)}
                        >
                          <PlayLaunchIcon size={12} />
                          <span>专线启动</span>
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
                <span className="card-title-sm">CLI / IDE 隔离配置命令</span>
                <span className="pill-tag pill-tag--xs tag-indigo mono">
                  {focusedSeat ? `${focusedSeat.name} · :${focusedSeat.localPort}` : '防串线'}
                </span>
              </div>
              <div className="card-subtitle-sm" style={{ marginBottom: 12 }}>
                点击左侧应用切换专属命令，粘贴至终端即可覆盖系统代理变量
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
                    placeholder="输入 SSH 目标主机（如 dev@192.168.1.50）"
                    value={sshHost}
                    onChange={e => setSshHost(e.target.value)}
                  />
                </div>
              )}

              <div className="apps-code-shell">
                <div className="apps-code-shell-head">
                  <span className="mono apps-code-shell-title">
                    {cliTab === 'ps' ? 'PowerShell' : cliTab === 'zsh' ? 'Zsh / Bash' : cliTab === 'ssh' ? 'SSH Tunnel' : cliTab.toUpperCase()} · 127.0.0.1:{focusedPort}
                  </span>
                  <button
                    type="button"
                    className={`apps-code-copy-btn ${copied ? 'is-copied' : ''}`}
                    onClick={handleCopy}
                  >
                    {copied ? <CheckTinyIcon size={12} /> : <CopyIcon size={12} />}
                    <span>{copied ? '已复制' : '复制命令'}</span>
                  </button>
                </div>
                <div className="code-surface apps-code-body">{codeText}</div>
              </div>

              <div className="apps-inset-box" style={{ marginTop: 12 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 5 }}>
                  <strong style={{ fontSize: 12 }}>关于吞吐计数与用量统计</strong>
                  <span className="pill-tag pill-tag--xs tag-emerald">双源零冲突</span>
                </div>
                <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.55 }}>
                  Token 用量直接扫描 <span className="mono">.claude / .codex / .gemini</span> 会话日志；右栏「累计直出吞吐」统计经由 <span className="mono">127.0.0.1:1789x</span> 端口的真实 TCP 流量。完成左侧「一键接管」并重启对应软件后，流量与 Token 即会同步归集。
                </div>
              </div>
            </div>

            {focusedSeat && (
              <form onSubmit={handleSaveSeatOverrides} className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
                <div className="apps-card-header-row">
                  <strong style={{ fontSize: 13 }}>{focusedSeat.name} · 自定义路径与绕过域</strong>
                  <span className="pill-tag pill-tag--xs tag-indigo mono">NO_PROXY</span>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginBottom: 4 }}>
                    自定义可执行文件 / CLI 命令路径（留空自动探测）
                  </div>
                  <input
                    className="clean-input mono"
                    style={{ fontSize: 11.5 }}
                    placeholder={
                      focusedSeat.id === 'gemini-desktop'
                        ? (data.os === 'mac'
                            ? '留空智能探测（支持指定 Gemini.app 或 Google Chrome 可执行文件）'
                            : '留空智能探测（支持指定 Gemini.exe 或 chrome.exe / msedge.exe）')
                        : (data.os === 'mac' ? '例如：/Applications/Cursor.app' : '例如：D:\\Apps\\Cursor\\Cursor.exe')
                    }
                    value={customExeDraft}
                    onChange={e => setCustomExeDraft(e.target.value)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginBottom: 4 }}>
                    附加内网绕过规则（追加到 NO_PROXY，逗号分隔）
                  </div>
                  <input
                    className="clean-input mono"
                    style={{ fontSize: 11.5 }}
                    placeholder="例如：*.internal.corp, git.company.local, 172.25.0.0/16"
                    value={customNoProxyDraft}
                    onChange={e => setCustomNoProxyDraft(e.target.value)}
                  />
                </div>
                <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                  <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={savingSeatPrefs}>
                    {savingSeatPrefs ? '保存中...' : '保存应用级配置'}
                  </button>
                </div>
              </form>
            )}

            {/* 多开账号隔离实例 (Profile Isolation) */}
            <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
              <div className="apps-card-header-row">
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <LayersInstanceIcon size={14} />
                  <strong style={{ fontSize: 13 }}>多开账号隔离实例</strong>
                </div>
                <span className="pill-tag pill-tag--xs tag-indigo num">已建 {(data.instances ?? []).length} 个</span>
              </div>
              <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                为同一款 IDE / CLI 分配独立的 <span className="mono">--user-data-dir / CLAUDE_CONFIG_DIR</span> 与独立本地代理端口（:17920 起），实现多号并发双开且出口 IP 隔离。
              </div>

              {(data.instances ?? []).length > 0 && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                  {(data.instances ?? []).map(inst => {
                    const instBound = data.nodes.find(n => n.id === inst.boundNodeId);
                    return (
                      <div key={inst.id} className="apps-instance-item">
                        <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                          <SeatBrandIcon seatId={inst.baseSeatId} size={16} />
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12, fontWeight: 600 }}>
                              {inst.name} <span className="mono" style={{ color: 'var(--accent-indigo)' }}>:{inst.localPort}</span>
                            </div>
                            <div className="mono" style={{ fontSize: 10.5, color: 'var(--text-muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', maxWidth: 230 }}>
                              {instBound?.name ?? inst.boundNodeId} · {inst.profileDir}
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
                            启动
                          </button>
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-sm"
                            disabled={busyInstId === inst.id}
                            title="仅移除实例记录，保留磁盘配置目录"
                            onClick={() => handleDeleteInstance(inst.id, false)}
                          >
                            移除
                          </button>
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-sm"
                            disabled={busyInstId === inst.id}
                            title="移除实例并将位于受管根目录下的配置目录安全移入回收区（外部自定义目录受保护绝不删除）"
                            onClick={() => handleDeleteInstance(inst.id, true)}
                          >
                            清理回收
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
                  placeholder="实例名称（如：工作主号）"
                  value={instName}
                  onChange={e => setInstName(e.target.value)}
                />
                <select
                  className="clean-input"
                  style={{ height: 32, fontSize: 11.5 }}
                  value={instNodeId}
                  onChange={e => setInstNodeId(e.target.value)}
                >
                  {data.nodes.filter(n => !n.isInfoEntry).map(n => (
                    <option key={n.id} value={n.id}>{n.name}</option>
                  ))}
                </select>
                <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={creatingInst || !instName.trim()}>
                  {creatingInst ? '创建中...' : '+ 新建隔离实例'}
                </button>
              </form>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
