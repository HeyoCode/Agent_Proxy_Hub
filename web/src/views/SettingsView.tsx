import React, { useEffect, useMemo, useState } from 'react';
import {
  HubUiPreferences,
  IsolationSettings,
  StorageStatsDto,
  api,
  formatBytes
} from '../api';
import { CustomSelect } from '../components/CustomSelect';
import { GlobeGuardIcon } from '../components/Icons';
import {
  LANGUAGE_LABELS,
  detectBrowserLocale,
  useI18n,
  type LanguagePreference
} from '../i18n';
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
  const {
    t,
    tp,
    preference,
    setLanguage,
    formatDateTime,
    translateBackend
  } = useI18n();

  const [prefs, setPrefs] = useState<HubUiPreferences>({
    closeAction: 'minimize_to_tray',
    trayLeftClickAction: 'toggle_flyout',
    miniCardEnabled: false,
    webDavSyncAccounts: false,
    language: preference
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
  const [oauthLoaded, setOauthLoaded] = useState<boolean>(false);
  const [oauthDetected, setOauthDetected] = useState<boolean>(false);
  const [oauthSourceRaw, setOauthSourceRaw] = useState<string | null>(null);
  const [showAdvancedOAuth, setShowAdvancedOAuth] = useState(false);
  const [cfgClientId, setCfgClientId] = useState('');
  const [cfgClientSecret, setCfgClientSecret] = useState('');
  const [savingOAuth, setSavingOAuth] = useState(false);

  // 可选外部风控情报 Key
  const [ipqsKeyInput, setIpqsKeyInput] = useState('');
  const [savingIpqs, setSavingIpqs] = useState(false);
  const [ipApiIsKeyInput, setIpApiIsKeyInput] = useState('');
  const [savingIpApiIs, setSavingIpApiIs] = useState(false);

  const languageOptions = useMemo(() => [
    {
      value: 'system',
      label: t('common.lang.systemWithResolved', { lang: LANGUAGE_LABELS[detectBrowserLocale()] }),
      tag: 'AUTO'
    },
    { value: 'zh-CN', label: LANGUAGE_LABELS['zh-CN'], tag: 'ZH' },
    { value: 'en', label: LANGUAGE_LABELS.en, tag: 'EN' },
    { value: 'ru', label: LANGUAGE_LABELS.ru, tag: 'RU' }
  ], [t]);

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
      setOauthLoaded(true);
      setOauthDetected(Boolean(agyRes.oauthConfigured));
      setOauthSourceRaw(agyRes.oauthSourceLabel ?? null);
    }
  }

  useEffect(() => {
    void loadAll();
  }, []);

  async function handleChangeLanguage(val: string) {
    const next = val as LanguagePreference;
    await setLanguage(next);
    setPrefs(prev => ({ ...prev, language: next }));
    const label =
      next === 'system'
        ? t('common.lang.systemWithResolved', { lang: LANGUAGE_LABELS[detectBrowserLocale()] })
        : LANGUAGE_LABELS[next];
    onToast(t('common.lang.switchedToast', { label }));
  }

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
      onToast(t('usageSettings.settings.webdav.savedToast'));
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
      onToast(translateBackend(res.message));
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
      onToast(translateBackend(res.message));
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
      onToast(translateBackend(res.message));
    } finally {
      setWdBusy(false);
    }
  }

  async function handleCleanupStorage() {
    setCleaningStorage(true);
    try {
      const res = await api.cleanupMaintenance();
      setStorageStats(res.stats);
      onToast(translateBackend(res.message));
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
      onToast(t('usageSettings.settings.oauth.savedCustomToast'));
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
      onToast(t('usageSettings.settings.oauth.resetAutoToast'));
    } finally {
      setSavingOAuth(false);
    }
  }

  const oauthStatusText = !oauthLoaded
    ? t('usageSettings.settings.oauth.detecting')
    : oauthSourceRaw
      ? translateBackend(oauthSourceRaw)
      : oauthDetected
        ? t('usageSettings.settings.oauth.autoDetectedFallback')
        : t('usageSettings.settings.oauth.notDetectedFallback');

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 16 }}>
      {/* 1. WebDAV 跨机器加密同步（置顶最易查找） */}
      <div className="surface-card surface-card-pad">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 12, flexWrap: 'wrap', gap: 8 }}>
          <div>
            <div className="card-title-sm">{t('usageSettings.settings.webdav.title')}</div>
            <div className="card-subtitle-sm">
              {t('usageSettings.settings.webdav.subtitle')}
            </div>
          </div>
          {prefs.lastWebDavSyncAt && (
            <span className="pill-tag tag-emerald num">
              {t('usageSettings.settings.webdav.lastSynced', { time: formatDateTime(prefs.lastWebDavSyncAt) })}
            </span>
          )}
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div style={{ display: 'grid', gridTemplateColumns: '1.5fr 1fr', gap: 10 }}>
            <input
              className="clean-input mono"
              placeholder={t('usageSettings.settings.webdav.urlPlaceholder')}
              value={privacyMode && wdUrl ? maskGeneric(wdUrl, true) : wdUrl}
              readOnly={privacyMode}
              onChange={e => setWdUrl(e.target.value)}
            />
            <input
              className="clean-input"
              placeholder={t('usageSettings.settings.webdav.usernamePlaceholder')}
              value={privacyMode && wdUser ? maskGeneric(wdUser, true) : wdUser}
              readOnly={privacyMode}
              onChange={e => setWdUser(e.target.value)}
            />
          </div>

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
            <input
              type="password"
              className="clean-input"
              placeholder={
                prefs.hasWebDavPassword
                  ? t('usageSettings.settings.webdav.passwordSavedPlaceholder')
                  : t('usageSettings.settings.webdav.passwordPlaceholder')
              }
              value={wdPass}
              onChange={e => setWdPass(e.target.value)}
            />
            <input
              type="password"
              className="clean-input"
              placeholder={
                prefs.hasSyncPassphrase
                  ? t('usageSettings.settings.webdav.passphraseSavedPlaceholder')
                  : t('usageSettings.settings.webdav.passphrasePlaceholder')
              }
              value={wdPhrase}
              onChange={e => setWdPhrase(e.target.value)}
            />
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: 10, paddingTop: 4 }}>
            <label className="agy-inline-switch" title={t('usageSettings.settings.webdav.syncAccountsTitle')}>
              <input
                type="checkbox"
                checked={Boolean(prefs.webDavSyncAccounts)}
                onChange={e =>
                  void savePreferences(
                    { webDavSyncAccounts: e.target.checked },
                    e.target.checked
                      ? t('usageSettings.settings.webdav.syncAccountsEnabledToast')
                      : t('usageSettings.settings.webdav.syncAccountsDisabledToast')
                  )
                }
              />
              <span>{t('usageSettings.settings.webdav.syncAccountsLabel')}</span>
            </label>

            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handleSaveWebDavMeta}>
                {t('usageSettings.settings.webdav.saveConfigBtn')}
              </button>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handleTestWebDav}>
                {t('usageSettings.settings.webdav.testConnBtn')}
              </button>
              <button type="button" className="btn-pill btn-indigo btn-sm" disabled={wdBusy} onClick={handlePushWebDav}>
                {t('usageSettings.settings.webdav.pushEncryptedBtn')}
              </button>
              <button type="button" className="btn-pill btn-soft btn-sm" disabled={wdBusy} onClick={handlePullWebDav}>
                {t('usageSettings.settings.webdav.pullDecryptBtn')}
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* 2. 界面与桌面行为 & Antigravity 授权自动适配（双列卡片） */}
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 16, alignItems: 'start' }}>
        <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div className="card-title-sm">{t('usageSettings.settings.desktop.title')}</div>
            <div className="card-subtitle-sm">{t('usageSettings.settings.desktop.subtitle')}</div>
          </div>

          {/* 四态界面语言选择器（跟随系统 / 简体中文 / English / Русский） */}
          <div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('common.lang.switchTitle')}
            </div>
            <CustomSelect
              variant="light"
              value={preference}
              options={languageOptions}
              prefixIcon={<GlobeGuardIcon size={13} />}
              ariaLabel={t('common.lang.switchTitle')}
              style={{ width: '100%' }}
              onChange={val => void handleChangeLanguage(val)}
            />
            <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4, lineHeight: 1.45 }}>
              {t('usageSettings.settings.desktop.languageHint')}
            </div>
          </div>

          <div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('usageSettings.settings.desktop.closeActionLabel')}
            </div>
            <select
              className="clean-input"
              value={prefs.closeAction}
              onChange={e =>
                void savePreferences(
                  { closeAction: e.target.value as 'minimize_to_tray' | 'exit' },
                  t('usageSettings.settings.desktop.closeActionUpdatedToast')
                )
              }
            >
              <option value="minimize_to_tray">{t('usageSettings.settings.desktop.closeMinimize')}</option>
              <option value="exit">{t('usageSettings.settings.desktop.closeExit')}</option>
            </select>
          </div>

          <div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('usageSettings.settings.desktop.trayClickLabel')}
            </div>
            <select
              className="clean-input"
              value={prefs.trayLeftClickAction}
              onChange={e =>
                void savePreferences(
                  { trayLeftClickAction: e.target.value as 'toggle_flyout' | 'show_main' | 'toggle_mini' },
                  t('usageSettings.settings.desktop.trayClickUpdatedToast')
                )
              }
            >
              <option value="toggle_flyout">{t('usageSettings.settings.desktop.trayToggleFlyout')}</option>
              <option value="show_main">{t('usageSettings.settings.desktop.trayShowMain')}</option>
              <option value="toggle_mini">{t('usageSettings.settings.desktop.trayToggleMini')}</option>
            </select>
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <span style={{ fontSize: 12.5 }}>{t('usageSettings.settings.desktop.miniCardLabel')}</span>
            <label className="nordic-switch">
              <input
                type="checkbox"
                checked={prefs.miniCardEnabled}
                onChange={e =>
                  void savePreferences(
                    { miniCardEnabled: e.target.checked },
                    e.target.checked
                      ? t('usageSettings.settings.desktop.miniCardOnToast')
                      : t('usageSettings.settings.desktop.miniCardOffToast')
                  )
                }
              />
              <span className="nordic-slider" />
            </label>
          </div>

          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <div>
              <div style={{ fontSize: 12.5 }}>{t('usageSettings.settings.desktop.externalNetLabel')}</div>
              <div style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                {t('usageSettings.settings.desktop.externalNetDesc')}
              </div>
            </div>
            <label className="nordic-switch">
              <input
                type="checkbox"
                checked={isoSettings?.externalNetworkEnabled ?? true}
                onChange={async e => {
                  const res = await api.updateIsolation({ externalNetworkEnabled: e.target.checked });
                  setIsoSettings(res.settings);
                  await onReloadOverview();
                  onToast(
                    e.target.checked
                      ? t('usageSettings.settings.desktop.externalNetOnToast')
                      : t('usageSettings.settings.desktop.externalNetOffToast')
                  );
                }}
              />
              <span className="nordic-slider" />
            </label>
          </div>
        </div>

        <div className="surface-card surface-card-pad" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <div>
              <div className="card-title-sm">{t('usageSettings.settings.oauth.title')}</div>
              <div className="card-subtitle-sm">{t('usageSettings.settings.oauth.subtitle')}</div>
            </div>
            <span className={`pill-tag ${oauthDetected ? 'tag-emerald' : 'tag-amber'}`}>
              {oauthDetected ? t('usageSettings.settings.oauth.readyTag') : t('usageSettings.settings.oauth.pendingTag')}
            </span>
          </div>

          <div style={{ background: 'var(--bg-subtle)', borderRadius: 10, padding: '10px 12px', fontSize: 12, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
            <div>
              {t('usageSettings.settings.oauth.currentStatusLabel')}
              <strong style={{ color: oauthDetected ? 'var(--accent-emerald-text)' : 'var(--accent-amber-text)' }}>
                {oauthStatusText}
              </strong>
            </div>
            <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4 }}>
              {t('usageSettings.settings.oauth.vaultHint')}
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
                    {t('usageSettings.settings.oauth.activePolicyLabel')}
                  </div>
                  <select
                    className="clean-input"
                    value={activeModeValue}
                    onChange={e => {
                      const val = e.target.value;
                      if (val === 'smart') {
                        void savePreferences(
                          { accountQuotaSmartRealtime: true, accountQuotaRefreshMinutes: 5 },
                          t('usageSettings.settings.oauth.activeSmartToast')
                        );
                      } else {
                        const mins = Number(val);
                        void savePreferences(
                          { accountQuotaSmartRealtime: false, accountQuotaRefreshMinutes: mins },
                          mins === 0
                            ? t('usageSettings.settings.oauth.activeDisabledToast')
                            : t('usageSettings.settings.oauth.activeFixedToast', {
                                interval: tp('common.plural.minutes', mins)
                              })
                        );
                      }
                    }}
                  >
                    <option value="smart">{t('usageSettings.settings.oauth.activeOptSmart')}</option>
                    <option value="1">{t('usageSettings.settings.oauth.activeOpt1m')}</option>
                    <option value="2">{t('usageSettings.settings.oauth.activeOpt2m')}</option>
                    <option value="5">{t('usageSettings.settings.oauth.activeOpt5m')}</option>
                    <option value="10">{t('usageSettings.settings.oauth.activeOpt10m')}</option>
                    <option value="15">{t('usageSettings.settings.oauth.activeOpt15m')}</option>
                    <option value="30">{t('usageSettings.settings.oauth.activeOpt30m')}</option>
                    {!smartRealtime && !presetActiveValues.includes(activeMins) && (
                      <option value={String(activeMins)}>
                        {t('usageSettings.settings.oauth.activeOptCustom', {
                          interval: tp('common.plural.minutes', activeMins)
                        })}
                      </option>
                    )}
                    <option value="0">{t('usageSettings.settings.oauth.activeOptDisabled')}</option>
                  </select>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4, lineHeight: 1.45 }}>
                    {t('usageSettings.settings.oauth.activePolicyHint')}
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
                if (m >= 1440 && m % 1440 === 0) return tp('common.plural.days', m / 1440);
                if (m >= 60 && m % 60 === 0) return tp('common.plural.hours', m / 60);
                return tp('common.plural.minutes', m);
              };
              return (
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginBottom: 4 }}>
                    {t('usageSettings.settings.oauth.inactivePolicyLabel')}
                  </div>
                  <select
                    className="clean-input"
                    value={inactiveModeValue}
                    onChange={e => {
                      const val = e.target.value;
                      if (val === 'same') {
                        void savePreferences(
                          { accountQuotaRefreshAll: true, inactiveAccountQuotaRefreshMinutes: 0 },
                          t('usageSettings.settings.oauth.inactiveSameToast')
                        );
                      } else {
                        const mins = Number(val);
                        void savePreferences(
                          { accountQuotaRefreshAll: false, inactiveAccountQuotaRefreshMinutes: mins },
                          mins === 0
                            ? t('usageSettings.settings.oauth.inactiveSleepToast')
                            : t('usageSettings.settings.oauth.inactiveIntervalToast', {
                                interval: formatInactiveLabel(mins)
                              })
                        );
                      }
                    }}
                  >
                    <option value="0">{t('usageSettings.settings.oauth.inactiveOptSleep')}</option>
                    <option value="30">{t('usageSettings.settings.oauth.inactiveOpt30m')}</option>
                    <option value="60">{t('usageSettings.settings.oauth.inactiveOpt1h')}</option>
                    <option value="180">{t('usageSettings.settings.oauth.inactiveOpt3h')}</option>
                    <option value="360">{t('usageSettings.settings.oauth.inactiveOpt6h')}</option>
                    <option value="720">{t('usageSettings.settings.oauth.inactiveOpt12h')}</option>
                    <option value="1440">{t('usageSettings.settings.oauth.inactiveOpt24h')}</option>
                    {!prefs.accountQuotaRefreshAll && inactiveMins > 0 && !presetInactiveValues.includes(inactiveMins) && (
                      <option value={String(inactiveMins)}>
                        {t('usageSettings.settings.oauth.inactiveOptCustom', {
                          interval: formatInactiveLabel(inactiveMins)
                        })}
                      </option>
                    )}
                    <option value="same">
                      {activeMins > 0
                        ? (smartRealtime
                            ? t('usageSettings.settings.oauth.inactiveOptSameSmart', {
                                interval: tp('common.plural.minutes', activeMins)
                              })
                            : t('usageSettings.settings.oauth.inactiveOptSameFixed', {
                                interval: tp('common.plural.minutes', activeMins)
                              }))
                        : t('usageSettings.settings.oauth.inactiveOptSameDisabled')}
                    </option>
                  </select>
                  <div style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 4, lineHeight: 1.45 }}>
                    {t('usageSettings.settings.oauth.inactivePolicyHint')}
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
              {showAdvancedOAuth
                ? t('usageSettings.settings.oauth.advancedHideBtn')
                : t('usageSettings.settings.oauth.advancedShowBtn')}
            </button>

            {showAdvancedOAuth && (
              <form onSubmit={handleSaveAdvancedOAuth} style={{ marginTop: 10, display: 'flex', flexDirection: 'column', gap: 8 }}>
                <input
                  className="clean-input mono"
                  style={{ height: 30, fontSize: 11.5 }}
                  placeholder={t('usageSettings.settings.oauth.clientIdPlaceholder')}
                  value={cfgClientId}
                  onChange={e => setCfgClientId(e.target.value)}
                />
                <input
                  type="password"
                  className="clean-input mono"
                  style={{ height: 30, fontSize: 11.5 }}
                  placeholder={
                    prefs.hasAgyOauthClientSecret
                      ? t('usageSettings.settings.oauth.clientSecretSavedPlaceholder')
                      : t('usageSettings.settings.oauth.clientSecretPlaceholder')
                  }
                  value={cfgClientSecret}
                  onChange={e => setCfgClientSecret(e.target.value)}
                />
                <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
                  {(prefs.agyOauthClientId || prefs.hasAgyOauthClientSecret) && (
                    <button type="button" className="btn-pill btn-soft btn-sm" disabled={savingOAuth} onClick={handleResetAdvancedOAuth}>
                      {t('usageSettings.settings.oauth.resetAutoBtn')}
                    </button>
                  )}
                  <button type="submit" className="btn-pill btn-indigo btn-sm" disabled={savingOAuth}>
                    {savingOAuth
                      ? t('usageSettings.settings.oauth.saving')
                      : t('usageSettings.settings.oauth.saveOverrideBtn')}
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
          <div className="card-title-sm">{t('usageSettings.settings.purityKeys.title')}</div>
          <div className="card-subtitle-sm">
            {t('usageSettings.settings.purityKeys.subtitle')}
          </div>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 14 }}>
          <div style={{ background: 'var(--bg-subtle)', borderRadius: 11, padding: 12, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <strong style={{ fontSize: 12 }}>{t('usageSettings.settings.purityKeys.ipqsTitle')}</strong>
              <span className={`pill-tag pill-tag--xs ${isoSettings?.hasIpqsApiKey ? 'tag-emerald' : 'tag-neutral'}`}>
                {isoSettings?.hasIpqsApiKey
                  ? t('usageSettings.settings.purityKeys.savedTag')
                  : t('usageSettings.settings.purityKeys.notConfiguredTag')}
              </span>
            </div>
            <div style={{ display: 'flex', gap: 6 }}>
              <input
                className="clean-input mono"
                type="password"
                style={{ height: 30, fontSize: 11.5 }}
                placeholder={
                  isoSettings?.hasIpqsApiKey
                    ? t('usageSettings.settings.purityKeys.savedReplacePlaceholder')
                    : t('usageSettings.settings.purityKeys.ipqsPlaceholder')
                }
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
                    onToast(t('usageSettings.settings.purityKeys.ipqsSavedToast'));
                  } finally {
                    setSavingIpqs(false);
                  }
                }}
              >
                {t('common.actions.save')}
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
                      onToast(t('usageSettings.settings.purityKeys.ipqsClearedToast'));
                    } finally {
                      setSavingIpqs(false);
                    }
                  }}
                >
                  {t('usageSettings.settings.purityKeys.clearBtn')}
                </button>
              )}
            </div>
          </div>

          <div style={{ background: 'var(--bg-subtle)', borderRadius: 11, padding: 12, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <strong style={{ fontSize: 12 }}>{t('usageSettings.settings.purityKeys.ipApiIsTitle')}</strong>
              <span className={`pill-tag pill-tag--xs ${isoSettings?.hasIpApiIsKey ? 'tag-emerald' : 'tag-neutral'}`}>
                {isoSettings?.hasIpApiIsKey
                  ? t('usageSettings.settings.purityKeys.savedTag')
                  : t('usageSettings.settings.purityKeys.notConfiguredTag')}
              </span>
            </div>
            <div style={{ display: 'flex', gap: 6 }}>
              <input
                className="clean-input mono"
                type="password"
                style={{ height: 30, fontSize: 11.5 }}
                placeholder={
                  isoSettings?.hasIpApiIsKey
                    ? t('usageSettings.settings.purityKeys.savedReplacePlaceholder')
                    : t('usageSettings.settings.purityKeys.ipApiIsPlaceholder')
                }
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
                    onToast(t('usageSettings.settings.purityKeys.ipApiIsSavedToast'));
                  } finally {
                    setSavingIpApiIs(false);
                  }
                }}
              >
                {t('common.actions.save')}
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
                      onToast(t('usageSettings.settings.purityKeys.ipApiIsClearedToast'));
                    } finally {
                      setSavingIpApiIs(false);
                    }
                  }}
                >
                  {t('usageSettings.settings.purityKeys.clearBtn')}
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
            <div className="card-title-sm">
              {t('usageSettings.settings.storage.title')} (<span className="mono">aph</span>)
            </div>
            <div className="card-subtitle-sm">
              {t('usageSettings.settings.storage.subtitlePrefix')}
              <span className="mono">state.json / vault.key</span>
              {t('usageSettings.settings.storage.subtitleSuffix')}
            </div>
          </div>
          <button
            type="button"
            className="btn-pill btn-indigo btn-sm"
            disabled={cleaningStorage}
            onClick={handleCleanupStorage}
          >
            {cleaningStorage
              ? t('usageSettings.settings.storage.cleaning')
              : t('usageSettings.settings.storage.cleanupBtn')}
          </button>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1.4fr', gap: 16 }}>
          <div style={{ background: 'var(--bg-subtle)', borderRadius: 12, padding: 14, display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12 }}>
              <span style={{ color: 'var(--text-muted)' }}>{t('usageSettings.settings.storage.hubDirLabel')}</span>
              <span className="mono" style={{ fontSize: 11 }}>{storageStats?.hubDir ?? '~/.agent-proxy-hub'}</span>
            </div>
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(4, 1fr)', gap: 8, marginTop: 4 }}>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('usageSettings.settings.storage.totalBytesLabel')}</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{formatBytes(storageStats?.totalBytes ?? 0)}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('usageSettings.settings.storage.backupFilesLabel')}</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.takeoverBackupCount ?? 0}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('usageSettings.settings.storage.tempFilesLabel')}</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.tempFileCount ?? 0}</div>
              </div>
              <div>
                <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('usageSettings.settings.storage.profilesLabel')}</div>
                <div className="num" style={{ fontWeight: 700, fontSize: 13 }}>{storageStats?.profileCount ?? 0}</div>
              </div>
            </div>
          </div>

          <div className="code-surface" style={{ fontSize: 11.5, padding: '10px 14px' }}>
            {`${t('usageSettings.settings.storage.cliComment')}\naph status --json\naph bind cursor <nodeId> --fallback <backupNodeId>\naph takeover windsurf on && aph verify --all`}
          </div>
        </div>
      </div>
    </div>
  );
};
