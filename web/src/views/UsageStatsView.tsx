import React, { useMemo, useState, useEffect, useCallback, useRef } from 'react';
import {
  AgentQuotaCardDto,
  ConversationAuditReport,
  ModelPricingRule,
  QuotaBudgetSettings,
  SeatQuotaRule,
  UsageDashboardResponse,
  api,
  formatBytes,
  formatCompactTokens,
  formatRate
} from '../api';
import { CustomSelect } from '../components/CustomSelect';
import { ClockRangeIcon, CpuModelIcon, PlusIcon, RefreshSpinIcon } from '../components/Icons';
import { SegmentedTabs } from '../components/SegmentedTabs';
import { useI18n } from '../i18n';
import { maskIp } from '../privacy';

interface Props {
  privacyMode?: boolean;
  onToast: (msg: string) => void;
}

type MetricKey = 'cost' | 'requests' | 'tokens' | 'cacheRate';
type SubTab = 'logs' | 'workspaces' | 'models' | 'appsProxy' | 'pricing';

export const UsageStatsView: React.FC<Props> = React.memo(({ privacyMode = false, onToast }) => {
  const {
    t,
    tp,
    locale,
    formatTime,
    formatDateTime,
    translateBackend,
    translateNodeName
  } = useI18n();

  const urlRange = new URLSearchParams(window.location.search).get('range');
  const [range, setRange] = useState<string>(
    urlRange && ['today', '24h', '7d', '30d', 'all'].includes(urlRange) ? urlRange : 'today'
  );
  const [appFilter, setAppFilter] = useState<string>('all');
  const [modelFilter, setModelFilter] = useState<string>('all');
  const [page, setPage] = useState<number>(1);
  const [pageSize, setPageSize] = useState<number>(20);
  const [activeMetric, setActiveMetric] = useState<MetricKey>('cacheRate');
  const [subTab, setSubTab] = useState<SubTab>('logs');
  const [data, setData] = useState<UsageDashboardResponse | null>(null);
  const [loadingInitial, setLoadingInitial] = useState(true);
  const [loadError, setLoadError] = useState<{ raw?: string } | null>(null);
  const [pricings, setPricings] = useState<ModelPricingRule[]>([]);
  const [syncing, setSyncing] = useState(false);
  const [autoSync, setAutoSync] = useState(true);
  const inFlightRef = useRef(false);

  const [pricingDraft, setPricingDraft] = useState<Omit<ModelPricingRule, 'isCustom'> | null>(null);
  const [auditReport, setAuditReport] = useState<ConversationAuditReport | null>(null);
  const [loadingAuditId, setLoadingAuditId] = useState<string | null>(null);
  const [showAllAgents, setShowAllAgents] = useState(false);
  const [quotaModalOpen, setQuotaModalOpen] = useState(false);
  const [quotaDraft, setQuotaDraft] = useState<QuotaBudgetSettings>({
    dailyBudgetUsd: 0,
    monthlyBudgetUsd: 0,
    warnPercent: 65,
    criticalPercent: 85,
    enableClaudeOAuthQuota: false,
    enableCopilotQuota: false,
    enableCursorQuota: false,
    claudeOAuthPollMinutes: 5,
    seatRules: {}
  });
  const [savingQuota, setSavingQuota] = useState(false);
  const [refreshingLiveQuota, setRefreshingLiveQuota] = useState(false);

  const rangeOptions = useMemo(() => [
    { value: 'today', label: t('usageSettings.usage.range.today') },
    { value: '24h', label: t('usageSettings.usage.range.last24h') },
    { value: '7d', label: t('usageSettings.usage.range.last7d') },
    { value: '30d', label: t('usageSettings.usage.range.last30d') },
    { value: 'all', label: t('usageSettings.usage.range.all') }
  ], [t]);

  const pageSizeOptions = useMemo(() => [
    { value: '20', label: t('usageSettings.usage.logsTable.pageSizeOption', { count: 20 }) },
    { value: '50', label: t('usageSettings.usage.logsTable.pageSizeOption', { count: 50 }) }
  ], [t]);

  async function openQuotaModal() {
    try {
      const cfg = await api.getQuotaSettings();
      setQuotaDraft({
        dailyBudgetUsd: cfg.dailyBudgetUsd ?? 0,
        monthlyBudgetUsd: cfg.monthlyBudgetUsd ?? 0,
        warnPercent: cfg.warnPercent ?? 65,
        criticalPercent: cfg.criticalPercent ?? 85,
        enableClaudeOAuthQuota: Boolean(cfg.enableClaudeOAuthQuota),
        enableCopilotQuota: Boolean(cfg.enableCopilotQuota),
        enableCursorQuota: Boolean(cfg.enableCursorQuota),
        claudeOAuthPollMinutes: cfg.claudeOAuthPollMinutes ?? 5,
        seatRules: cfg.seatRules ?? {}
      });
    } catch {
      // 使用当前默认草稿
    }
    setQuotaModalOpen(true);
  }

  async function handleSaveQuotaSettings(e: React.FormEvent) {
    e.preventDefault();
    if (savingQuota) return;
    setSavingQuota(true);
    try {
      await api.updateQuotaSettings(quotaDraft);
      setQuotaModalOpen(false);
      await loadAll(page);
      onToast(t('usageSettings.usage.toasts.quotaUpdated'));
    } catch (err) {
      onToast(
        err instanceof Error
          ? translateBackend(err.message)
          : t('usageSettings.usage.toasts.saveQuotaFailed')
      );
    } finally {
      setSavingQuota(false);
    }
  }

  async function handleRefreshLiveQuotas() {
    if (refreshingLiveQuota) return;
    setRefreshingLiveQuota(true);
    try {
      const updatedQuota = await api.refreshLiveQuotas();
      setData(prev => (prev ? { ...prev, quota: updatedQuota } : prev));
      onToast(t('usageSettings.usage.toasts.liveQuotaRefreshed'));
    } catch (err) {
      onToast(
        err instanceof Error
          ? translateBackend(err.message)
          : t('usageSettings.usage.toasts.refreshLiveQuotaFailed')
      );
    } finally {
      setRefreshingLiveQuota(false);
    }
  }

  async function openConversationAudit(conversationId: string) {
    setLoadingAuditId(conversationId);
    try {
      const report = await api.getConversationAudit(conversationId);
      setAuditReport(report);
    } catch (err) {
      onToast(
        err instanceof Error
          ? translateBackend(err.message)
          : t('usageSettings.usage.toasts.loadAuditFailed')
      );
    } finally {
      setLoadingAuditId(null);
    }
  }

  const loadSeqRef = useRef(0);

  const loadAll = useCallback(async (targetPage: number, silent = false) => {
    // 后台静默轮询若已有请求在途则跳过；用户主动切换筛选/翻页永不丢弃，并用序号防旧响应覆盖
    if (silent && inFlightRef.current) return;
    const seq = ++loadSeqRef.current;
    inFlightRef.current = true;
    try {
      const [dash, rules] = await Promise.all([
        api.getStatsDashboard({ range, appFilter, modelFilter, page: targetPage, pageSize }),
        api.getPricings()
      ]);
      if (seq !== loadSeqRef.current) return;
      setData(dash);
      setPricings(rules);
      setLoadError(null);
    } catch (err) {
      if (seq === loadSeqRef.current && !silent) {
        setLoadError({ raw: err instanceof Error ? err.message : undefined });
      }
    } finally {
      if (seq === loadSeqRef.current) {
        inFlightRef.current = false;
        setLoadingInitial(false);
      }
    }
  }, [range, appFilter, modelFilter, pageSize]);

  useEffect(() => {
    const onEsc = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      if (auditReport) setAuditReport(null);
      else if (pricingDraft) setPricingDraft(null);
      else if (quotaModalOpen) setQuotaModalOpen(false);
    };
    window.addEventListener('keydown', onEsc);
    return () => window.removeEventListener('keydown', onEsc);
  }, [auditReport, pricingDraft, quotaModalOpen]);

  useEffect(() => {
    void loadAll(page);
  }, [range, appFilter, modelFilter, pageSize, page, loadAll]);

  // 用量统计每 5 秒自动无感同步，新增对话无需手动点击刷新即可实时呈现；页面隐藏或正在编辑定价时暂停
  useEffect(() => {
    if (!autoSync) return;
    const timer = window.setInterval(() => {
      if (!document.hidden && !pricingDraft && !syncing) {
        void loadAll(page, true);
      }
    }, 5000);
    return () => window.clearInterval(timer);
  }, [autoSync, pricingDraft, syncing, page, loadAll]);

  async function handleSyncNow() {
    setSyncing(true);
    try {
      const res = await api.syncStatsNow();
      await loadAll(1);
      setPage(1);
      onToast(
        t('usageSettings.usage.toasts.syncCompleted', {
          files: tp('usageSettings.usage.plural.sessionFiles', res.scannedFiles),
          entries: tp('usageSettings.usage.plural.callEntries', res.parsedEntries),
          ms: res.elapsedMs
        })
      );
    } finally {
      setSyncing(false);
    }
  }

  async function handleSavePricing(e: React.FormEvent) {
    e.preventDefault();
    if (!pricingDraft) return;
    await api.upsertPricing(pricingDraft);
    setPricingDraft(null);
    await loadAll(page);
    onToast(t('usageSettings.usage.toasts.pricingUpdated', { pattern: pricingDraft.pattern }));
  }

  const appSegItems = useMemo(() => {
    return [
      { value: 'all', label: t('usageSettings.usage.filters.allApps') },
      ...(data?.appChips ?? []).map(c => ({ value: c.name, label: c.name, count: c.count }))
    ];
  }, [data?.appChips, t]);

  const modelOptions = useMemo(() => {
    return [
      { value: 'all', label: t('usageSettings.usage.filters.allModels', { count: data?.availableModels.length ?? 0 }) },
      ...(data?.availableModels ?? []).map(m => ({ value: m, label: m }))
    ];
  }, [data?.availableModels, t]);

  const timeline = data?.timeline ?? [];
  const metricValues = timeline.map(pt => {
    if (activeMetric === 'cost') return pt.costUsd;
    if (activeMetric === 'requests') return pt.requests;
    if (activeMetric === 'tokens') return pt.totalTokens;
    return pt.cacheHitRate;
  });
  const maxVal = activeMetric === 'cacheRate' ? 100 : Math.max(1, ...metricValues);
  const totalPages = data ? Math.max(1, Math.ceil(data.totalLogsCount / data.pageSize)) : 1;

  const metricLabel = {
    cost: t('usageSettings.usage.chart.metricCost'),
    requests: t('usageSettings.usage.chart.metricRequests'),
    tokens: t('usageSettings.usage.chart.metricTokens'),
    cacheRate: t('usageSettings.usage.chart.metricCacheRate')
  }[activeMetric];

  const syncTimeStr = data?.lastSyncedAt
    ? formatTime(data.lastSyncedAt)
    : t('usageSettings.usage.kpi.waitingSync');

  const loadErrorMessage = loadError
    ? (loadError.raw ? translateBackend(loadError.raw) : t('usageSettings.usage.errors.loadDashboardFailed'))
    : null;

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 18 }}>
      {/* 无框筛选条（接入定制下拉与滑动分段选择器） */}
      <div className="surface-card" style={{ padding: '14px 18px', display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <CustomSelect
              variant="light"
              value={range}
              options={rangeOptions}
              prefixIcon={<ClockRangeIcon size={13} />}
              onChange={v => { setPage(1); setRange(v); }}
              style={{ width: 146 }}
              ariaLabel={t('usageSettings.usage.filters.rangeAria')}
            />

            <SegmentedTabs
              value={appFilter}
              items={appSegItems}
              onChange={v => { setPage(1); setAppFilter(v); }}
            />
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
            <CustomSelect
              variant="light"
              value={modelFilter}
              options={modelOptions}
              prefixIcon={<CpuModelIcon size={13} />}
              minMenuWidth={256}
              onChange={v => { setPage(1); setModelFilter(v); }}
              style={{ width: 186 }}
              ariaLabel={t('usageSettings.usage.filters.modelAria')}
            />
            <button
              type="button"
              className={`btn-pill btn-sm ${autoSync ? 'btn-soft' : 'btn-soft'}`}
              style={{
                border: autoSync ? '1px solid rgba(16, 185, 129, 0.28)' : '1px solid transparent',
                color: autoSync ? 'var(--accent-emerald-text)' : 'var(--text-muted)'
              }}
              title={t('usageSettings.usage.filters.autoSyncTitle')}
              onClick={() => setAutoSync(v => !v)}
            >
              <span className={`live-sync-dot ${autoSync ? 'on' : ''}`} />
              <span>{autoSync ? t('usageSettings.usage.filters.autoSyncOn') : t('usageSettings.usage.filters.autoSyncPaused')}</span>
            </button>
            <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleSyncNow} disabled={syncing}>
              <RefreshSpinIcon size={13} spinning={syncing} />
              <span>{syncing ? t('usageSettings.usage.filters.syncing') : t('usageSettings.usage.filters.syncNow')}</span>
            </button>
          </div>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', fontSize: 11.5, color: 'var(--text-muted)', flexWrap: 'wrap', gap: 8 }}>
          <span>
            {t('usageSettings.usage.filters.sourcePrefix')}
            <span className="mono">.claude / .codex / .gemini</span>
            {t('usageSettings.usage.filters.sourceSuffix')}
          </span>
          <span className="num">
            {t('usageSettings.usage.filters.liveRate', {
              tx: formatRate(data?.totalProxyTxBytesPerSec ?? 0),
              rx: formatRate(data?.totalProxyRxBytesPerSec ?? 0)
            })}
            <span style={{ margin: '0 8px', opacity: 0.45 }}>|</span>
            {t('usageSettings.usage.filters.cumulativeTraffic', {
              tx: formatBytes(data?.totalProxyTxBytes ?? 0),
              rx: formatBytes(data?.totalProxyRxBytes ?? 0)
            })}
          </span>
        </div>
      </div>

      {/* 加载异常或当天无数据快捷引导条 */}
      {loadErrorMessage && (
        <div
          className="surface-card"
          style={{
            padding: '10px 16px',
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: 12,
            border: '1px solid rgba(242, 121, 115, 0.38)'
          }}
        >
          <span style={{ fontSize: 12, color: 'var(--accent-coral-text)' }}>
            {t('usageSettings.usage.errors.loadFailedBanner', { error: loadErrorMessage })}
          </span>
          <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => void loadAll(page)}>
            {t('usageSettings.usage.errors.reloadBtn')}
          </button>
        </div>
      )}

      {!loadingInitial && !loadErrorMessage && range === 'today' && data && data.totalRequests === 0 && (data.activeDaysLastYear ?? 0) > 0 && (
        <div
          className="surface-card"
          style={{
            padding: '10px 16px',
            display: 'flex',
            justifyContent: 'space-between',
            alignItems: 'center',
            gap: 10,
            flexWrap: 'wrap'
          }}
        >
          <span style={{ fontSize: 12, color: 'var(--text-secondary)' }}>
            {t('usageSettings.usage.emptyToday.banner', {
              days: tp('usageSettings.usage.plural.activeDays', data.activeDaysLastYear ?? 0)
            })}
          </span>
          <div style={{ display: 'flex', gap: 6 }}>
            <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => { setPage(1); setRange('7d'); }}>
              {t('usageSettings.usage.emptyToday.view7d')}
            </button>
            <button type="button" className="btn-pill btn-indigo btn-sm" onClick={() => { setPage(1); setRange('all'); }}>
              {t('usageSettings.usage.emptyToday.viewAll')}
            </button>
          </div>
        </div>
      )}

      {/* 四大指标联动柱图 */}
      <div className="surface-card">
        <div className="kpi-strip">
          <button type="button" className={`kpi-strip-btn ${activeMetric === 'cost' ? 'active' : ''}`} onClick={() => setActiveMetric('cost')}>
            <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', marginBottom: 4 }}>{t('usageSettings.usage.kpi.costTitle')}</div>
            <div className="num" style={{ fontSize: 23, fontWeight: 700, letterSpacing: '-0.02em' }}>
              {loadingInitial ? '—' : `$${(data?.totalCostUsd ?? 0).toFixed(2)}`}
            </div>
            <div className="num" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 3 }}>
              {loadingInitial
                ? t('usageSettings.usage.kpi.scanningLogs')
                : (data && data.unpricedRequests > 0
                    ? tp('usageSettings.usage.plural.unpricedRequests', data.unpricedRequests)
                    : t('usageSettings.usage.kpi.allPriced'))}
            </div>
          </button>

          <button type="button" className={`kpi-strip-btn ${activeMetric === 'requests' ? 'active' : ''}`} onClick={() => setActiveMetric('requests')}>
            <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', marginBottom: 4 }}>{t('usageSettings.usage.kpi.requestsTitle')}</div>
            <div className="num" style={{ fontSize: 23, fontWeight: 700, letterSpacing: '-0.02em' }}>
              {loadingInitial ? '—' : (data?.totalRequests ?? 0).toLocaleString(locale)}
            </div>
            <div className="num" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 3 }}>
              {loadingInitial
                ? t('usageSettings.usage.kpi.waitingSyncEllipsis')
                : t('usageSettings.usage.kpi.proxyAndFiles', {
                    conns: tp('usageSettings.usage.plural.proxyConnections', data?.totalProxyConnections ?? 0),
                    files: tp('usageSettings.usage.plural.scannedFiles', data?.scannedFilesCount ?? 0)
                  })}
            </div>
          </button>

          <button type="button" className={`kpi-strip-btn ${activeMetric === 'tokens' ? 'active' : ''}`} onClick={() => setActiveMetric('tokens')}>
            <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', marginBottom: 4 }}>{t('usageSettings.usage.kpi.tokensTitle')}</div>
            <div className="num" style={{ fontSize: 23, fontWeight: 700, letterSpacing: '-0.02em' }}>
              {loadingInitial ? '—' : formatCompactTokens(data?.totalTokens ?? 0)}
            </div>
            <div className="num" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 3 }}>
              {t('usageSettings.usage.kpi.tokensBreakdown', {
                input: formatCompactTokens(data?.effectiveInputTokens ?? 0),
                output: formatCompactTokens(data?.outputTokens ?? 0),
                cache: formatCompactTokens(data?.cacheReadTokens ?? 0)
              })}
            </div>
          </button>

          <button type="button" className={`kpi-strip-btn ${activeMetric === 'cacheRate' ? 'active' : ''}`} onClick={() => setActiveMetric('cacheRate')}>
            <div style={{ fontSize: 11.5, color: 'var(--text-secondary)', marginBottom: 4 }}>{t('usageSettings.usage.kpi.cacheTitle')}</div>
            <div className="num" style={{ fontSize: 23, fontWeight: 700, letterSpacing: '-0.02em', color: 'var(--accent-indigo)' }}>
              {loadingInitial ? '—' : `${(data?.cacheHitRate ?? 0).toFixed(1)}%`}
              {!loadingInitial && (
                <span style={{ fontSize: 13, fontWeight: 600, color: 'var(--accent-emerald-text)', marginLeft: 8 }}>
                  {t('usageSettings.usage.kpi.savedUsd', { amount: (data?.totalCacheSavedUsd ?? 0).toFixed(2) })}
                </span>
              )}
            </div>
            <div className="num" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 3 }}>
              {t('usageSettings.usage.kpi.lastSynced', { time: syncTimeStr, ms: data?.syncElapsedMs ?? 0 })}
            </div>
          </button>
        </div>

        <div className="soft-divider" />

        {/* 自适应 AI 额度窗口与预算护栏舱（全局护栏 + 动态多活跃 Agent 矩阵） */}
        {data?.quota && (
          <>
            <div style={{ padding: '14px 18px 16px' }}>
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 10, gap: 10, flexWrap: 'wrap' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <span className="card-title-sm">{t('usageSettings.usage.quota.title')}</span>
                  <span className={`pill-tag pill-tag--xs ${data.quota.headlineTone === 'critical' ? 'tag-coral' : (data.quota.headlineTone === 'warn' ? 'tag-amber' : 'tag-emerald')}`}>
                    {translateBackend(data.quota.headlineStatus)}
                  </span>
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  {(data.quota.activeAgents?.length ?? 0) > 5 && (
                    <button
                      type="button"
                      className="btn-pill btn-soft btn-sm btn-tbl"
                      onClick={() => setShowAllAgents(v => !v)}
                    >
                      {showAllAgents
                        ? t('usageSettings.usage.quota.collapseSeats')
                        : t('usageSettings.usage.quota.expandAllSeats', { count: data.quota.activeAgents.length })}
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm btn-tbl"
                    disabled={refreshingLiveQuota}
                    onClick={() => void handleRefreshLiveQuotas()}
                    title={t('usageSettings.usage.quota.refreshLiveTitle')}
                  >
                    {refreshingLiveQuota ? t('usageSettings.usage.quota.refreshing') : t('usageSettings.usage.quota.refreshLive')}
                  </button>
                  <button type="button" className="btn-pill btn-soft btn-sm btn-tbl" onClick={openQuotaModal}>
                    {t('usageSettings.usage.quota.rulesAndBudget')}
                  </button>
                </div>
              </div>

              <div className="quota-deck-grid">
                {/* 卡 1：未设美元预算时显示「全席位总用量」（订阅优先零美元噪音）；设了预算才切为「全局预算护栏」 */}
                {data.quota.dailyBudgetUsd > 0 || data.quota.monthlyBudgetUsd > 0 ? (
                  <div className="quota-card">
                    <div className="quota-card-head">
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                        <span className="quota-card-title">{t('usageSettings.usage.quota.globalBudgetTitle')}</span>
                        <span
                          className={`pill-tag pill-tag--xs ${
                            (data.quota.dailyUsedPercent ?? 0) >= data.quota.criticalPercent
                              ? 'tag-coral'
                              : ((data.quota.dailyUsedPercent ?? 0) >= data.quota.warnPercent ? 'tag-amber' : 'tag-emerald')
                          }`}
                        >
                          {t('usageSettings.usage.quota.enabledTag')}
                        </span>
                      </div>
                      <span className="num" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                        {t('usageSettings.usage.quota.burnRate', { rate: data.quota.burnRateUsdPerHour.toFixed(2) })}
                      </span>
                    </div>

                    <div className="quota-win-row">
                      <div className="quota-win-top">
                        <span className="quota-win-lbl">{t('usageSettings.usage.quota.todaySpent')}</span>
                        <span className="quota-win-val num">
                          ${data.quota.dailySpentUsd.toFixed(2)}
                          {data.quota.dailyBudgetUsd > 0 ? ` / $${data.quota.dailyBudgetUsd.toFixed(0)} (${data.quota.dailyUsedPercent ?? 0}%)` : ''}
                        </span>
                      </div>
                      {data.quota.dailyBudgetUsd > 0 && (
                        <div className="meter-track">
                          <div
                            className={`meter-fill tone-${
                              (data.quota.dailyUsedPercent ?? 0) >= data.quota.criticalPercent
                                ? 'critical'
                                : ((data.quota.dailyUsedPercent ?? 0) >= data.quota.warnPercent ? 'warn' : 'ok')
                            }`}
                            style={{ width: `${Math.max(4, data.quota.dailyUsedPercent ?? 0)}%` }}
                          />
                        </div>
                      )}
                    </div>

                    <div className="quota-win-row">
                      <div className="quota-win-top">
                        <span className="quota-win-lbl">{t('usageSettings.usage.quota.monthlySpent')}</span>
                        <span className="quota-win-val num">
                          ${data.quota.monthlySpentUsd.toFixed(2)}
                          {data.quota.monthlyBudgetUsd > 0 ? ` / $${data.quota.monthlyBudgetUsd.toFixed(0)} (${data.quota.monthlyUsedPercent ?? 0}%)` : ''}
                        </span>
                      </div>
                      {data.quota.monthlyBudgetUsd > 0 && (
                        <div className="meter-track">
                          <div
                            className={`meter-fill tone-${
                              (data.quota.monthlyUsedPercent ?? 0) >= data.quota.criticalPercent
                                ? 'critical'
                                : ((data.quota.monthlyUsedPercent ?? 0) >= data.quota.warnPercent ? 'warn' : 'indigo')
                            }`}
                            style={{ width: `${Math.max(4, data.quota.monthlyUsedPercent ?? 0)}%` }}
                          />
                        </div>
                      )}
                    </div>

                    <div className="quota-card-foot num">
                      <span>{t('usageSettings.usage.quota.cacheNetSaved', { amount: data.quota.todayCacheSavedUsd.toFixed(2) })}</span>
                      <span style={{ color: 'var(--accent-emerald-text)', fontWeight: 600 }}>
                        {t('usageSettings.usage.quota.savedPct', { percent: data.quota.cacheSavingsRatioPercent })}
                      </span>
                    </div>
                  </div>
                ) : (
                  <div className="quota-card">
                    <div className="quota-card-head">
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                        <span className="quota-card-title">{t('usageSettings.usage.quota.allSeatsUsageTitle')}</span>
                        <span className="pill-tag pill-tag--xs tag-indigo">{t('usageSettings.usage.quota.subscriptionModeTag')}</span>
                      </div>
                      <span className="num" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                        {t('usageSettings.usage.quota.todayRequests', {
                          requests: tp('usageSettings.usage.plural.requestsCount', data.quota.todayTotalRequests ?? data.totalRequests)
                        })}
                      </span>
                    </div>

                    <div style={{ display: 'flex', flexDirection: 'column', gap: 7 }}>
                      <div className="quota-win-row quota-win-row--stat">
                        <div className="quota-win-top">
                          <span className="quota-win-lbl">{t('usageSettings.usage.quota.todayTotal')}</span>
                          <span className="quota-win-val num">
                            {t('usageSettings.usage.quota.tokensValue', { tokens: formatCompactTokens(data.quota.todayTotalTokens ?? data.totalTokens) })}
                          </span>
                        </div>
                      </div>
                      <div className="quota-win-row quota-win-row--stat">
                        <div className="quota-win-top">
                          <span className="quota-win-lbl">{t('usageSettings.usage.quota.weekTotal')}</span>
                          <span className="quota-win-val num">
                            {t('usageSettings.usage.quota.tokensValue', { tokens: formatCompactTokens(data.quota.weekTotalTokens ?? data.totalTokens) })}
                            <span style={{ fontWeight: 400, color: 'var(--text-muted)', marginLeft: 5, fontSize: 10.5 }}>
                              · {tp('usageSettings.usage.plural.requestsCount', data.quota.weekTotalRequests ?? data.totalRequests)}
                            </span>
                          </span>
                        </div>
                      </div>
                    </div>

                    <div className="quota-card-foot num">
                      <span>{tp('usageSettings.usage.plural.activeSeats', data.quota.activeAgents?.length ?? 0)}</span>
                      <span style={{ color: 'var(--accent-emerald-text)', fontWeight: 600 }}>
                        {t('usageSettings.usage.quota.cacheHitFoot', { percent: (data.quota.todayCacheHitRate ?? data.cacheHitRate).toFixed(1) })}
                      </span>
                    </div>
                  </div>
                )}

                {/* 卡 2..N：按实际活跃席位动态渲染（订阅纯用量优先 + 512K 上下文微瓶 + 官方/CLI/OAuth 实时进度） */}
                {(showAllAgents ? data.quota.activeAgents : data.quota.activeAgents.slice(0, 5)).map((agent: AgentQuotaCardDto) => {
                  const translatedPlanBadge = agent.planBadge ? translateBackend(agent.planBadge) : '';
                  const sourceTag = agent.sourceKind === 'external_cli'
                    ? { text: translatedPlanBadge || t('usageSettings.usage.quota.sourceCliLive'), cls: 'tag-emerald' }
                    : agent.sourceKind === 'oauth_api'
                      ? { text: translatedPlanBadge || t('usageSettings.usage.quota.sourceOAuthLive'), cls: 'tag-emerald' }
                      : agent.sourceKind === 'native_log'
                        ? { text: translatedPlanBadge || t('usageSettings.usage.quota.sourceNative'), cls: 'tag-indigo' }
                        : { text: translatedPlanBadge || t('usageSettings.usage.quota.sourceLocal'), cls: 'tag-slate' };
                  const ctxTokens = agent.latestContextTokens ?? 0;
                  const ctxScale = ctxTokens > 512_000 ? 1_000_000 : 512_000;
                  const ctxScaleLabel = ctxScale === 1_000_000 ? '1M' : '512K';
                  const ctxPct = ctxTokens > 0 ? Math.min(100, Math.round((ctxTokens * 100) / ctxScale)) : 0;
                  const ctxTone = ctxPct >= 85 ? 'critical' : (ctxPct >= 65 ? 'warn' : 'ok');
                  const providerErrText = agent.providerError ? translateBackend(agent.providerError) : '';
                  return (
                    <div key={agent.seatId} className="quota-card">
                      <div className="quota-card-head">
                        <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                          <span
                            className={`live-sync-dot ${agent.isRunning ? 'on' : ''}`}
                            title={agent.isRunning ? t('usageSettings.usage.quota.runningTitle') : t('usageSettings.usage.quota.recentActiveTitle')}
                          />
                          <span className="quota-card-title cell-ellipsis" style={{ maxWidth: 112 }} title={agent.appName}>
                            {agent.appName}
                          </span>
                          <span className={`pill-tag pill-tag--xs ${sourceTag.cls} mono`}>{sourceTag.text}</span>
                        </div>
                        {agent.creditsBadge ? (
                          <span className="pill-tag pill-tag--xs tag-emerald num">{translateBackend(agent.creditsBadge)}</span>
                        ) : agent.showCostMode ? (
                          <span className="num" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                            {t('usageSettings.usage.quota.todayCost', { amount: agent.todayCostUsd.toFixed(2) })}
                          </span>
                        ) : (
                          <span className="num" style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                            {t('usageSettings.usage.quota.todayRequests', {
                              requests: tp('usageSettings.usage.plural.requestsCount', agent.todayRequests ?? 0)
                            })}
                          </span>
                        )}
                      </div>

                      <div style={{ display: 'flex', flexDirection: 'column', gap: 7 }}>
                        {agent.windows.map(win => {
                          const hasPct = win.usedPercent !== null && win.usedPercent !== undefined;
                          const barWidth = hasPct ? Math.max(win.usedPercent! > 0 ? 4 : 0, win.usedPercent!) : 0;
                          const winLabel = translateBackend(win.label);
                          const winUsed = translateBackend(win.usedDisplay);
                          const winSub = win.subDisplay ? translateBackend(win.subDisplay) : '';
                          return (
                            <div key={win.key} className={`quota-win-row ${hasPct ? '' : 'quota-win-row--stat'}`}>
                              <div className="quota-win-top">
                                <span className="quota-win-lbl">{winLabel}</span>
                                <span
                                  className="quota-win-val num"
                                  title={winSub ? `${winUsed} · ${winSub}` : winUsed}
                                  style={{
                                    color: win.tone === 'critical'
                                      ? 'var(--accent-coral-text)'
                                      : (win.tone === 'warn' ? 'var(--accent-amber-text)' : 'var(--text-primary)')
                                  }}
                                >
                                  {winUsed}
                                  {winSub ? (
                                    <span style={{ fontWeight: 400, color: 'var(--text-muted)', marginLeft: 5, fontSize: 10.5 }}>
                                      · {winSub}
                                    </span>
                                  ) : null}
                                </span>
                              </div>
                              {hasPct && (
                                <div className="meter-track">
                                  <div className={`meter-fill tone-${win.tone}`} style={{ width: `${barWidth}%` }} />
                                </div>
                              )}
                            </div>
                          );
                        })}
                        {ctxTokens > 0 && (
                          <div
                            className="ctx-vial-row num"
                            title={t('usageSettings.usage.quota.contextTooltip', {
                              used: formatCompactTokens(ctxTokens),
                              scale: ctxScaleLabel,
                              percent: ctxPct
                            })}
                          >
                            <span style={{ whiteSpace: 'nowrap' }}>{t('usageSettings.usage.quota.contextLabel')}</span>
                            <div className="ctx-vial-track">
                              <div className={`ctx-vial-fill tone-${ctxTone}`} style={{ width: `${Math.max(4, ctxPct)}%` }} />
                            </div>
                            <span style={{ whiteSpace: 'nowrap', fontWeight: 600, color: ctxTone === 'critical' ? 'var(--accent-coral-text)' : (ctxTone === 'warn' ? 'var(--accent-amber-text)' : 'var(--text-secondary)') }}>
                              {formatCompactTokens(ctxTokens)} / {ctxScaleLabel}
                            </span>
                          </div>
                        )}
                        {providerErrText && (
                          <div className="quota-provider-err" title={providerErrText}>
                            {providerErrText}
                          </div>
                        )}
                      </div>

                      <div className="quota-card-foot num">
                        {agent.showCostMode ? (
                          <span>
                            {t('usageSettings.usage.quota.todayTokensSaved', {
                              tokens: formatCompactTokens(agent.todayTokens),
                              saved: agent.todayCacheSavedUsd.toFixed(2)
                            })}
                          </span>
                        ) : (
                          <span>
                            {t('usageSettings.usage.quota.netInOut', {
                              input: formatCompactTokens(agent.todayEffectiveInputTokens ?? 0),
                              output: formatCompactTokens(agent.todayOutputTokens ?? 0)
                            })}
                            <span style={{ color: 'var(--accent-emerald-text)', marginLeft: 6 }}>
                              {t('usageSettings.usage.quota.cacheRateShort', { percent: (agent.todayCacheHitRate ?? 0).toFixed(1) })}
                            </span>
                          </span>
                        )}
                        <button
                          type="button"
                          className="btn-inline-link num"
                          style={{ fontSize: 10.5, color: agent.resetSince ? 'var(--accent-amber-text)' : 'var(--text-muted)' }}
                          title={agent.resetSince
                            ? t('usageSettings.usage.quota.resetSinceTitle', { time: formatDateTime(agent.resetSince) })
                            : t('usageSettings.usage.quota.markResetSinceTitle')}
                          onClick={async () => {
                            const clear = !!agent.resetSince;
                            await api.markSeatQuotaResetSince(agent.seatId, clear);
                            await loadAll(page, true);
                            onToast(clear
                              ? t('usageSettings.usage.quota.restoredAllHistoryToast', { app: agent.appName })
                              : t('usageSettings.usage.quota.markedResetSinceToast', { app: agent.appName }));
                          }}
                        >
                          {agent.resetSince
                            ? t('usageSettings.usage.quota.resetSinceBtn', { time: formatTime(agent.resetSince) })
                            : t('usageSettings.usage.quota.resetAccountBtn')}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
            <div className="soft-divider" />
          </>
        )}

        <div style={{ padding: '16px 20px 14px' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 6 }}>
            <span className="card-title-sm">{metricLabel}</span>
            <span className="card-subtitle-sm">{t('usageSettings.usage.chart.subtitle')}</span>
          </div>

          <div className="bar-stage">
            {timeline.map((pt, i) => {
              const v = metricValues[i];
              const pct = maxVal > 0 ? Math.round((v / maxVal) * 100) : 0;
              const h = v > 0 ? Math.max(8, pct) : 0;
              const tip = t('usageSettings.usage.chart.barTooltip', {
                label: pt.label,
                requests: tp('usageSettings.usage.plural.requestsCount', pt.requests),
                tokens: formatCompactTokens(pt.totalTokens),
                cacheRate: pt.cacheHitRate,
                cost: pt.costUsd.toFixed(3)
              });
              return (
                <div className="bar-col" key={pt.label} title={tip}>
                  <div className={`bar-fill ${v <= 0 ? 'empty' : ''}`} style={{ height: `${h}%` }} />
                </div>
              );
            })}
          </div>
          <div className="bar-labels-row">
            {timeline.map((pt, idx) => {
              const step = timeline.length <= 12 ? 1 : Math.ceil(timeline.length / 9);
              const show = idx === 0 || idx % step === 0;
              return (
                <div className="bar-lbl num" key={pt.label}>
                  {show ? pt.label : ''}
                </div>
              );
            })}
          </div>
        </div>
      </div>

      {/* 365 天 AI 编码活跃热力图 */}
      {(data?.activityHeatmap?.length ?? 0) > 0 && (
        <div className="surface-card surface-card-pad" style={{ padding: '14px 20px' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 10, flexWrap: 'wrap', gap: 8 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <span className="card-title-sm">{t('usageSettings.usage.heatmap.title')}</span>
              <span className="pill-tag tag-indigo num">
                {t('usageSettings.usage.heatmap.activeDaysBadge', {
                  days: tp('common.plural.days', data?.activeDaysLastYear ?? 0)
                })}
              </span>
            </div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 4, fontSize: 11, color: 'var(--text-muted)' }}>
              <span>{t('usageSettings.usage.heatmap.less')}</span>
              {[0, 1, 2, 3, 4].map(lv => (
                <span key={lv} className={`heatmap-cell lv-${lv}`} style={{ display: 'inline-block' }} />
              ))}
              <span>{t('usageSettings.usage.heatmap.more')}</span>
            </div>
          </div>

          <div className="heatmap-scroll">
            <div
              className="heatmap-grid"
              style={{
                ['--hm-cols' as string]: Math.max(1, Math.ceil((data?.activityHeatmap?.length ?? 365) / 7))
              }}
            >
              {data?.activityHeatmap?.map(cell => (
                <div
                  key={cell.date}
                  className={`heatmap-cell lv-${cell.level}`}
                  title={t('usageSettings.usage.heatmap.cellTooltip', {
                    date: cell.date,
                    requests: tp('usageSettings.usage.plural.requestsCount', cell.requests),
                    tokens: formatCompactTokens(cell.totalTokens),
                    cost: cell.costUsd.toFixed(3)
                  })}
                />
              ))}
            </div>
          </div>
        </div>
      )}

      {/* 底部多维明细无框纯白卡片 */}
      <div className="surface-card">
        <div style={{ padding: '12px 18px', display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 8 }}>
          <SegmentedTabs<SubTab>
            value={subTab}
            onChange={setSubTab}
            items={[
              { value: 'logs', label: t('usageSettings.usage.tabs.logs'), count: data?.totalLogsCount ?? 0 },
              { value: 'workspaces', label: t('usageSettings.usage.tabs.workspaces'), count: data?.workspaceBreakdown?.length ?? 0 },
              { value: 'models', label: t('usageSettings.usage.tabs.models'), count: data?.modelBreakdown.length ?? 0 },
              { value: 'appsProxy', label: t('usageSettings.usage.tabs.appsProxy'), count: data?.appAndProxyBreakdown.length ?? 0 },
              { value: 'pricing', label: t('usageSettings.usage.tabs.pricing'), count: pricings.length }
            ]}
          />

          {subTab === 'pricing' && (
            <button
              type="button"
              className="btn-pill btn-indigo btn-sm"
              onClick={() => setPricingDraft({
                pattern: '',
                displayName: '',
                inputPerMillion: 1.25,
                outputPerMillion: 10.0,
                cacheReadPerMillion: 0.125,
                cacheWritePerMillion: 0
              })}
            >
              <PlusIcon size={12} />
              <span>{t('usageSettings.usage.tabs.addPricing')}</span>
            </button>
          )}
        </div>

        <div className="soft-divider" />

        {subTab === 'logs' && (
          <>
            <div className="table-scroll-wrap">
              <table className="clean-table clean-table--logs">
                <thead>
                  <tr>
                    <th>{t('usageSettings.usage.logsTable.colTime')}</th>
                    <th>{t('usageSettings.usage.logsTable.colApp')}</th>
                    <th>{t('usageSettings.usage.logsTable.colModel')}</th>
                    <th>{t('usageSettings.usage.logsTable.colCost')}</th>
                    <th className="num-r">{t('usageSettings.usage.logsTable.colInput')}</th>
                    <th className="num-r">{t('usageSettings.usage.logsTable.colOutput')}</th>
                    <th className="num-r">{t('usageSettings.usage.logsTable.colCacheHit')}</th>
                    <th className="num-r">{t('usageSettings.usage.logsTable.colSpeed')}</th>
                    <th className="num-r" title={t('usageSettings.usage.logsTable.colFirstTokenTitle')}>
                      {t('usageSettings.usage.logsTable.colFirstToken')}
                    </th>
                    <th className="num-r">{t('usageSettings.usage.logsTable.colDuration')}</th>
                    <th className="num-r sticky-col-right">{t('usageSettings.usage.logsTable.colAudit')}</th>
                  </tr>
                </thead>
                <tbody>
                  {(data?.logs ?? []).length === 0 ? (
                    <tr>
                      <td colSpan={11} style={{ textAlign: 'center', padding: 30, color: 'var(--text-muted)' }}>
                        {t('usageSettings.usage.logsTable.empty')}
                      </td>
                    </tr>
                  ) : (
                    (data?.logs ?? []).map(row => (
                      <tr key={row.id}>
                        <td className="num nowrap" style={{ color: 'var(--text-secondary)' }}>
                          {formatTime(row.timestamp)}
                        </td>
                        <td className="nowrap">
                          <span
                            className="pill-tag pill-tag--xs tag-neutral"
                            title={t('usageSettings.usage.logsTable.appSourceTitle', { app: row.appName, source: row.source })}
                          >
                            {row.appName}
                          </span>
                        </td>
                        <td>
                          <span className="mono cell-ellipsis" style={{ fontWeight: 500, fontSize: 11.5, maxWidth: 'clamp(158px, 16vw, 340px)' }} title={row.model}>
                            {row.model}
                          </span>
                        </td>
                        <td className="nowrap">
                          {row.isPriced && row.costUsd !== null && row.costUsd !== undefined ? (
                            <span className="num" style={{ color: 'var(--accent-emerald-text)', fontWeight: 600 }}>
                              ${row.costUsd.toFixed(4)}
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="btn-pill btn-soft btn-sm btn-tbl"
                              onClick={() => setPricingDraft({
                                pattern: row.model,
                                displayName: row.model,
                                inputPerMillion: 1.25,
                                outputPerMillion: 10.0,
                                cacheReadPerMillion: 0.125,
                                cacheWritePerMillion: 0
                              })}
                            >
                              {t('usageSettings.usage.logsTable.setPriceBtn')}
                            </button>
                          )}
                        </td>
                        <td className="num-r num nowrap">{row.effectiveInputTokens.toLocaleString(locale)}</td>
                        <td className="num-r num nowrap">{row.outputTokens.toLocaleString(locale)}</td>
                        <td className="num-r num nowrap">{formatCompactTokens(row.cacheReadTokens)}</td>
                        <td className="num-r num nowrap" style={{ color: row.tokensPerSecond ? 'var(--accent-emerald-text)' : 'var(--text-muted)' }}>
                          {row.tokensPerSecond ? `~${Math.round(row.tokensPerSecond * 10) / 10} tok/s` : '—'}
                        </td>
                        <td className="num-r num nowrap" style={{ color: row.firstTokenSeconds ? 'var(--text-secondary)' : 'var(--text-muted)' }}>
                          {row.firstTokenSeconds ? `~${Math.round(row.firstTokenSeconds * 10) / 10}s` : '—'}
                        </td>
                        <td className="num-r num nowrap" style={{ color: 'var(--text-secondary)' }}>
                          {row.durationSeconds > 0 ? `~${Math.round(row.durationSeconds)}s` : '—'}
                        </td>
                        <td className="num-r nowrap sticky-col-right">
                          {row.conversationId ? (
                            <button
                              type="button"
                              className="btn-pill btn-soft btn-sm btn-tbl"
                              disabled={loadingAuditId === row.conversationId}
                              onClick={() => openConversationAudit(row.conversationId!)}
                            >
                              {loadingAuditId === row.conversationId ? '...' : t('usageSettings.usage.logsTable.auditBtn')}
                            </button>
                          ) : '—'}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '10px 18px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 12, color: 'var(--text-secondary)' }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                <span className="num">{tp('usageSettings.usage.plural.totalRecords', data?.totalLogsCount ?? 0)}</span>
                <CustomSelect
                  variant="light"
                  size="sm"
                  value={String(pageSize)}
                  options={pageSizeOptions}
                  onChange={v => { setPage(1); setPageSize(Number(v)); }}
                  style={{ width: 124 }}
                  ariaLabel={t('usageSettings.usage.logsTable.pageSizeAria')}
                />
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                <button type="button" className="btn-pill btn-soft btn-sm" disabled={page <= 1} onClick={() => setPage(p => Math.max(1, p - 1))}>
                  {t('usageSettings.usage.logsTable.prevPage')}
                </button>
                <span className="num" style={{ padding: '0 6px' }}>{page} / {totalPages}</span>
                <button type="button" className="btn-pill btn-soft btn-sm" disabled={page >= totalPages} onClick={() => setPage(p => Math.min(totalPages, p + 1))}>
                  {t('usageSettings.usage.logsTable.nextPage')}
                </button>
              </div>
            </div>
          </>
        )}

        {subTab === 'workspaces' && (
          <div className="table-scroll-wrap">
            <table className="clean-table">
              <thead>
                <tr>
                  <th>{t('usageSettings.usage.workspacesTable.colPath')}</th>
                  <th>{t('usageSettings.usage.workspacesTable.colTopApp')}</th>
                  <th>{t('usageSettings.usage.workspacesTable.colTopModel')}</th>
                  <th className="num-r">{t('usageSettings.usage.workspacesTable.colRequests')}</th>
                  <th className="num-r">{t('usageSettings.usage.workspacesTable.colTokens')}</th>
                  <th className="num-r">{t('usageSettings.usage.workspacesTable.colCost')}</th>
                </tr>
              </thead>
              <tbody>
                {(data?.workspaceBreakdown ?? []).length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ textAlign: 'center', padding: 28, color: 'var(--text-muted)' }}>
                      {t('usageSettings.usage.workspacesTable.empty')}
                    </td>
                  </tr>
                ) : (
                  (data?.workspaceBreakdown ?? []).map(ws => {
                    const displayPath = privacyMode
                      ? `…/${ws.workspace.split(/[\\/]/).filter(Boolean).pop() ?? ws.workspace}`
                      : ws.workspace;
                    return (
                      <tr key={ws.workspace}>
                        <td title={privacyMode ? t('usageSettings.usage.workspacesTable.privacyPathTitle') : ws.workspace}>
                          <span className="mono cell-ellipsis" style={{ fontWeight: 600, fontSize: 12, maxWidth: 'clamp(260px, 24vw, 520px)' }}>
                            {displayPath}
                          </span>
                        </td>
                        <td><span className="pill-tag tag-neutral">{ws.topApp || '—'}</span></td>
                        <td>
                          <span className="mono cell-ellipsis" style={{ fontSize: 11.5, maxWidth: 'clamp(180px, 16vw, 340px)' }} title={ws.topModel || '—'}>
                            {ws.topModel || '—'}
                          </span>
                        </td>
                        <td className="num-r num">{ws.requests}</td>
                        <td className="num-r num">{formatCompactTokens(ws.totalTokens)}</td>
                        <td className="num-r num" style={{ color: 'var(--accent-emerald-text)', fontWeight: 600 }}>
                          ${ws.costUsd.toFixed(4)}
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        )}

        {subTab === 'models' && (
          <div className="table-scroll-wrap">
            <table className="clean-table">
              <thead>
                <tr>
                  <th>{t('usageSettings.usage.modelsTable.colModel')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colRequests')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colInput')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colOutput')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colCacheHit')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colHitRate')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colAvgSpeed')}</th>
                  <th className="num-r">{t('usageSettings.usage.modelsTable.colCost')}</th>
                </tr>
              </thead>
              <tbody>
                {(data?.modelBreakdown ?? []).map(m => (
                  <tr key={m.model}>
                    <td>
                      <span className="mono cell-ellipsis" style={{ fontWeight: 600, fontSize: 12, maxWidth: 'clamp(220px, 20vw, 420px)' }} title={m.model}>
                        {m.model}
                      </span>
                    </td>
                    <td className="num-r num">{m.requests}</td>
                    <td className="num-r num">{formatCompactTokens(m.effectiveInputTokens)}</td>
                    <td className="num-r num">{formatCompactTokens(m.outputTokens)}</td>
                    <td className="num-r num">{formatCompactTokens(m.cacheReadTokens)}</td>
                    <td className="num-r num" style={{ color: 'var(--accent-indigo)', fontWeight: 600 }}>{m.cacheHitRate}%</td>
                    <td className="num-r num">{m.avgTokensPerSecond > 0 ? `~${m.avgTokensPerSecond} tok/s` : '—'}</td>
                    <td className="num-r num">
                      {m.hasPricing ? `$${m.costUsd.toFixed(4)}` : (
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-sm btn-tbl"
                          onClick={() => setPricingDraft({
                            pattern: m.model,
                            displayName: m.model,
                            inputPerMillion: 1.25,
                            outputPerMillion: 10.0,
                            cacheReadPerMillion: 0.125,
                            cacheWritePerMillion: 0
                          })}
                        >
                          {t('usageSettings.usage.modelsTable.configurePriceBtn')}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        {subTab === 'appsProxy' && (
          <div className="table-scroll-wrap">
            <table className="clean-table">
              <thead>
                <tr>
                  <th>{t('usageSettings.usage.appsProxyTable.colAppSeat')}</th>
                  <th className="num-r">{t('usageSettings.usage.appsProxyTable.colCalls')}</th>
                  <th className="num-r">{t('usageSettings.usage.appsProxyTable.colTokens')}</th>
                  <th className="num-r">{t('usageSettings.usage.appsProxyTable.colCacheRate')}</th>
                  <th>{t('usageSettings.usage.appsProxyTable.colPort')}</th>
                  <th>{t('usageSettings.usage.appsProxyTable.colNodeExit')}</th>
                  <th className="num-r">{t('usageSettings.usage.appsProxyTable.colTraffic')}</th>
                </tr>
              </thead>
              <tbody>
                {(data?.appAndProxyBreakdown ?? []).map(row => {
                  const boundNodeLabel = row.boundNodeName ? translateNodeName(row.boundNodeName) : '—';
                  return (
                    <tr key={row.appName}>
                      <td style={{ fontWeight: 600 }}>{row.appName}</td>
                      <td className="num-r num">{row.requests}</td>
                      <td className="num-r num">{formatCompactTokens(row.totalTokens)}</td>
                      <td className="num-r num">{row.cacheHitRate}%</td>
                      <td className="mono">{row.seatPort ?? '—'}</td>
                      <td>
                        <div className="cell-ellipsis" style={{ fontWeight: 600, maxWidth: 'clamp(210px, 18vw, 380px)' }} title={boundNodeLabel}>
                          {boundNodeLabel}
                        </div>
                        <div className="num" style={{ fontSize: 11, color: 'var(--text-secondary)' }}>{maskIp(row.exitIp, privacyMode)}</div>
                      </td>
                      <td className="num-r num nowrap">
                        {t('usageSettings.usage.appsProxyTable.trafficValue', {
                          tx: formatBytes(row.bytesTx),
                          rx: formatBytes(row.bytesRx),
                          conns: tp('usageSettings.usage.plural.connectionsShort', row.proxyConnections)
                        })}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}

        {subTab === 'pricing' && (
          <div className="table-scroll-wrap">
            <table className="clean-table">
              <thead>
                <tr>
                  <th>{t('usageSettings.usage.pricingTable.colPattern')}</th>
                  <th>{t('usageSettings.usage.pricingTable.colDisplayName')}</th>
                  <th className="num-r">{t('usageSettings.usage.pricingTable.colInput')}</th>
                  <th className="num-r">{t('usageSettings.usage.pricingTable.colOutput')}</th>
                  <th className="num-r">{t('usageSettings.usage.pricingTable.colCacheRead')}</th>
                  <th className="num-r">{t('usageSettings.usage.pricingTable.colCacheWrite')}</th>
                  <th className="num-r">{t('usageSettings.usage.pricingTable.colSource')}</th>
                </tr>
              </thead>
              <tbody>
                {pricings.map(r => (
                  <tr key={r.pattern}>
                    <td>
                      <span className="mono cell-ellipsis" style={{ fontWeight: 600, fontSize: 12, maxWidth: 'clamp(200px, 18vw, 360px)' }} title={r.pattern}>
                        {r.pattern}
                      </span>
                    </td>
                    <td>
                      <span className="cell-ellipsis" style={{ maxWidth: 'clamp(200px, 18vw, 360px)' }} title={r.displayName}>
                        {r.displayName}
                      </span>
                    </td>
                    <td className="num-r num">${r.inputPerMillion}</td>
                    <td className="num-r num">${r.outputPerMillion}</td>
                    <td className="num-r num">${r.cacheReadPerMillion}</td>
                    <td className="num-r num">${r.cacheWritePerMillion}</td>
                    <td className="num-r">
                      <span className={`pill-tag ${r.isCustom ? 'tag-indigo' : 'tag-neutral'}`}>
                        {r.isCustom
                          ? t('usageSettings.usage.pricingTable.sourceCustom')
                          : t('usageSettings.usage.pricingTable.sourceBuiltin')}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {quotaModalOpen && (
        <div className="modal-backdrop" onClick={() => setQuotaModalOpen(false)}>
          <form className="modal-surface" style={{ maxWidth: 660 }} onSubmit={handleSaveQuotaSettings} onClick={e => e.stopPropagation()}>
            <div style={{ padding: '18px 22px 14px', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <div style={{ fontSize: 15, fontWeight: 700 }}>{t('usageSettings.usage.quotaModal.title')}</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {t('usageSettings.usage.quotaModal.subtitle')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setQuotaModalOpen(false)}>
                {t('common.actions.close')}
              </button>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '16px 22px', display: 'flex', flexDirection: 'column', gap: 14, maxHeight: '68vh', overflowY: 'auto' }}>
              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(4, 1fr)', gap: 10 }}>
                <div>
                  <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 4 }}>
                    {t('usageSettings.usage.quotaModal.dailyBudgetLabel')}
                  </div>
                  <input
                    className="clean-input num"
                    type="number"
                    min="0"
                    step="0.5"
                    value={quotaDraft.dailyBudgetUsd}
                    onChange={e => setQuotaDraft(d => ({ ...d, dailyBudgetUsd: Number(e.target.value) || 0 }))}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 4 }}>
                    {t('usageSettings.usage.quotaModal.monthlyBudgetLabel')}
                  </div>
                  <input
                    className="clean-input num"
                    type="number"
                    min="0"
                    step="5"
                    value={quotaDraft.monthlyBudgetUsd}
                    onChange={e => setQuotaDraft(d => ({ ...d, monthlyBudgetUsd: Number(e.target.value) || 0 }))}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 4 }}>
                    {t('usageSettings.usage.quotaModal.warnPercentLabel')}
                  </div>
                  <input
                    className="clean-input num"
                    type="number"
                    min="10"
                    max="95"
                    value={quotaDraft.warnPercent}
                    onChange={e => setQuotaDraft(d => ({ ...d, warnPercent: Number(e.target.value) || 65 }))}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 4 }}>
                    {t('usageSettings.usage.quotaModal.criticalPercentLabel')}
                  </div>
                  <input
                    className="clean-input num"
                    type="number"
                    min="20"
                    max="99"
                    value={quotaDraft.criticalPercent}
                    onChange={e => setQuotaDraft(d => ({ ...d, criticalPercent: Number(e.target.value) || 85 }))}
                  />
                </div>
              </div>

              <div className="soft-divider" />

              {/* 第三层：官方 OAuth / 多平台只读实时配额开关 */}
              <div
                style={{
                  display: 'flex',
                  flexDirection: 'column',
                  gap: 2,
                  background: 'var(--bg-subtle)',
                  padding: '10px 12px',
                  borderRadius: 10
                }}
              >
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}>
                      {t('usageSettings.usage.quotaModal.claudeOAuthTitle')}
                    </div>
                    <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                      {t('usageSettings.usage.quotaModal.claudeOAuthDescPrefix')}
                      <code>~/.claude/.credentials.json</code>
                      {t('usageSettings.usage.quotaModal.claudeOAuthDescSuffix')}
                    </div>
                  </div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexShrink: 0 }}>
                    <input
                      className="clean-input num"
                      type="number"
                      min="5"
                      max="120"
                      style={{ width: 64, height: 28, fontSize: 11.5 }}
                      title={t('usageSettings.usage.quotaModal.claudeOAuthPollTitle')}
                      value={quotaDraft.claudeOAuthPollMinutes ?? 5}
                      onChange={e => setQuotaDraft(d => ({ ...d, claudeOAuthPollMinutes: Math.max(5, Number(e.target.value) || 5) }))}
                    />
                    <label className="mini-tiny-switch" title={t('usageSettings.usage.quotaModal.claudeOAuthSwitchTitle')}>
                      <input
                        type="checkbox"
                        checked={Boolean(quotaDraft.enableClaudeOAuthQuota)}
                        onChange={e => setQuotaDraft(d => ({ ...d, enableClaudeOAuthQuota: e.target.checked }))}
                      />
                      <span className="mini-tiny-slider" />
                    </label>
                  </div>
                </div>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, paddingTop: 8, marginTop: 8, borderTop: '1px solid var(--divider)' }}>
                  <div>
                    <div style={{ fontSize: 12, fontWeight: 600 }}>{t('usageSettings.usage.quotaModal.copilotTitle')}</div>
                    <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                      {t('usageSettings.usage.quotaModal.copilotDesc')}
                    </div>
                  </div>
                  <label className="mini-tiny-switch" title={t('usageSettings.usage.quotaModal.copilotSwitchTitle')}>
                    <input
                      type="checkbox"
                      checked={Boolean(quotaDraft.enableCopilotQuota)}
                      onChange={e => setQuotaDraft(d => ({ ...d, enableCopilotQuota: e.target.checked }))}
                    />
                    <span className="mini-tiny-slider" />
                  </label>
                </div>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10, paddingTop: 8, marginTop: 8, borderTop: '1px solid var(--divider)' }}>
                  <div>
                    <div style={{ fontSize: 12, fontWeight: 600 }}>{t('usageSettings.usage.quotaModal.cursorTitle')}</div>
                    <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                      {t('usageSettings.usage.quotaModal.cursorDesc')}
                    </div>
                  </div>
                  <label className="mini-tiny-switch" title={t('usageSettings.usage.quotaModal.cursorSwitchTitle')}>
                    <input
                      type="checkbox"
                      checked={Boolean(quotaDraft.enableCursorQuota)}
                      onChange={e => setQuotaDraft(d => ({ ...d, enableCursorQuota: e.target.checked }))}
                    />
                    <span className="mini-tiny-slider" />
                  </label>
                </div>
              </div>

              <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
                {t('usageSettings.usage.quotaModal.seatRulesHeading')}
              </div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                {(['agy', 'claude', 'chatgpt', 'cursor'] as const).map(seatKey => {
                  const labelMap: Record<string, string> = { agy: 'Antigravity', claude: 'Claude Code', chatgpt: 'Codex / ChatGPT', cursor: 'Cursor' };
                  const cmdPlaceholderMap: Record<string, string> = {
                    agy: t('usageSettings.usage.quotaModal.cmdPlaceholderAgy'),
                    claude: t('usageSettings.usage.quotaModal.cmdPlaceholderClaude'),
                    chatgpt: t('usageSettings.usage.quotaModal.cmdPlaceholderChatgpt'),
                    cursor: t('usageSettings.usage.quotaModal.cmdPlaceholderCursor')
                  };
                  const cur: SeatQuotaRule = quotaDraft.seatRules[seatKey]
                    ?? (seatKey === 'chatgpt' ? quotaDraft.seatRules['codex'] : undefined)
                    ?? { billingMode: 'auto' };
                  const templateVal = (() => {
                    if (cur.billingMode === 'auto') return 'auto';
                    if (cur.billingMode === 'budget_usd') return 'daily_usd';
                    if (cur.primaryWindowMinutes === 10080 && !cur.secondaryWindowMinutes) return 'weekly_only';
                    if (cur.primaryWindowMinutes === 1440 && !cur.secondaryWindowMinutes) return 'daily_only';
                    return '5h_and_weekly';
                  })();

                  const setSeatRule = (patch: Partial<SeatQuotaRule>) => {
                    setQuotaDraft(d => {
                      const prevRule: SeatQuotaRule = d.seatRules[seatKey]
                        ?? (seatKey === 'chatgpt' ? d.seatRules['codex'] : undefined)
                        ?? { billingMode: 'auto' };
                      return {
                        ...d,
                        seatRules: { ...d.seatRules, [seatKey]: { ...prevRule, ...patch } }
                      };
                    });
                  };

                  return (
                    <div
                      key={seatKey}
                      style={{
                        display: 'flex',
                        flexDirection: 'column',
                        gap: 7,
                        background: 'var(--bg-subtle)',
                        padding: '9px 12px',
                        borderRadius: 10
                      }}
                    >
                      <div style={{ display: 'grid', gridTemplateColumns: '104px 1fr 110px', gap: 8, alignItems: 'center' }}>
                        <span style={{ fontWeight: 600, fontSize: 12 }}>{labelMap[seatKey]}</span>
                        <select
                          className="clean-input"
                          style={{ height: 30, fontSize: 11.5 }}
                          value={templateVal}
                          onChange={e => {
                            const v = e.target.value;
                            if (v === 'auto') setSeatRule({ billingMode: 'auto', primaryWindowMinutes: null, secondaryWindowMinutes: null, primaryLimit: null, dailyBudgetUsd: null });
                            else if (v === '5h_and_weekly') setSeatRule({ billingMode: 'subscription_windows', primaryWindowMinutes: 300, secondaryWindowMinutes: 10080 });
                            else if (v === 'weekly_only') setSeatRule({ billingMode: 'subscription_windows', primaryWindowMinutes: 10080, secondaryWindowMinutes: null });
                            else if (v === 'daily_only') setSeatRule({ billingMode: 'subscription_windows', primaryWindowMinutes: 1440, secondaryWindowMinutes: null });
                            else if (v === 'daily_usd') setSeatRule({ billingMode: 'budget_usd', primaryWindowMinutes: 1440, secondaryWindowMinutes: null });
                          }}
                        >
                          <option value="auto">{t('usageSettings.usage.quotaModal.modeAuto')}</option>
                          <option value="5h_and_weekly">{t('usageSettings.usage.quotaModal.mode5hAndWeekly')}</option>
                          <option value="weekly_only">{t('usageSettings.usage.quotaModal.modeWeeklyOnly')}</option>
                          <option value="daily_only">{t('usageSettings.usage.quotaModal.modeDailyOnly')}</option>
                          <option value="daily_usd">{t('usageSettings.usage.quotaModal.modeDailyUsd')}</option>
                        </select>
                        <input
                          className="clean-input num"
                          style={{ height: 30, fontSize: 11.5 }}
                          type="number"
                          min="0"
                          step="1"
                          placeholder={t('usageSettings.usage.quotaModal.limitPlaceholder')}
                          disabled={templateVal === 'auto'}
                          value={cur.primaryLimit ?? cur.dailyBudgetUsd ?? ''}
                          onChange={e => {
                            const val = e.target.value ? Number(e.target.value) : null;
                            setSeatRule({ primaryLimit: val, dailyBudgetUsd: val });
                          }}
                        />
                      </div>

                      <div style={{ display: 'grid', gridTemplateColumns: '1fr 156px 68px', gap: 8, alignItems: 'center' }}>
                        <input
                          className="clean-input mono"
                          style={{ height: 28, fontSize: 11 }}
                          type="text"
                          placeholder={cmdPlaceholderMap[seatKey]}
                          value={cur.externalCommand ?? ''}
                          onChange={e => setSeatRule({ externalCommand: e.target.value || null })}
                        />
                        <select
                          className="clean-input"
                          style={{ height: 28, fontSize: 11 }}
                          title={t('usageSettings.usage.quotaModal.weeklyAnchorTitle')}
                          value={cur.weeklyResetDayOfWeek ?? ''}
                          onChange={e => {
                            const val = e.target.value === '' ? null : Number(e.target.value);
                            setSeatRule({ weeklyResetDayOfWeek: val, weeklyResetHour: val === null ? null : (cur.weeklyResetHour ?? 0) });
                          }}
                        >
                          <option value="">{t('usageSettings.usage.quotaModal.weeklyAnchorNone')}</option>
                          <option value="1">{t('usageSettings.usage.quotaModal.weeklyAnchorMon')}</option>
                          <option value="2">{t('usageSettings.usage.quotaModal.weeklyAnchorTue')}</option>
                          <option value="3">{t('usageSettings.usage.quotaModal.weeklyAnchorWed')}</option>
                          <option value="4">{t('usageSettings.usage.quotaModal.weeklyAnchorThu')}</option>
                          <option value="5">{t('usageSettings.usage.quotaModal.weeklyAnchorFri')}</option>
                          <option value="6">{t('usageSettings.usage.quotaModal.weeklyAnchorSat')}</option>
                          <option value="0">{t('usageSettings.usage.quotaModal.weeklyAnchorSun')}</option>
                        </select>
                        <input
                          className="clean-input num"
                          style={{ height: 28, fontSize: 11 }}
                          type="number"
                          min="0"
                          max="23"
                          placeholder={t('usageSettings.usage.quotaModal.weeklyHourPlaceholder')}
                          title={t('usageSettings.usage.quotaModal.weeklyHourTitle')}
                          disabled={cur.weeklyResetDayOfWeek === null || cur.weeklyResetDayOfWeek === undefined}
                          value={cur.weeklyResetHour ?? ''}
                          onChange={e => setSeatRule({ weeklyResetHour: e.target.value === '' ? 0 : Math.min(23, Math.max(0, Number(e.target.value))) })}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
            <div className="modal-footer-bar">
              <button type="button" className="btn-pill btn-soft" onClick={() => setQuotaModalOpen(false)}>
                {t('common.actions.cancel')}
              </button>
              <button type="submit" className="btn-pill btn-indigo" disabled={savingQuota}>
                {savingQuota ? t('usageSettings.usage.quotaModal.saving') : t('usageSettings.usage.quotaModal.saveRules')}
              </button>
            </div>
          </form>
        </div>
      )}

      {pricingDraft && (
        <div className="modal-backdrop" onClick={() => setPricingDraft(null)}>
          <form className="modal-surface narrow" onSubmit={handleSavePricing} onClick={e => e.stopPropagation()}>
            <div style={{ padding: '18px 22px 14px', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <div style={{ fontSize: 15, fontWeight: 700 }}>{t('usageSettings.usage.pricingModal.title')}</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {t('usageSettings.usage.pricingModal.subtitle')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setPricingDraft(null)}>
                {t('common.actions.close')}
              </button>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '18px 22px', display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 12 }}>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.patternLabel')}
                </div>
                <input className="clean-input mono" required value={pricingDraft.pattern} onChange={e => setPricingDraft({ ...pricingDraft, pattern: e.target.value })} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.displayNameLabel')}
                </div>
                <input className="clean-input" value={pricingDraft.displayName} onChange={e => setPricingDraft({ ...pricingDraft, displayName: e.target.value })} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.inputLabel')}
                </div>
                <input className="clean-input num" type="number" step="0.001" value={pricingDraft.inputPerMillion} onChange={e => setPricingDraft({ ...pricingDraft, inputPerMillion: Number(e.target.value) })} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.outputLabel')}
                </div>
                <input className="clean-input num" type="number" step="0.001" value={pricingDraft.outputPerMillion} onChange={e => setPricingDraft({ ...pricingDraft, outputPerMillion: Number(e.target.value) })} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.cacheReadLabel')}
                </div>
                <input className="clean-input num" type="number" step="0.001" value={pricingDraft.cacheReadPerMillion} onChange={e => setPricingDraft({ ...pricingDraft, cacheReadPerMillion: Number(e.target.value) })} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('usageSettings.usage.pricingModal.cacheWriteLabel')}
                </div>
                <input className="clean-input num" type="number" step="0.001" value={pricingDraft.cacheWritePerMillion} onChange={e => setPricingDraft({ ...pricingDraft, cacheWritePerMillion: Number(e.target.value) })} />
              </div>
            </div>
            <div className="modal-footer-bar">
              <button type="button" className="btn-pill btn-soft" onClick={() => setPricingDraft(null)}>
                {t('common.actions.cancel')}
              </button>
              <button type="submit" className="btn-pill btn-indigo">
                {t('usageSettings.usage.pricingModal.saveAndRecalc')}
              </button>
            </div>
          </form>
        </div>
      )}

      {auditReport && (
        <div className="modal-backdrop" role="dialog" aria-modal="true" onClick={() => setAuditReport(null)}>
          <div className="modal-surface" style={{ width: 680, maxWidth: '94vw', maxHeight: '86vh', overflowY: 'auto', padding: '18px 22px', display: 'flex', flexDirection: 'column', gap: 14 }} onClick={e => e.stopPropagation()}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <div className="card-title-sm">{t('usageSettings.usage.auditModal.title')}</div>
                <div className="mono" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 2 }}>
                  {auditReport.appName} · {auditReport.conversationId}
                  {auditReport.workspace ? ` · ${privacyMode ? 'workspace/**' : auditReport.workspace}` : ''}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setAuditReport(null)}>
                {t('common.actions.close')}
              </button>
            </div>

            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(4, 1fr)', gap: 10 }}>
              <div style={{ background: 'var(--bg-subtle)', padding: '10px 12px', borderRadius: 10 }}>
                <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>{t('usageSettings.usage.auditModal.totalTurns')}</div>
                <div className="num" style={{ fontSize: 17, fontWeight: 700 }}>{auditReport.totalTurns}</div>
              </div>
              <div style={{ background: 'var(--bg-subtle)', padding: '10px 12px', borderRadius: 10 }}>
                <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>{t('usageSettings.usage.auditModal.peakContext')}</div>
                <div className="num" style={{ fontSize: 17, fontWeight: 700 }}>{formatCompactTokens(auditReport.peakContextTokens)}</div>
              </div>
              <div style={{ background: 'var(--bg-subtle)', padding: '10px 12px', borderRadius: 10 }}>
                <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>{t('usageSettings.usage.auditModal.growthRatio')}</div>
                <div className="num" style={{ fontSize: 17, fontWeight: 700, color: auditReport.contextGrowthRatio >= 4 ? 'var(--accent-amber-text)' : undefined }}>
                  {auditReport.contextGrowthRatio}x
                </div>
              </div>
              <div style={{ background: 'var(--bg-subtle)', padding: '10px 12px', borderRadius: 10 }}>
                <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>{t('usageSettings.usage.auditModal.costAndSaved')}</div>
                <div className="num" style={{ fontSize: 14, fontWeight: 700, color: 'var(--accent-emerald-text)' }}>
                  ${auditReport.totalCostUsd.toFixed(3)} / -${auditReport.totalCacheSavedUsd.toFixed(3)}
                </div>
              </div>
            </div>

            {auditReport.optimizationHint && (
              <div style={{ background: 'var(--accent-amber-soft)', color: 'var(--accent-amber-text)', padding: '9px 12px', borderRadius: 10, fontSize: 12 }}>
                {translateBackend(auditReport.optimizationHint)}
              </div>
            )}

            {auditReport.toolBreakdown.length > 0 && (
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 6 }}>
                  {t('usageSettings.usage.auditModal.toolBreakdownTitle')}
                </div>
                <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
                  {auditReport.toolBreakdown.map(item => (
                    <span key={item.toolName} className="pill-tag tag-indigo mono">
                      {item.toolName} × {item.calls}
                    </span>
                  ))}
                </div>
              </div>
            )}

            <div className="table-scroll-wrap">
              <table className="clean-table">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>{t('usageSettings.usage.auditModal.colModel')}</th>
                    <th className="num-r">{t('usageSettings.usage.auditModal.colContext')}</th>
                    <th className="num-r">{t('usageSettings.usage.auditModal.colOutput')}</th>
                    <th>{t('usageSettings.usage.auditModal.colTools')}</th>
                    <th className="num-r">{t('usageSettings.usage.auditModal.colCost')}</th>
                  </tr>
                </thead>
                <tbody>
                  {auditReport.turns.slice(0, 40).map(turn => (
                    <tr key={turn.turnIndex}>
                      <td className="num">{turn.turnIndex}</td>
                      <td>
                        <span className="mono cell-ellipsis" style={{ fontSize: 11.5, maxWidth: 160 }} title={turn.model}>
                          {turn.model}
                        </span>
                      </td>
                      <td className="num-r num">{formatCompactTokens(turn.cumulativeContextTokens)}</td>
                      <td className="num-r num">{formatCompactTokens(turn.outputTokens)}</td>
                      <td className="mono" style={{ fontSize: 11 }}>
                        {turn.toolsCalled.length > 0 ? turn.toolsCalled.join(', ') : '—'}
                      </td>
                      <td className="num-r num">
                        {turn.costUsd !== null && turn.costUsd !== undefined ? `$${turn.costUsd.toFixed(4)}` : '—'}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}
    </div>
  );
});
