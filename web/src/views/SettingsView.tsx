import React, { useEffect, useState } from 'react';
import {
  HubUiPreferences,
  IsolationSettings,
  StorageStatsDto,
  api,
  formatBytes
} from '../api';
import { maskGeneric } from '../privacy';
import { sendWindowCommand } from '../windowBridge';

interface Props {
  privacyMode?: boolean;
  onReloadOverview: () => Promise<void>;
  onToast: (msg: string) => void;
}

export const SettingsView: React.FC<Props> = ({
  privacyMode = false,
  onReloadOverview,
  onToast
}) => {
  const [prefs, setPrefs] = useState<HubUiPreferences>({
    closeAction: 'minimize_to_tray',
    trayLeftClickAction: 'toggle_flyout',
    miniCardEnabled: false,
    webDavSyncAccounts: false
  });
  const [isoSettings, setIsoSettings] = useState<IsolationSettings | null>(null);
  const [storageStats, setStorageStats] = useState<StorageStatsDto | null>(null);
  const [cleaningStorage, setCleaningStorage] = useState(false);

  // WebDAV 状态
  const [wdUrl, setWdUrl] = useState('');
  const [wdUser, setWdUser] = useState('');
  const [wdPass, setWdPass] = useState('');
  const [wdPhrase, setWdPhrase] = useState('');
  const [wdBusy, setWdBusy] = useState(false);

  // Antigravity 授权状态 & 折叠式高级选项
  const [oauthDetected, setOauthDetected] = useState<boolean>(false);
  const [oauthSourceLabel, setOauthSourceLabel] = useState<string>('正在检测本机 Antigravity...');
  const [showAdvancedOAuth, setShowAdvancedOAuth] = useState(false);
  const [cfgClientId, setCfgClientId] = useState('');
  const [cfgClientSecret, setCfgClientSecret] = useState('');
  const [savingOAuth, setSavingOAuth] = useState(false);

  // 可选外部风控情报 Key
  const [ipqsKeyInput, setIpqsKeyInput] = useState('');
  const [savingIpqs, setSavingIpqs] = useState(false);
  const [ipApiIsKeyInput, setIpApiIsKeyInput] = useState('');
  const [savingIpApiIs, setSavingIpApiIs] = useState(false);

  async function loadAll() {
    const [prefRes, isoRes, stRes, agyRes] = await Promise.all([
      api.getPreferences().catch(() => null),
      api.getIsolation().catch(() => null),
      api.getMaintenanceStats().catch(() => null),
      api.getAgyAccounts().catch(() => null)
    ]);
    if (prefRes) {
      setPrefs(prefRes);
      setWdUrl(prefRes.webDavUrl ?? '');
      setWdUser(prefRes.webDavUsername ?? '');
      setCfgClientId(prefRes.agyOauthClientId ?? '');
    }
    if (isoRes) {
      setIsoSettings(isoRes.settings);
    }
    if (stRes) {
      setStorageStats(stRes);
    }
    if (agyRes) {
      setOauthDetected(Boolean(agyRes.oauthConfigured));
      setOauthSourceLabel(agyRes.oauthSourceLabel ?? (agyRes.oauthConfigured ? '已自动适配本机 Antigravity 客户端' : '未检测到本机 Antigravity 客户端'));
    }
  }

  useEffect(() => {
    void loadAll();
  }, []);

  async function savePreferences(patch: Partial<HubUiPreferences>, successMsg: string) {
    const updated = await api.updatePreferences(patch);
    setPrefs(updated);
    sendWindowCommand({ type: 'window:preferencesSync' });
    await onReloadOverview();
    onToast(successMsg);
  }

  async function handleSaveWebDavMeta() {
    setWdBusy(true);
    try {
      const updated = await api.updatePreferences({
        webDavUrl: wdUrl.trim(),
        webDavUsername: wdUser.trim(),
        ...(wdPass ? { webDavPassword: wdPass } : {}),
        ...(wdPhrase ? { webDavSyncPassphrase: wdPhrase } : {})
      });
      setPrefs(updated);
      setWdPass('');
      setWdPhrase('');
      await onReloadOverview();
      onToast('已加密保存 WebDAV 同步凭据');
    } finally {
      setWdBusy(false);
    }
  }

  async function handleTestWebDav() {
    setWdBusy(true);
    try {
      const res = await api.testWebDav({
        webDavUrl: wdUrl.trim() || undefined,
        webDavUsername: wdUser.trim() || undefined,
        webDavPassword: wdPass || undefined
      });
      onToast(res.message);
    } finally {
      setWdBusy(false);
    }
  }

  async function handlePushWebDav() {
    setWdBusy(true);
    try {
      const res = await api.pushWebDav({
        webDavUrl: wdUrl.trim() || undefined,
        webDavUsername: wdUser.trim() || undefined,
        webDavPassword: wdPass || undefined,
        passphrase: wdPhrase || undefined
      });
      if (res.lastWebDavSyncAt) {
        setPrefs(prev => ({ ...prev, lastWebDavSyncAt: res.lastWebDavSyncAt }));
      }
      onToast(res.message);
    } finally {
      setWdBusy(false);
    }
  }

  async function handlePullWebDav() {
    setWdBusy(true);
    try {
      const res = await api.pullWebDav({
        webDavUrl: wdUrl.trim() || undefined,
        webDavUsername: wdUser.trim() || undefined,
        webDavPassword: wdPass || undefined,
        passphrase: wdPhrase || undefined
      });
      if (res.ok) {
        await onReloadOverview();
        await loadAll();
      }
      onToast(res.message);
    } finally {
      setWdBusy(false);
    }
  }

  async function handleCleanupStorage() {
    setCleaningStorage(true);
    try {
      const res = await api.cleanupMaintenance();
      setStorageStats(res.stats);
      onToast(res.message);
    } finally {
      setCleaningStorage(false);
    }
  }

  async function handleSaveAdvancedOAuth(e: React.FormEvent) {
    e.preventDefault();
    if (savingOAuth) return;
    setSavingOAuth(true);
    try {
      const updated = await api.updatePreferences({
        agyOauthClientId: cfgClientId.trim(),
        ...(cfgClientSecret.trim() ? { agyOauthClientSecret: cfgClientSecret.trim() } : {})
      });
      setPrefs(updated);
      setCfgClientSecret('');
      await loadAll();
      await onReloadOverview();
      onToast('已加密保存自定义 OAuth 凭据');
    } finally {
      setSavingOAuth(false);
    }
  }

  async function handleResetAdvancedOAuth() {
    setSavingOAuth(true);
    try {
      const updated = await api.updatePreferences({
        agyOauthClientId: '',
        agyOauthClientSecret: ''
      });
      setPrefs(updated);
      setCfgClientId('');
      setCfgClientSecret('');
      await loadAll();
      await onReloadOverview();
      onToast('已恢复自动适配本机 Antigravity 客户端');
    } finally {
      setSavingOAuth(false);
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* 1. WebDAV 跨机器加密同步（置顶最易查找） */}
      <div className="surface-card surface-card-pad">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 12, flexWrap: 'wrap', gap: 8 }}>
          <div>
            <div className="card-title-sm">WebDAV 跨机器零明文加密同步</div>
            <div className="card-subtitle-sm">
              支持坚果云 / Nextcloud / Alist；本地采用 PBKDF2-SHA256 + AES-256-GCM 端到端加密后上传，云端零明文存储节点密码与订阅地址
            </div>
          </div>
          {prefs.lastWebDavSyncAt && (
            <span className="pill-tag tag-emerald num">
              最近同步：{new Date(prefs.lastWebDavSyncAt).toLocaleString('zh-CN', { hour12: false })}
            </span>
          )}
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'grid', gridTemplateColumns: '1.5fr 1fr', gap: 10 }}>
            <input
              className="clean-input mono"
              placeholder="WebDAV 目录 URL（如 https://dav.jianguoyun.com/dav/）"
              value={privacyMode && wdUrl ? maskGeneric(wdUrl, true) : wdUrl}
              readOnly={privacyMode}
              onChange={e => setWdUrl(e.target.value)}
            />
            <input
              className="clean-input"
              placeholder="WebDAV 用户名"
              value={privacyMode && wdUser ? maskGeneric(wdUser, true) : wdUser}
              readOnly={privacyMode}
              onChange={e => setWdUser(e.target.value)}
            />
          </div>

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
            <input
              type="password"
              className="clean-input"
              placeholder={prefs.hasWebDavPassword ? '已加密保存应用密码（留空沿用）' : 'WebDAV 应用密码'}
              value={wdPass}
              onChange={e => setWdPass(e.target.value)}
            />
            <input
              type="password"
              className="clean-input"
              placeholder={prefs.hasSyncPassphrase ? '已设置 AES-GCM 主口令（留空沿用）' : '同步加密主口令（至少 4 位）'}
              value={wdPhrase}
              onChange={e => setWdPhrase(e.target.value)}
            />
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: 10, paddingTop: 4 }}>
            <label className="agy-inline-switch" title="开启后才会将 AI 账号池（含 RT、密码与 2FA 密钥）随加密信封同步至 WebDAV；关闭时拉取云端备份也不会覆盖本机账号库">
              <input
                type="checkbox"
                checked={Boolean(prefs.webDavSyncAccounts)}
                onChange={e => void savePreferences({ webDavSyncAccounts: e.target.checked }, e.target.checked ? '已开启：WebDAV 将同步加密账号凭据库' : '已关闭：WebDAV 不同步账号凭据库')}
              />
              <span>同步时包含 AI 账号与密码 / 2FA 凭据库（默认关闭，仅口令加密同步）</span>
            </label>

            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handleSaveWebDavMeta}>保存配置</button>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handleTestWebDav}>测试连通</button>
              <button type="button" className="btn-pill btn-indigo btn-sm" disabled={wdBusy} onClick={handlePushWebDav}>AES-GCM 加密上传</button>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handlePullWebDav}>拉取解密恢复</button>
            </div>
          </div>
        </div>
      </div>

      {/* 2. 桌面窗口交互 & Antigravity 授权自动适配（双列卡片） */}
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 16, alignItems: 'start' }}>
        <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div className="card-title-sm">桌面窗口与后台偏好</div>
            <div className="card-subtitle-sm">控制托盘常驻、悬浮监控窗及外网自动更新检测</div>
          </div>

          <div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>主窗口右上角「关闭」按钮行为</div>
            <select
              className="clean-input"
              value={prefs.closeAction}
              onChange={e => void savePreferences({ closeAction: e.target.value as 'minimize_to_tray' | 'exit' }, '已更新窗口关闭行为')}
            >
              <option value="minimize_to_tray">最小化到系统托盘（保持后台代理常驻）</option>
              <option value="exit">直接彻底退出程序</option>
            </select>
          </div>

          <div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>系统托盘图标「左键单击」动作</div>
            <select
              className="clean-input"
              value={prefs.trayLeftClickAction}
              onChange={e => void savePreferences({ trayLeftClickAction: e.target.value as 'toggle_flyout' | 'show_main' | 'toggle_mini' }, '已更新托盘点击动作')}
            >
              <option value="toggle_flyout">呼出托盘快捷开关面板</option>
              <option value="show_main">直接拉起主控制台窗口</option>
              <option value="toggle_mini">切换置顶极简悬浮监控卡片</option>
            </select>
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <span style={{ fontSize: 12.5 }}>置顶极简悬浮监控窗（Always-on-Top）</span>
            <label className="nordic-switch">
              <input
                type="checkbox"
                checked={prefs.miniCardEnabled}
                onChange={e => void savePreferences({ miniCardEnabled: e.target.checked }, e.target.checked ? '已开启置顶悬浮监控窗' : '已关闭置顶悬浮监控窗')}
              />
              <span className="nordic-slider" />
            </label>
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <div>
              <div style={{ fontSize: 12.5 }}>允许后台外网探测（更新与纯净度情报）</div>
              <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>关闭后进入零外联隐私模式，不影响代理转发</div>
            </div>
            <label className="nordic-switch">
              <input
                type="checkbox"
                checked={isoSettings?.externalNetworkEnabled ?? true}
                onChange={async e => {
                  const res = await api.updateIsolation({ externalNetworkEnabled: e.target.checked });
                  setIsoSettings(res.settings);
                  await onReloadOverview();
                  onToast(e.target.checked ? '已开启后台外网探测' : '已进入零外联隐私模式');
                }}
              />
              <span className="nordic-slider" />
            </label>
          </div>
        </div>

        <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <div>
              <div className="card-title-sm">Antigravity 账号授权与配额自动刷新</div>
              <div className="card-subtitle-sm">自动适配本机客户端并按设定频率静默刷新官方 5h / 7d 分组配额</div>
            </div>
            <span className={`pill-tag ${oauthDetected ? 'tag-emerald' : 'tag-amber'}`}>
              {oauthDetected ? '✓ 已就绪' : '待检测'}
            </span>
          </div>

          <div style={{ background: 'var(--bg-subtle)', borderRadius: 10, padding: '10px 12px', fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
            <div>当前状态：<strong style={{ color: oauthDetected ? 'var(--accent-emerald-text)' : 'var(--accent-amber-text)' }}>{oauthSourceLabel}</strong></div>
            <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
              首次通过「Google OAuth 授权」或「导入 RT」时将自动匹配并加密缓存于本地保险库，全程经独立出口节点请求，不暴露任何凭据。
            </div>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 10, paddingTop: 2 }}>
            {(() => {
              const activeMins = prefs.accountQuotaRefreshMinutes ?? 5;
              const smartRealtime = prefs.accountQuotaSmartRealtime !== false && activeMins > 0;
              const presetActiveValues = [0, 1, 2, 5, 10, 15, 30];
              const activeModeValue = activeMins === 0 ? '0' : (smartRealtime ? 'smart' : String(activeMins));
              return (
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
                    当前使用中账号配额自动刷新策略
                  </div>
                  <select
                    className="clean-input"
                    value={activeModeValue}
                    onChange={e => {
                      const val = e.target.value;
                      if (val === 'smart') {
                        void savePreferences(
                          { accountQuotaSmartRealtime: true, accountQuotaRefreshMinutes: 5 },
                          '已启用智能准实时刷新（对话结束后数秒自动同步，空闲每 5 分钟巡检）'
                        );
                      } else {
                        const mins = Number(val);
                        void savePreferences(
                          { accountQuotaSmartRealtime: false, accountQuotaRefreshMinutes: mins },
                          mins === 0
                            ? '已关闭当前使用中账号的后台自动刷新'
                            : `已设为每 ${mins} 分钟静默刷新当前使用中账号配额`
                        );
                      }
                    }}
                  >
                    <option value="smart">智能准实时（推荐 · 对话后数秒自动刷新，空闲每 5 分钟巡检）</option>
                    <option value="1">每 1 分钟（高频轮询）</option>
                    <option value="2">每 2 分钟</option>
                    <option value="5">每 5 分钟（均衡轮询）</option>
                    <option value="10">每 10 分钟</option>
                    <option value="15">每 15 分钟</option>
                    <option value="30">每 30 分钟</option>
                    {!smartRealtime && !presetActiveValues.includes(activeMins) && (
                      <option value={String(activeMins)}>自定义：每 {activeMins} 分钟</option>
                    )}
                    <option value="0">关闭自动刷新（仅手动检活时刷新）</option>
                  </select>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4, lineHeight: 1.45 }}>
                    智能准实时仅在激活席位产生真实推理流量后触发（流静默 4s 结算 / 长流 45s 兜底，分平台 30s~60s 防抖冷却，遇 429 自动退避），空闲零额外心跳。
                  </div>
                </div>
              );
            })()}

            {(() => {
              const activeMins = prefs.accountQuotaRefreshMinutes ?? 5;
              const smartRealtime = prefs.accountQuotaSmartRealtime !== false && activeMins > 0;
              const inactiveMins = prefs.inactiveAccountQuotaRefreshMinutes ?? 0;
              const presetInactiveValues = [0, 30, 60, 180, 360, 720, 1440];
              const inactiveModeValue = prefs.accountQuotaRefreshAll ? 'same' : String(inactiveMins);
              const formatInactiveLabel = (m: number) => {
                if (m >= 1440 && m % 1440 === 0) return `${m / 1440} 天`;
                if (m >= 60 && m % 60 === 0) return `${m / 60} 小时`;
                return `${m} 分钟`;
              };
              return (
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
                    非使用中（待命）账号自动刷新周期（串行 800ms 节流）
                  </div>
                  <select
                    className="clean-input"
                    value={inactiveModeValue}
                    onChange={e => {
                      const val = e.target.value;
                      if (val === 'same') {
                        void savePreferences(
                          { accountQuotaRefreshAll: true, inactiveAccountQuotaRefreshMinutes: 0 },
                          '已设为非使用中账号按常规周期全量同步'
                        );
                      } else {
                        const mins = Number(val);
                        void savePreferences(
                          { accountQuotaRefreshAll: false, inactiveAccountQuotaRefreshMinutes: mins },
                          mins === 0
                            ? '已设为非使用中账号仅走 7 天休眠保活'
                            : `已设为非使用中账号每 ${formatInactiveLabel(mins)} 静默同步一次`
                        );
                      }
                    }}
                  >
                    <option value="0">仅 7 天休眠保活（默认 · 最低风控）</option>
                    <option value="30">每 30 分钟</option>
                    <option value="60">每 1 小时（推荐 · 兼顾余量可见与低频安全）</option>
                    <option value="180">每 3 小时</option>
                    <option value="360">每 6 小时</option>
                    <option value="720">每 12 小时</option>
                    <option value="1440">每 24 小时（每天一次）</option>
                    {!prefs.accountQuotaRefreshAll && inactiveMins > 0 && !presetInactiveValues.includes(inactiveMins) && (
                      <option value={String(inactiveMins)}>自定义：每 {formatInactiveLabel(inactiveMins)}</option>
                    )}
                    <option value="same">
                      {activeMins > 0
                        ? (smartRealtime
                            ? `按兜底巡检同频（每 ${activeMins} 分钟 · 不参与实时流量触发）`
                            : `与当前使用中账号同频（每 ${activeMins} 分钟 · 最高频）`)
                        : '与当前使用中账号同频（当前已关闭）'}
                    </option>
                  </select>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4, lineHeight: 1.45 }}>
                    AT 有效期内自动复用令牌不重复换 RT；若多账号共用同一出口 IP，建议选择「每 1 小时」或更低频以降低 429 与关联风险。
                  </div>
                </div>
              );
            })()}
          </div>

          <div>
            <button
              type="button"
              className="btn-link-subtle"
              style={{ fontSize: 12 }}
              onClick={() => setShowAdvancedOAuth(v => !v)}
            >
              {showAdvancedOAuth ? '▾ 收起高级开发者选项' : '▸ 高级开发者选项（自定义 OAuth Client，一般无需填写）'}
            </button>

            {showAdvancedOAuth && (
              <form onSubmit={handleSaveAdvancedOAuth} style={{ marginTop: 10, display: 'flex', flexDirection: 'column', gap: 8 }}>
                <input
                  className="clean-input mono"
                  style={{ height: 30, fontSize: 11.5 }}
                  placeholder="自定义 OAuth Client ID（留空自动探测本机 Antigravity）"
                  value={cfgClientId}
                  onChange={e => setCfgClientId(e.target.value)}
                />
                <input
                  type="password"
                  className="clean-input mono"
                  style={{ height: 30, fontSize: 11.5 }}
                  placeholder={prefs.hasAgyOauthClientSecret ? '已加密保存 Secret（留空沿用）' : '自定义 OAuth Client Secret'}
                  value={cfgClientSecret}
                  onChange={e => setCfgClientSecret(e.target.value)}
                />
                <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
                  {(prefs.agyOauthClientId || prefs.hasAgyOauthClientSecret) && (
                    <button type="button" className="btn-pill btn-soft btn-sm" disabled={savingOAuth} onClick={handleResetAdvancedOAuth}>
                      恢复自动适配
                    </button>
                  )}
                  <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={savingOAuth}>
                    {savingOAuth ? '保存中...' : '保存覆盖'}
                  </button>
                </div>
              </form>
            )}
          </div>
        </div>
      </div>

      {/* 3. 可选外部风控情报 API Key */}
      <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div>
          <div className="card-title-sm">可选纯净度深度情报 Key（默认零 Key 即可正常评估）</div>
          <div className="card-subtitle-sm">
            默认内置 proxycheck.io + 阿里 DoH PTR + PeeringDB + RIPEstat + Spamhaus 零 Key 交叉评分；填入自有 Key 可叠加更细粒度的 FraudScore 与双 ISP 识别
          </div>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 14 }}>
          <div style={{ background: 'var(--bg-subtle)', borderRadius: 11, padding: 12, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <strong style={{ fontSize: 12 }}>IPQualityScore (IPQS) Key</strong>
              <span className={`pill-tag pill-tag--xs ${isoSettings?.hasIpqsApiKey ? 'tag-emerald' : 'tag-neutral'}`}>
                {isoSettings?.hasIpqsApiKey ? '已加密保存' : '未配置'}
              </span>
            </div>
            <div style={{ display: 'flex', gap: 6 }}>
              <input
                className="clean-input mono"
                type="password"
                style={{ height: 30, fontSize: 11.5 }}
                placeholder={isoSettings?.hasIpqsApiKey ? '已保存，输入可替换' : '可选 IPQS API Key'}
                value={ipqsKeyInput}
                onChange={e => setIpqsKeyInput(e.target.value)}
              />
              <button
                type="button"
                className="btn-pill btn-indigo btn-sm"
                disabled={savingIpqs || !ipqsKeyInput.trim()}
                onClick={async () => {
                  setSavingIpqs(true);
                  try {
                    const res = await api.updateIsolation({ ipqsApiKey: ipqsKeyInput.trim() });
                    setIsoSettings(res.settings);
                    setIpqsKeyInput('');
                    await onReloadOverview();
                    onToast('已加密保存 IPQS API Key');
                  } finally {
                    setSavingIpqs(false);
                  }
                }}
              >
                保存
              </button>
              {isoSettings?.hasIpqsApiKey && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={savingIpqs}
                  onClick={async () => {
                    setSavingIpqs(true);
                    try {
                      const res = await api.updateIsolation({ ipqsApiKey: '__CLEAR__' });
                      setIsoSettings(res.settings);
                      await onReloadOverview();
                      onToast('已清除 IPQS API Key');
                    } finally {
                      setSavingIpqs(false);
                    }
                  }}
                >
                  清除
                </button>
              )}
            </div>
          </div>

          <div style={{ background: 'var(--bg-subtle)', borderRadius: 11, padding: 12, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <strong style={{ fontSize: 12 }}>ipapi.is 完整版 Key（双 ISP 识别）</strong>
              <span className={`pill-tag pill-tag--xs ${isoSettings?.hasIpApiIsKey ? 'tag-emerald' : 'tag-neutral'}`}>
                {isoSettings?.hasIpApiIsKey ? '已加密保存' : '未配置'}
              </span>
            </div>
            <div style={{ display: 'flex', gap: 6 }}>
              <input
                className="clean-input mono"
                type="password"
                style={{ height: 30, fontSize: 11.5 }}
                placeholder={isoSettings?.hasIpApiIsKey ? '已保存，输入可替换' : '可选 ipapi.is API Key'}
                value={ipApiIsKeyInput}
                onChange={e => setIpApiIsKeyInput(e.target.value)}
              />
              <button
                type="button"
                className="btn-pill btn-indigo btn-sm"
                disabled={savingIpApiIs || !ipApiIsKeyInput.trim()}
                onClick={async () => {
                  setSavingIpApiIs(true);
                  try {
                    const res = await api.updateIsolation({ ipApiIsKey: ipApiIsKeyInput.trim() });
                    setIsoSettings(res.settings);
                    setIpApiIsKeyInput('');
                    await onReloadOverview();
                    onToast('已加密保存 ipapi.is API Key');
                  } finally {
                    setSavingIpApiIs(false);
                  }
                }}
              >
                保存
              </button>
              {isoSettings?.hasIpApiIsKey && (
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={savingIpApiIs}
                  onClick={async () => {
                    setSavingIpApiIs(true);
                    try {
                      const res = await api.updateIsolation({ ipApiIsKey: '__CLEAR__' });
                      setIsoSettings(res.settings);
                      await onReloadOverview();
                      onToast('已清除 ipapi.is API Key');
                    } finally {
                      setSavingIpApiIs(false);
                    }
                  }}
                >
                  清除
                </button>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* 4. 本地存储维护 & aph CLI */}
      <div className="surface-card surface-card-pad">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 12, flexWrap: 'wrap', gap: 8 }}>
          <div>
            <div className="card-title-sm">本地存储维护 &amp; 独立命令行工具 (<span className="mono">aph</span>)</div>
            <div className="card-subtitle-sm">
              一键清理失效接管备份与临时残片（绝对保留 <span className="mono">state.json / vault.key</span> 与多开隔离目录）
            </div>
          </div>
          <button
            type="button"
            className="btn-pill btn-indigo btn-sm"
            disabled={cleaningStorage}
            onClick={handleCleanupStorage}
          >
            {cleaningStorage ? '清理中...' : '安全清理失效备份与临时文件'}
          </button>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1.4fr', gap: 16 }}>
          <div style={{ background: 'var(--bg-subtle)', borderRadius: 12, padding: 14, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12 }}>
              <span style={{ color: 'var(--text-muted)' }}>配置根目录</span>
              <span className="mono" style={{ fontSize: 11 }}>{storageStats?.hubDir ?? '~/.agent-proxy-hub'}</span>
            </div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(4, 1fr)', gap: 8, marginTop: 4 }}>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>总占用</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{formatBytes(storageStats?.totalBytes ?? 0)}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>备份文件</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.takeoverBackupCount ?? 0}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>临时残片</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.tempFileCount ?? 0}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>多开目录</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.profileCount ?? 0}</div>
              </div>
            </div>
          </div>

          <div className="code-surface" style={{ fontSize: 11.5, padding: '10px 14px' }}>
            {`# aph 自动化命令行工具（支持 --json 输出，自动绕过外部系统代理）\naph status --json\naph bind cursor <nodeId> --fallback <backupNodeId>\naph takeover windsurf on && aph verify --all`}
          </div>
        </div>
      </div>
    </div>
  );
};
