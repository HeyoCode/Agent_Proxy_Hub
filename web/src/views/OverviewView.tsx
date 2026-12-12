import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AppSeat,
  OverviewResponse,
  UsageDashboardResponse,
  api,
  formatCompactTokens
} from '../api';
import {
  AlertCircleIcon,
  CheckTinyIcon,
  CrossTinyIcon,
  SeatBrandIcon,
  ShieldCheckIcon
} from '../components/Icons';
import { SegmentedTabs } from '../components/SegmentedTabs';
import { useI18n } from '../i18n';
import { maskIp } from '../privacy';

interface Props {
  data: OverviewResponse;
  selectedSeatId: string;
  privacyMode?: boolean;
  onSelectSeat: (seatId: string) => void;
  onReload: () => Promise<void>;
  onToast: (msg: string) => void;
  onOpenBatch: () => void;
  onGoStats: () => void;
}

interface ChartPoint {
  label: string;
  tokens: number;
  requests: number;
  costUsd: number;
}

function buildSmoothSvgPath(pts: { x: number; y: number }[]): { line: string; area: string } {
  if (pts.length === 0) return { line: '', area: '' };
  if (pts.length === 1) {
    const p = pts[0];
    return {
      line: `M ${p.x} ${p.y}`,
      area: `M ${p.x} 118 L ${p.x} ${p.y} L ${p.x} 118 Z`
    };
  }

  let line = `M ${pts[0].x.toFixed(2)} ${pts[0].y.toFixed(2)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[i === 0 ? i : i - 1];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = pts[i + 2 < pts.length ? i + 2 : i + 1];

    const cp1x = p1.x + (p2.x - p0.x) / 6;
    const cp1y = p1.y + (p2.y - p0.y) / 6;
    const cp2x = p2.x - (p3.x - p1.x) / 6;
    const cp2y = p2.y - (p3.y - p1.y) / 6;
    line += ` C ${cp1x.toFixed(2)} ${cp1y.toFixed(2)}, ${cp2x.toFixed(2)} ${cp2y.toFixed(2)}, ${p2.x.toFixed(2)} ${p2.y.toFixed(2)}`;
  }

  const last = pts[pts.length - 1];
  const area = `${line} L ${last.x.toFixed(2)} 118 L ${pts[0].x.toFixed(2)} 118 Z`;
  return { line, area };
}

export const OverviewView: React.FC<Props> = ({
  data,
  selectedSeatId,
  privacyMode = false,
  onSelectSeat,
  onReload,
  onToast,
  onOpenBatch,
  onGoStats
}) => {
  const { t, tp, translateBackend, translateNodeName } = useI18n();
  const [chartRange, setChartRange] = useState<'today' | '7d'>('today');
  const [stats, setStats] = useState<UsageDashboardResponse | null>(null);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [showAllSeats, setShowAllSeats] = useState(true);
  const [topoPage, setTopoPage] = useState(0);
  const [togglingAll, setTogglingAll] = useState(false);
  const [togglingIpv6, setTogglingIpv6] = useState(false);
  const [draggingSeatId, setDraggingSeatId] = useState<string | null>(null);
  const [dragOverSeatId, setDragOverSeatId] = useState<string | null>(null);
  const [savingSeatOrder, setSavingSeatOrder] = useState(false);
  const [chartWidth, setChartWidth] = useState(420);
  const [topoWidth, setTopoWidth] = useState(240);
  const chartBoxRef = useRef<HTMLDivElement | null>(null);
  const topoBoxRef = useRef<HTMLDivElement | null>(null);
  const draggingSeatRef = useRef<string | null>(null);
  const statsInFlightRef = useRef(false);

  useEffect(() => {
    const updateSizes = () => {
      if (chartBoxRef.current) {
        const w = Math.round(chartBoxRef.current.clientWidth);
        if (w >= 260) setChartWidth(w);
      }
      if (topoBoxRef.current) {
        const w = Math.round(topoBoxRef.current.clientWidth);
        if (w >= 160) setTopoWidth(w);
      }
    };
    updateSizes();
    if (typeof ResizeObserver === 'undefined') {
      window.addEventListener('resize', updateSizes);
      return () => window.removeEventListener('resize', updateSizes);
    }
    const ro = new ResizeObserver(updateSizes);
    if (chartBoxRef.current) ro.observe(chartBoxRef.current);
    if (topoBoxRef.current) ro.observe(topoBoxRef.current);
    return () => ro.disconnect();
  }, []);

  const seatSortMode: 'frequency' | 'manual' =
    data.preferences?.seatSortMode === 'manual' ? 'manual' : 'frequency';

  async function handleChangeSeatSortMode(mode: 'frequency' | 'manual') {
    if (savingSeatOrder || mode === seatSortMode) return;
    setSavingSeatOrder(true);
    try {
      if (mode === 'frequency') {
        await api.updatePreferences({ seatSortMode: 'frequency' });
        await onReload();
        onToast(t('overview.seats.sortFrequencyToast'));
      } else {
        await api.reorderSeats(data.seats.map(s => s.id));
        await onReload();
        onToast(t('overview.seats.sortManualToast'));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.seats.sortFailedToast'));
    } finally {
      setSavingSeatOrder(false);
    }
  }

  async function handleDropSeatCard(targetSeatId: string, transferredId?: string) {
    const sourceId = draggingSeatRef.current || transferredId || draggingSeatId;
    draggingSeatRef.current = null;
    setDraggingSeatId(null);
    setDragOverSeatId(null);
    if (!sourceId || sourceId === targetSeatId || savingSeatOrder) return;

    const ids = data.seats.map(s => s.id);
    const fromIdx = ids.indexOf(sourceId);
    const toIdx = ids.indexOf(targetSeatId);
    if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return;

    ids.splice(fromIdx, 1);
    ids.splice(toIdx, 0, sourceId);

    setSavingSeatOrder(true);
    try {
      await api.reorderSeats(ids);
      await onReload();
      onToast(t('overview.seats.reorderSavedToast'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.seats.reorderFailedToast'));
    } finally {
      setSavingSeatOrder(false);
    }
  }

  useEffect(() => {
    let active = true;
    let seq = 0;
    const pullStats = (silent: boolean) => {
      if (silent && statsInFlightRef.current) return;
      const mySeq = ++seq;
      statsInFlightRef.current = true;
      void api.getStatsDashboard({
        range: chartRange,
        appFilter: 'all',
        modelFilter: 'all',
        page: 1,
        pageSize: 1
      }).then(res => {
        if (active && mySeq === seq) {
          setStats(res);
        }
      }).catch(() => {}).finally(() => {
        if (mySeq === seq) {
          statsInFlightRef.current = false;
        }
      });
    };

    pullStats(false);
    setHoverIdx(null);
    const timer = window.setInterval(() => {
      if (!document.hidden) pullStats(true);
    }, 5000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [chartRange]);

  const offlineEnabledSeat = data.seats.find(s => {
    if (!s.enabled) return false;
    const n = data.nodes.find(node => node.id === s.boundNodeId);
    return n?.status === 'offline';
  });
  const needsNodeSetup = data.nodes.length <= 1 || Boolean(offlineEnabledSeat);
  const allEnabled = data.seats.length > 0 && data.seats.every(s => s.enabled);

  async function handleToggleAll() {
    setTogglingAll(true);
    try {
      const next = !allEnabled;
      await api.toggleAllSeats(next);
      await onReload();
      onToast(next ? t('overview.controls.allEnabledToast') : t('overview.controls.allPausedToast'));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.controls.toggleAllFailedToast'));
    } finally {
      setTogglingAll(false);
    }
  }

  async function handleToggleSeat(seat: AppSeat) {
    try {
      const next = !seat.enabled;
      await api.updateSeat(seat.id, { enabled: next });
      await onReload();
      onToast(t(next ? 'overview.controls.seatEnabledToast' : 'overview.controls.seatPausedToast', { name: seat.name }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.controls.toggleSeatFailedToast'));
    }
  }

  async function handleToggleIsolation(key: 'tlsSniRecoveryEnabled' | 'globalKillSwitch' | 'enableIpv6', label: string) {
    const next = !data.isolation[key];
    if (key === 'enableIpv6') setTogglingIpv6(true);
    try {
      await api.updateIsolation({ [key]: next });
      await onReload();
      onToast(t(next ? 'overview.controls.isolationEnabledToast' : 'overview.controls.isolationDisabledToast', { label }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('overview.controls.isolationUpdateFailedToast', { label }));
    } finally {
      if (key === 'enableIpv6') setTogglingIpv6(false);
    }
  }

  const chartPoints: ChartPoint[] = useMemo(() => {
    const raw = stats?.timeline ?? [];
    if (raw.length === 0) {
      return chartRange === '7d'
        ? [
            t('overview.chart.weekdays.mon'),
            t('overview.chart.weekdays.tue'),
            t('overview.chart.weekdays.wed'),
            t('overview.chart.weekdays.thu'),
            t('overview.chart.weekdays.fri'),
            t('overview.chart.weekdays.sat'),
            t('overview.chart.weekdays.sun')
          ].map(label => ({ label, tokens: 0, requests: 0, costUsd: 0 }))
        : ['00:00', '04:00', '08:00', '12:00', '16:00', '20:00', '23:00'].map(label => ({ label, tokens: 0, requests: 0, costUsd: 0 }));
    }

    if (raw.length <= 8) {
      return raw.map(pt => ({
        label: translateBackend(pt.label),
        tokens: pt.totalTokens,
        requests: pt.requests,
        costUsd: pt.costUsd
      }));
    }

    const buckets: ChartPoint[] = [];
    const chunk = Math.ceil(raw.length / 8);
    for (let i = 0; i < raw.length; i += chunk) {
      const slice = raw.slice(i, i + chunk);
      buckets.push({
        label: translateBackend(slice[0].label),
        tokens: slice.reduce((acc, x) => acc + x.totalTokens, 0),
        requests: slice.reduce((acc, x) => acc + x.requests, 0),
        costUsd: slice.reduce((acc, x) => acc + x.costUsd, 0)
      });
    }
    return buckets;
  }, [stats, chartRange, t, translateBackend]);

  const maxTokens = Math.max(1, ...chartPoints.map(p => p.tokens));
  const peakIdx = chartPoints.reduce((best, p, i, arr) => (p.tokens > arr[best].tokens ? i : best), 0);
  const activeIdx = hoverIdx !== null && chartPoints[hoverIdx] ? hoverIdx : (chartPoints[peakIdx]?.tokens > 0 ? peakIdx : Math.floor(chartPoints.length / 2));

  const svgCoords = useMemo(() => {
    const left = 24;
    const right = Math.max(left + 120, chartWidth - 24);
    const top = 38;
    const bottom = 104;
    const span = right - left;
    const hasData = chartPoints.some(p => p.tokens > 0);
    return chartPoints.map((pt, i) => {
      const x = chartPoints.length === 1 ? (left + right) / 2 : left + (span * i) / (chartPoints.length - 1);
      const y = hasData
        ? bottom - (pt.tokens / maxTokens) * (bottom - top)
        : 102;
      return { x, y };
    });
  }, [chartPoints, maxTokens, chartWidth]);

  const { line: linePath, area: areaPath } = useMemo(() => buildSmoothSvgPath(svgCoords), [svgCoords]);
  const activeCoord = svgCoords[activeIdx] ?? { x: chartWidth / 2, y: 80 };
  const activePoint = chartPoints[activeIdx];

  // 独立分流总控动态槽位：优先展示已启用与置顶席位（排除已隐藏席位），支持翻页总控全部支持应用
  const orderedTopoSeats = useMemo(() => {
    return data.seats
      .filter(s => !s.isHidden || s.enabled)
      .sort((a, b) => Number(b.enabled) - Number(a.enabled) || Number(Boolean(b.isPinned)) - Number(Boolean(a.isPinned)));
  }, [data.seats]);
  const topoPageSize = 4;
  const topoTotalPages = Math.max(1, Math.ceil(orderedTopoSeats.length / topoPageSize));
  const safeTopoPage = Math.min(topoPage, topoTotalPages - 1);
  const topoSlice = orderedTopoSeats.slice(safeTopoPage * topoPageSize, safeTopoPage * topoPageSize + topoPageSize);
  const slot0 = topoSlice[0];
  const slot1 = topoSlice[1];
  const slot2 = topoSlice[2];
  const slot3 = topoSlice[3];

  const nicShort = data.lockedNic ? data.lockedNic.name : t('overview.controls.nicStandby');

  const renderControlNode = (
    title: string,
    sub: string,
    isOn: boolean,
    actionLabelOn: string,
    actionLabelOff: string,
    onSelect: (() => void) | null,
    onToggle: () => void,
    isFocused: boolean
  ) => (
    <div
      className={`ctrl-node ${isFocused ? 'is-focused' : ''}`}
      onClick={() => onSelect?.()}
    >
      <div className={`ctrl-status-dot ${isOn ? 'ok' : 'off'}`}>
        {isOn ? <CheckTinyIcon /> : <CrossTinyIcon />}
      </div>
      <div style={{ minWidth: 0 }}>
        <div className="ctrl-node-title">{title}</div>
        <div className="ctrl-node-sub num">{sub}</div>
        <button
          type="button"
          className={`ctrl-mini-action ${isOn ? '' : 'is-off'}`}
          onClick={e => {
            e.stopPropagation();
            onToggle();
          }}
        >
          {isOn ? actionLabelOn : actionLabelOff}
        </button>
      </div>
    </div>
  );

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 18 }}>
      <div className="overview-top-grid">
        <div className="overview-left-stack">
          {/* 1. 智能状态横幅卡 */}
          <div className={`alert-banner-card ${needsNodeSetup ? 'coral' : 'indigo'}`}>
            <div>
              <div className="alert-title-row">
                {needsNodeSetup ? <AlertCircleIcon size={17} /> : <ShieldCheckIcon size={17} />}
                <span>{needsNodeSetup ? t('overview.banner.needsSetupTitle') : t('overview.banner.healthyTitle')}</span>
              </div>
              <div className="alert-body-text">
                {offlineEnabledSeat
                  ? t('overview.banner.offlineSeatDesc', { name: offlineEnabledSeat.name })
                  : needsNodeSetup
                    ? t('overview.banner.needsSetupDesc')
                    : tp('overview.banner.healthyDesc', data.excludedVirtualNics.length)}
              </div>
            </div>
            <button
              type="button"
              className="btn-pill btn-white btn-sm"
              onClick={needsNodeSetup ? onOpenBatch : onGoStats}
            >
              {needsNodeSetup ? t('overview.banner.importNodesBtn') : t('overview.banner.viewUsageBtn')}
            </button>
          </div>

          {/* 2. 平滑三次贝塞尔用量趋势卡 */}
          <div className="surface-card surface-card-pad" style={{ flex: '1 1 auto', display: 'flex', flexDirection: 'column', justifyContent: 'space-between' }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <span className="card-title-sm">{t('overview.chart.title')}</span>
                <span className="card-subtitle-sm" style={{ marginLeft: 6 }}>{t('overview.chart.subtitle')}</span>
              </div>
              <SegmentedTabs
                size="sm"
                value={chartRange}
                onChange={setChartRange}
                items={[
                  { value: 'today', label: t('overview.chart.rangeToday') },
                  { value: '7d', label: t('overview.chart.range7d') }
                ]}
              />
            </div>

            <div ref={chartBoxRef} style={{ position: 'relative', marginTop: 8, width: '100%' }}>
              <svg
                viewBox={`0 0 ${chartWidth} 138`}
                style={{ width: '100%', height: 148, display: 'block', overflow: 'visible' }}
              >
                <defs>
                  <linearGradient id="coralAreaGrad" x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0%" stopColor="#F27973" stopOpacity="0.24" />
                    <stop offset="100%" stopColor="#F27973" stopOpacity="0.01" />
                  </linearGradient>
                </defs>

                {[42, 72, 102].map(y => (
                  <line key={y} x1="12" y1={y} x2={chartWidth - 12} y2={y} stroke="var(--divider)" strokeWidth="1" />
                ))}

                {areaPath && <path d={areaPath} fill="url(#coralAreaGrad)" />}
                {linePath && <path d={linePath} fill="none" stroke="#F27973" strokeWidth="2.4" strokeLinecap="round" />}

                <line
                  className="chart-hover-line"
                  x1={activeCoord.x}
                  y1={activeCoord.y}
                  x2={activeCoord.x}
                  y2="118"
                  stroke="#F27973"
                  strokeOpacity="0.35"
                  strokeDasharray="3 3"
                  strokeWidth="1.2"
                />
                <circle className="chart-hover-halo" cx={activeCoord.x} cy={activeCoord.y} r="7" fill="#F27973" fillOpacity="0.2" />
                <circle className="chart-hover-dot" cx={activeCoord.x} cy={activeCoord.y} r="3.6" fill="#F27973" stroke="#FFFFFF" strokeWidth="1.6" />

                {svgCoords.map((pt, i) => {
                  const hitW = chartPoints.length > 1
                    ? Math.max(36, (chartWidth - 48) / (chartPoints.length - 1))
                    : 64;
                  return (
                    <g key={chartPoints[i].label}>
                      <rect
                        x={pt.x - hitW / 2}
                        y="10"
                        width={hitW}
                        height="112"
                        fill="transparent"
                        style={{ cursor: 'pointer' }}
                        onMouseEnter={() => setHoverIdx(i)}
                      />
                      <text
                        x={pt.x}
                        y="134"
                        textAnchor="middle"
                        fontSize="10"
                        fontFamily="var(--font-sans)"
                        fill={i === activeIdx ? '#EA6660' : 'var(--text-muted)'}
                        fontWeight={i === activeIdx ? '700' : '500'}
                      >
                        {chartPoints[i].label}
                      </text>
                    </g>
                  );
                })}
              </svg>

              {activePoint && (
                <div
                  className="chart-popover-tip"
                  style={{
                    position: 'absolute',
                    left: `${Math.min(88, Math.max(12, (activeCoord.x / chartWidth) * 100))}%`,
                    top: `${Math.max(2, Math.min(54, ((activeCoord.y - 38) / 138) * 100))}%`,
                    transform: 'translate(-50%, -25%)'
                  }}
                >
                  <div className="num" style={{ fontSize: 10, color: 'var(--text-muted)' }}>
                    {activePoint.label} · {tp('overview.chart.requestsCount', activePoint.requests)}
                  </div>
                  <div className="num" style={{ fontSize: 11.5, fontWeight: 700, color: 'var(--text-primary)' }}>
                    {t('overview.chart.tokensValue', { value: activePoint.tokens > 0 ? formatCompactTokens(activePoint.tokens) : '0' })}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>

        {/* 3. 右侧：独立分流总控卡片 */}
        <div className="surface-card controls-card">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <div className="card-title-sm">{t('overview.controls.title')}</div>
              {topoTotalPages > 1 && (
                <div
                  style={{
                    display: 'inline-flex',
                    alignItems: 'center',
                    gap: 2,
                    background: 'var(--bg-subtle)',
                    borderRadius: 7,
                    padding: '2px 4px',
                    fontSize: 11,
                    color: 'var(--text-secondary)'
                  }}
                >
                  <button
                    type="button"
                    aria-label={t('overview.controls.prevPageAria')}
                    style={{
                      border: 'none',
                      background: 'transparent',
                      color: 'var(--text-secondary)',
                      width: 18,
                      height: 18,
                      borderRadius: 5,
                      cursor: 'pointer',
                      fontSize: 12,
                      lineHeight: 1,
                      display: 'inline-flex',
                      alignItems: 'center',
                      justifyContent: 'center'
                    }}
                    onClick={() => setTopoPage(p => (p <= 0 ? topoTotalPages - 1 : p - 1))}
                  >
                    ‹
                  </button>
                  <span className="num" style={{ padding: '0 3px', fontSize: 10.5, fontWeight: 600 }}>
                    {safeTopoPage + 1}/{topoTotalPages}
                  </span>
                  <button
                    type="button"
                    aria-label={t('overview.controls.nextPageAria')}
                    style={{
                      border: 'none',
                      background: 'transparent',
                      color: 'var(--text-secondary)',
                      width: 18,
                      height: 18,
                      borderRadius: 5,
                      cursor: 'pointer',
                      fontSize: 12,
                      lineHeight: 1,
                      display: 'inline-flex',
                      alignItems: 'center',
                      justifyContent: 'center'
                    }}
                    onClick={() => setTopoPage(p => (p + 1) % topoTotalPages)}
                  >
                    ›
                  </button>
                </div>
              )}
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 16 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600, color: data.isolation.enableIpv6 ? 'var(--accent-indigo)' : 'var(--text-secondary)' }}>
                  IPv6
                </span>
                <label className="nordic-switch" title={t('overview.controls.ipv6SwitchTooltip')}>
                  <input
                    type="checkbox"
                    checked={data.isolation.enableIpv6}
                    disabled={togglingIpv6}
                    onChange={() => handleToggleIsolation('enableIpv6', t('overview.controls.isolationIpv6Label'))}
                  />
                  <span className="nordic-slider" />
                </label>
              </div>
              <div style={{ width: 1, height: 14, background: 'var(--divider)' }} aria-hidden="true" />
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
                  {allEnabled ? t('overview.controls.allOn') : t('overview.controls.enableAll')}
                </span>
                <label className="nordic-switch" title={t('overview.controls.toggleAllTooltip')}>
                  <input
                    type="checkbox"
                    checked={allEnabled}
                    disabled={togglingAll}
                    onChange={handleToggleAll}
                  />
                  <span className="nordic-slider" />
                </label>
              </div>
            </div>
          </div>

          <div className="controls-stage">
            <div className="ctrl-col">
              {slot0 ? renderControlNode(
                slot0.name,
                `:${slot0.localPort}`,
                slot0.enabled,
                t('overview.controls.seatOn'),
                t('overview.controls.seatOff'),
                () => onSelectSeat(slot0.id),
                () => handleToggleSeat(slot0),
                selectedSeatId === slot0.id
              ) : <div style={{ minHeight: 58 }} />}
              {slot1 ? renderControlNode(
                slot1.name,
                `:${slot1.localPort}`,
                slot1.enabled,
                t('overview.controls.seatOn'),
                t('overview.controls.seatOff'),
                () => onSelectSeat(slot1.id),
                () => handleToggleSeat(slot1),
                selectedSeatId === slot1.id
              ) : <div style={{ minHeight: 58 }} />}
              {renderControlNode(
                t('overview.controls.sniTitle'),
                data.isolation.tlsSniRecoveryEnabled ? t('overview.controls.sniSubOn') : t('overview.controls.sniSubOff'),
                data.isolation.tlsSniRecoveryEnabled,
                t('overview.controls.sniActionOn'),
                t('overview.controls.sniActionOff'),
                null,
                () => handleToggleIsolation('tlsSniRecoveryEnabled', t('overview.controls.isolationSniLabel')),
                false
              )}
            </div>

            {/* 中央精密物理网卡直出拓扑核心 SVG（宽度随窗口自适应，连线始终紧贴左右两列节点） */}
            <div ref={topoBoxRef} className="ctrl-center-diagram">
              {(() => {
                const tw = Math.max(180, topoWidth);
                const cx = tw / 2;
                const leftBend = Math.max(20, cx - 64);
                const rightBend = Math.min(tw - 20, cx + 64);
                return (
                  <svg
                    viewBox={`0 0 ${tw} 220`}
                    style={{ width: '100%', height: 220, display: 'block', overflow: 'visible' }}
                    aria-hidden="true"
                  >
                    <path
                      d={`M 4 34 H ${leftBend.toFixed(1)} L ${(cx - 36).toFixed(1)} 68`}
                      className={slot0?.enabled ? 'ctrl-wire-active' : ''}
                      stroke={slot0?.enabled ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />
                    <path
                      d={`M 4 110 H ${(cx - 56).toFixed(1)}`}
                      className={slot1?.enabled ? 'ctrl-wire-active' : ''}
                      stroke={slot1?.enabled ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />
                    <path
                      d={`M 4 186 H ${leftBend.toFixed(1)} L ${(cx - 36).toFixed(1)} 152`}
                      className={data.isolation.tlsSniRecoveryEnabled ? 'ctrl-wire-active' : ''}
                      stroke={data.isolation.tlsSniRecoveryEnabled ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />

                    <path
                      d={`M ${(tw - 4).toFixed(1)} 34 H ${rightBend.toFixed(1)} L ${(cx + 36).toFixed(1)} 68`}
                      className={slot2?.enabled ? 'ctrl-wire-active' : ''}
                      stroke={slot2?.enabled ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />
                    <path
                      d={`M ${(tw - 4).toFixed(1)} 110 H ${(cx + 56).toFixed(1)}`}
                      className={slot3?.enabled ? 'ctrl-wire-active' : ''}
                      stroke={slot3?.enabled ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />
                    <path
                      d={`M ${(tw - 4).toFixed(1)} 186 H ${rightBend.toFixed(1)} L ${(cx + 36).toFixed(1)} 152`}
                      className={data.isolation.globalKillSwitch ? 'ctrl-wire-active' : ''}
                      stroke={data.isolation.globalKillSwitch ? undefined : 'var(--divider)'}
                      strokeWidth="1.5"
                      fill="none"
                    />

                    <circle cx={cx} cy="110" r="56" fill="var(--bg-subtle)" />
                    <circle cx={cx} cy="110" r="46" stroke="var(--accent-indigo)" strokeOpacity="0.22" strokeWidth="1.5" strokeDasharray="4 4" fill="var(--bg-card)" />
                    <path
                      d={`M ${cx} 74 L ${cx + 28} 90 V 130 L ${cx} 146 L ${cx - 28} 130 V 90 Z`}
                      fill="var(--bg-subtle)"
                      stroke="var(--accent-indigo)"
                      strokeWidth="1.8"
                      strokeLinejoin="round"
                    />
                    <circle cx={cx} cy="110" r="14" fill="var(--accent-indigo)" fillOpacity="0.14" />
                    <circle cx={cx} cy="110" r="5.5" fill="var(--accent-indigo)" />
                  </svg>
                );
              })()}

              <div style={{ textAlign: 'center', marginTop: -12 }}>
                <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-primary)' }}>
                  {t('overview.controls.physicalExitLabel', { nic: nicShort })}
                </div>
                <div className="num" style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                  {data.lockedNic?.iPv4Address ? maskIp(data.lockedNic.iPv4Address, privacyMode) : t('overview.controls.directHardwareNic')}
                </div>
              </div>
            </div>

            <div className="ctrl-col">
              {slot2 ? renderControlNode(
                slot2.name,
                `:${slot2.localPort}`,
                slot2.enabled,
                t('overview.controls.seatOn'),
                t('overview.controls.seatOff'),
                () => onSelectSeat(slot2.id),
                () => handleToggleSeat(slot2),
                selectedSeatId === slot2.id
              ) : <div style={{ minHeight: 58 }} />}
              {slot3 ? renderControlNode(
                slot3.name,
                `:${slot3.localPort}`,
                slot3.enabled,
                t('overview.controls.seatOn'),
                t('overview.controls.seatOff'),
                () => onSelectSeat(slot3.id),
                () => handleToggleSeat(slot3),
                selectedSeatId === slot3.id
              ) : <div style={{ minHeight: 58 }} />}
              {renderControlNode(
                t('overview.controls.killSwitchTitle'),
                data.isolation.globalKillSwitch ? t('overview.controls.killSwitchSubOn') : t('overview.controls.killSwitchSubOff'),
                data.isolation.globalKillSwitch,
                t('overview.controls.killSwitchActionOn'),
                t('overview.controls.killSwitchActionOff'),
                null,
                () => handleToggleIsolation('globalKillSwitch', t('overview.controls.isolationKillSwitchLabel')),
                false
              )}
            </div>
          </div>
        </div>
      </div>

      {/* 下半区：AI 应用席位卡片（默认展开全部支持应用，支持一键收起至常用席位） */}
      {(() => {
        const coreIds = new Set(['claude', 'chatgpt', 'agy', 'antigravity', 'cursor']);
        const unhiddenSeats = data.seats.filter(s => !s.isHidden || s.enabled || s.id === selectedSeatId);
        const compactSeats = unhiddenSeats.filter(
          s => coreIds.has(s.id) || s.enabled || s.isPinned || s.id === selectedSeatId
        );
        const visibleSeats = showAllSeats ? unhiddenSeats : compactSeats;
        const collapsibleCount = unhiddenSeats.length - compactSeats.length;

        return (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, flexWrap: 'wrap', padding: '0 2px' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
                  {tp('overview.seats.sectionHeading', data.seats.length)}
                </span>
                <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                  {seatSortMode === 'frequency' ? t('overview.seats.sortFrequencyHint') : t('overview.seats.sortManualHint')}
                </span>
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                <SegmentedTabs<'frequency' | 'manual'>
                  value={seatSortMode}
                  onChange={m => void handleChangeSeatSortMode(m)}
                  items={[
                    { value: 'frequency', label: t('overview.seats.sortFrequencyTab') },
                    { value: 'manual', label: t('overview.seats.sortManualTab') }
                  ]}
                />
                {collapsibleCount > 0 && (
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    style={{ height: 28, fontSize: 11.5 }}
                    onClick={() => setShowAllSeats(v => !v)}
                  >
                    {showAllSeats ? t('overview.seats.collapseBtn') : t('overview.seats.expandAllBtn', { total: unhiddenSeats.length, extra: collapsibleCount })}
                  </button>
                )}
              </div>
            </div>
            <div className="seat-gauges-grid">
              {visibleSeats.map(seat => {
          const bound = data.nodes.find(n => n.id === seat.boundNodeId);
          const boundNodeLabel = bound ? translateNodeName(bound.name) : t('overview.seats.unboundNode');
          const isSelected = seat.id === selectedSeatId;
          const isOffline = seat.enabled && bound?.status === 'offline';

          let progress = 0.16;
          let ringColor = '#CBD3E6';
          let centerText = t('overview.seats.ringStandby');

          if (seat.enabled) {
            if (isOffline) {
              progress = 0.24;
              ringColor = '#F27973';
              centerText = t('overview.seats.ringTimeout');
            } else if (bound?.latencyMs) {
              const ms = bound.latencyMs;
              if (ms >= 1500) {
                progress = 0.36;
                ringColor = '#F59E0B';
              } else {
                progress = Math.max(0.45, Math.min(0.92, 1 - ms / 1600));
                ringColor = '#4A56E2';
              }
              centerText = ms >= 1000 ? `${(ms / 1000).toFixed(1)}s` : `${ms}ms`;
            } else {
              progress = 0.68;
              ringColor = '#4A56E2';
              centerText = t('overview.seats.ringOnline');
            }
          }

          const radius = 37;
          const circumference = 2 * Math.PI * radius;
          const dashOffset = circumference * (1 - progress);
          const isDragging = draggingSeatId === seat.id;
          const isDragOver = dragOverSeatId === seat.id && draggingSeatId !== seat.id;

          return (
            <button
              key={seat.id}
              type="button"
              draggable
              className={`seat-gauge-card ${isSelected ? 'selected' : ''} ${isDragging ? 'dragging' : ''} ${isDragOver ? 'drag-over' : ''}`}
              onClick={() => onSelectSeat(seat.id)}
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
              onDragLeave={e => {
                if (e.currentTarget.contains(e.relatedTarget as Node | null)) return;
                if (dragOverSeatId === seat.id) setDragOverSeatId(null);
              }}
              onDrop={e => {
                e.preventDefault();
                const transferred = e.dataTransfer?.getData('text/plain') || undefined;
                void handleDropSeatCard(seat.id, transferred);
              }}
              onDragEnd={() => {
                draggingSeatRef.current = null;
                setDraggingSeatId(null);
                setDragOverSeatId(null);
              }}
            >
              <span
                className="seat-drag-grip"
                title={seat.isPinned ? t('overview.seats.dragPinnedTooltip') : t('overview.seats.dragTooltip')}
                aria-hidden="true"
              >
                <svg width="11" height="11" viewBox="0 0 12 12" fill="currentColor">
                  <circle cx="3.5" cy="2.5" r="1.1" />
                  <circle cx="8.5" cy="2.5" r="1.1" />
                  <circle cx="3.5" cy="6" r="1.1" />
                  <circle cx="8.5" cy="6" r="1.1" />
                  <circle cx="3.5" cy="9.5" r="1.1" />
                  <circle cx="8.5" cy="9.5" r="1.1" />
                </svg>
              </span>
              <div style={{ color: 'var(--text-primary)', display: 'inline-flex', alignItems: 'center', justifyContent: 'center', height: 24 }}>
                <SeatBrandIcon seatId={seat.id} size={22} />
              </div>
              <div style={{ fontSize: 13.5, fontWeight: 600, color: 'var(--text-primary)', marginTop: 8 }}>
                {seat.name}
              </div>

              <div className="gauge-ring-wrap">
                <svg width="92" height="92" viewBox="0 0 92 92" style={{ position: 'absolute', inset: 0 }} aria-hidden="true">
                  <circle cx="46" cy="46" r="40" fill="var(--bg-subtle)" />
                  <circle cx="46" cy="46" r={radius} fill="none" stroke="var(--ring-track)" strokeWidth="3.5" />
                  <circle
                    cx="46"
                    cy="46"
                    r={radius}
                    fill="none"
                    stroke={ringColor}
                    strokeWidth="3.5"
                    strokeLinecap="round"
                    strokeDasharray={circumference}
                    strokeDashoffset={dashOffset}
                    transform="rotate(-90 46 46)"
                    style={{ transition: 'stroke-dashoffset 0.38s cubic-bezier(0.22, 1, 0.36, 1), stroke 0.25s ease' }}
                  />
                </svg>
                <span className="gauge-center-label num">{centerText}</span>
              </div>

              <div
                className="num"
                title={`:${seat.localPort} · ${boundNodeLabel}`}
                style={{
                  fontSize: 11,
                  color: 'var(--text-muted)',
                  maxWidth: '100%',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  whiteSpace: 'nowrap'
                }}
              >
                :{seat.localPort} · {boundNodeLabel}
              </div>
            </button>
          );
        })}
            </div>
          </div>
        );
      })()}
    </div>
  );
};
