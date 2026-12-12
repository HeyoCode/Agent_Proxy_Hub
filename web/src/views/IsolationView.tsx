import React, { useEffect, useState } from 'react';
import {
  IsolationSettings,
  NetworkAdapterInfo,
  SidecarEngineStatus,
  api
} from '../api';
import { RefreshSpinIcon } from '../components/Icons';
import { useI18n } from '../i18n';
import { maskIp } from '../privacy';

interface Props {
  privacyMode: boolean;
  onReloadOverview: () => Promise<void>;
  onOpenSettings?: () => void;
  onToast: (msg: string) => void;
}

export const IsolationView: React.FC<Props> = React.memo(({ privacyMode, onReloadOverview, onOpenSettings, onToast }) => {
  const { t, tp, locale, translateBackend } = useI18n();
  const [settings, setSettings] = useState<IsolationSettings | null>(null);
  const [adapters, setAdapters] = useState<NetworkAdapterInfo[]>([]);
  const [sidecar, setSidecar] = useState<SidecarEngineStatus | null>(null);
  const [installingSb, setInstallingSb] = useState(false);
  const [downloadProxy, setDownloadProxy] = useState('');
  const [customPathInput, setCustomPathInput] = useState('');
  const [importPkgPath, setImportPkgPath] = useState('');
  const [importSha256, setImportSha256] = useState('');
  const [importingSb, setImportingSb] = useState(false);

  function formatExclusionReason(adapter: NetworkAdapterInfo): string {
    const raw = adapter.exclusionReason;
    if (!raw) return t('appsIsolation.nic.virtualAdapterFallback');
    if (locale === 'zh-CN') return raw;
    const translated = translateBackend(raw);
    if (!/[\u4e00-\u9fff]/.test(translated)) return translated;
    const combined = `${adapter.name} ${adapter.description}`.toLowerCase();
    const isProxyTunnel =
      combined.includes('clash') ||
      combined.includes('mihomo') ||
      combined.includes('wintun') ||
      combined.includes('meta') ||
      Boolean(adapter.iPv4Address?.startsWith('198.18.'));
    return isProxyTunnel
      ? t('appsIsolation.nic.exclusionProxyTunnel')
      : t('appsIsolation.nic.exclusionVirtualAdapter');
  }

  async function load() {
    const res = await api.getIsolation();
    setSettings(res.settings);
    setAdapters(res.adapters);
    if (res.sidecarEngine) setSidecar(res.sidecarEngine);
    setCustomPathInput(res.settings.customSingBoxPath ?? '');
  }

  async function handleImportOfflineSingBox() {
    if (!importPkgPath.trim() || importingSb) return;
    setImportingSb(true);
    try {
      const res = await api.importSingBox(importPkgPath.trim(), importSha256.trim() || undefined);
      setSidecar(res.status);
      await onReloadOverview();
      onToast(translateBackend(res.message));
      if (res.ok) {
        setImportPkgPath('');
        setImportSha256('');
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.sidecar.toastImportFailed'));
    } finally {
      setImportingSb(false);
    }
  }

  async function handleInstallSingBox() {
    setInstallingSb(true);
    try {
      onToast(t('appsIsolation.sidecar.toastInstalling'));
      const res = await api.installSingBox(downloadProxy.trim() || undefined);
      setSidecar(res.status);
      await onReloadOverview();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.sidecar.toastInstallFailed'));
    } finally {
      setInstallingSb(false);
    }
  }

  async function handleSaveSingBoxPath() {
    try {
      const res = await api.setSingBoxPath(customPathInput.trim());
      setSidecar(res.status);
      await onReloadOverview();
      onToast(translateBackend(res.message));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('appsIsolation.sidecar.toastPathFailed'));
    }
  }

  async function handleStopSingBox() {
    const res = await api.stopSingBox();
    setSidecar(res.status);
    await onReloadOverview();
    onToast(translateBackend(res.message));
  }

  useEffect(() => {
    void load();
  }, []);

  async function handleSelectNic(id: string) {
    const res = await api.updateIsolation({ lockedPhysicalNicId: id });
    setSettings(res.settings);
    setAdapters(res.adapters);
    await onReloadOverview();
    onToast(t('appsIsolation.nic.switchedToast'));
  }

  async function handleRescan() {
    const res = await api.rescanNics();
    setAdapters(res.adapters);
    await onReloadOverview();
    onToast(tp('appsIsolation.nic.rescanToast', res.adapters.length));
  }

  async function updateToggle(patch: Partial<IsolationSettings>, label: string) {
    const res = await api.updateIsolation(patch);
    setSettings(res.settings);
    await onReloadOverview();
    onToast(t('appsIsolation.guards.updatedToast', { label }));
  }

  const physicalNics = adapters.filter(a => !a.isVirtualOrTunnel);
  const virtualNics = adapters.filter(a => a.isVirtualOrTunnel);

  return (
    <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 18, alignItems: 'start' }}>
      <div className="surface-card surface-card-pad">
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 4 }}>
          <span className="card-title-sm">{t('appsIsolation.nic.title')}</span>
          <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleRescan}>{t('appsIsolation.nic.rescanBtn')}</button>
        </div>
        <div className="card-subtitle-sm" style={{ marginBottom: 14 }}>
          {t('appsIsolation.nic.subtitle')}
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          {physicalNics.map(nic => (
            <div
              key={nic.id}
              onClick={() => nic.status === 'Up' && handleSelectNic(nic.id)}
              style={{
                cursor: nic.status === 'Up' ? 'pointer' : 'default',
                borderRadius: 12,
                padding: '12px 14px',
                background: nic.isSelected ? 'var(--accent-indigo-soft)' : 'var(--bg-subtle)',
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: 10,
                transition: 'background 0.15s ease'
              }}
            >
              <div style={{ minWidth: 0 }}>
                <div style={{ fontWeight: 600, fontSize: 12.5 }}>{nic.name} · {nic.description}</div>
                <div className="num" style={{ fontSize: 11, color: 'var(--text-secondary)', marginTop: 2 }}>
                  {t('appsIsolation.nic.indexLabel', { index: nic.interfaceIndex })} · {nic.iPv4Address ? maskIp(nic.iPv4Address, privacyMode) : t('appsIsolation.nic.noIpv4')} · {t('appsIsolation.nic.gatewayLabel', { gw: nic.gatewayAddress ? maskIp(nic.gatewayAddress, privacyMode) : t('appsIsolation.nic.noGateway') })}
                  {nic.iPv6Address ? ` · IPv6 ${maskIp(nic.iPv6Address, privacyMode)}` : ''}
                </div>
              </div>
              <span className={`pill-tag ${nic.isSelected ? 'tag-indigo' : 'tag-neutral'}`}>
                {nic.isSelected
                  ? t('appsIsolation.nic.badgeLocked')
                  : (nic.status === 'Up' ? t('appsIsolation.nic.badgeClickSwitch') : t('appsIsolation.nic.badgeDisconnected'))}
              </span>
            </div>
          ))}

          {virtualNics.map(v => (
            <div
              key={v.id}
              style={{
                borderRadius: 12,
                padding: '11px 14px',
                background: 'var(--bg-subtle)',
                opacity: 0.78,
                display: 'flex',
                justifyContent: 'space-between',
                alignItems: 'center',
                gap: 10
              }}
            >
              <div style={{ minWidth: 0 }}>
                <div style={{ fontWeight: 600, fontSize: 12.5 }}>{v.name} · {v.description}</div>
                <div className="num" style={{ fontSize: 11, color: 'var(--text-secondary)', marginTop: 2 }}>
                  {t('appsIsolation.nic.indexLabel', { index: v.interfaceIndex })} · {v.iPv4Address ? maskIp(v.iPv4Address, privacyMode) : '—'} · {formatExclusionReason(v)}
                </div>
              </div>
              <span className="pill-tag tag-amber">{t('appsIsolation.nic.badgeExcluded')}</span>
            </div>
          ))}
        </div>
      </div>

      <div className="surface-card">
        <div style={{ padding: '18px 20px 14px' }}>
          <div className="card-title-sm">{t('appsIsolation.guards.title')}</div>
          <div className="card-subtitle-sm" style={{ marginTop: 2 }}>{t('appsIsolation.guards.subtitle')}</div>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.sniTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>{t('appsIsolation.guards.sniDesc')}</div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.sniLabel')}
              checked={settings?.tlsSniRecoveryEnabled ?? true}
              onChange={e => updateToggle({ tlsSniRecoveryEnabled: e.target.checked }, t('appsIsolation.guards.sniLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.remoteDnsTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>{t('appsIsolation.guards.remoteDnsDesc')}</div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.remoteDnsLabel')}
              checked={settings?.forceRemoteDns ?? true}
              onChange={e => updateToggle({ forceRemoteDns: e.target.checked }, t('appsIsolation.guards.remoteDnsLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.directDohTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>
              {t('appsIsolation.guards.directDohDesc', { server: settings?.dohServerIp ?? '223.5.5.5' })}
            </div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.directDohLabel')}
              checked={settings?.directPhysicalDohEnabled ?? true}
              onChange={e => updateToggle({ directPhysicalDohEnabled: e.target.checked }, t('appsIsolation.guards.directDohLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.killSwitchTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>{t('appsIsolation.guards.killSwitchDesc')}</div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.killSwitchLabel')}
              checked={settings?.globalKillSwitch ?? true}
              onChange={e => updateToggle({ globalKillSwitch: e.target.checked }, t('appsIsolation.guards.killSwitchLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.ipv6Title')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>
              {t('appsIsolation.guards.ipv6Desc')}
            </div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.ipv6Label')}
              checked={settings?.enableIpv6 ?? false}
              onChange={e => updateToggle({ enableIpv6: e.target.checked }, t('appsIsolation.guards.ipv6Label'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.webrtcTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>
              {t('appsIsolation.guards.webrtcDescBefore')}<span className="mono">disable_non_proxied_udp</span>{t('appsIsolation.guards.webrtcDescAfter')}
            </div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.webrtcLabel')}
              checked={settings?.injectWebRtcGuard ?? true}
              onChange={e => updateToggle({ injectWebRtcGuard: e.target.checked }, t('appsIsolation.guards.webrtcLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
        <div className="soft-divider" />

        <div style={{ padding: '14px 20px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
          <div>
            <div style={{ fontWeight: 600, fontSize: 13 }}>{t('appsIsolation.guards.tzTitle')}</div>
            <div style={{ fontSize: 11.5, color: 'var(--text-muted)', marginTop: 2 }}>
              {t('appsIsolation.guards.tzDescBefore')}<span className="mono">TZ</span>{t('appsIsolation.guards.tzDescAfter')}
            </div>
          </div>
          <label className="nordic-switch">
            <input
              type="checkbox"
              aria-label={t('appsIsolation.guards.tzLabel')}
              checked={settings?.alignExitTimezoneOnLaunch ?? false}
              onChange={e => updateToggle({ alignExitTimezoneOnLaunch: e.target.checked }, t('appsIsolation.guards.tzLabel'))}
            />
            <span className="nordic-slider" />
          </label>
        </div>
      </div>

      {/* L2 sing-box 现代高抗干扰协议扩展引擎卡片（跨两列展示） */}
      <div className="surface-card surface-card-pad" style={{ gridColumn: 'span 2' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
          <div>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <span className="card-title-sm">{t('appsIsolation.sidecar.title')}</span>
              <span className={`pill-tag ${sidecar?.installed ? 'tag-emerald' : 'tag-amber'}`}>
                {sidecar?.installed
                  ? (sidecar.version
                      ? t('appsIsolation.sidecar.installedWithVer', { version: sidecar.version })
                      : t('appsIsolation.sidecar.installedPlain'))
                  : t('appsIsolation.sidecar.notInstalled')}
              </span>
              <span className={`pill-tag ${sidecar?.running ? 'tag-indigo' : 'tag-neutral'}`}>
                {sidecar?.running
                  ? tp('appsIsolation.sidecar.runningBadge', sidecar.activeL2NodeCount, {
                      iface: sidecar.boundInterface ?? t('appsIsolation.sidecar.boundAuto')
                    })
                  : t('appsIsolation.sidecar.standbyBadge')}
              </span>
            </div>
            <div className="card-subtitle-sm" style={{ marginTop: 4 }}>
              {t('appsIsolation.sidecar.descBefore')}<span className="mono">VLESS Reality / Hysteria2 / TUIC / WireGuard</span>{t('appsIsolation.sidecar.descMiddle')}<span className="mono">bind_interface</span>{t('appsIsolation.sidecar.descAfter')}
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button
              type="button"
              className="btn-pill btn-indigo btn-sm"
              disabled={installingSb}
              onClick={handleInstallSingBox}
            >
              <RefreshSpinIcon size={12} spinning={installingSb} />
              <span>
                {installingSb
                  ? t('appsIsolation.sidecar.installingBtn')
                  : (sidecar?.installed ? t('appsIsolation.sidecar.updateCoreBtn') : t('appsIsolation.sidecar.installCoreBtn'))}
              </span>
            </button>
            {sidecar?.running && (
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleStopSingBox}>
                {t('appsIsolation.sidecar.stopBtn')}
              </button>
            )}
          </div>
        </div>

        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1.35fr', gap: 12, marginTop: 14 }}>
          <div>
            <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('appsIsolation.sidecar.downloadProxyLabel')}
            </div>
            <input
              className="clean-input mono"
              placeholder={t('appsIsolation.sidecar.downloadProxyPlaceholder')}
              value={downloadProxy}
              onChange={e => setDownloadProxy(e.target.value)}
            />
          </div>
          <div>
            <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('appsIsolation.sidecar.customPathLabel')}
            </div>
            <div style={{ display: 'flex', gap: 8 }}>
              <input
                className="clean-input mono"
                placeholder={sidecar?.binaryPath ?? t('appsIsolation.sidecar.customPathPlaceholder')}
                value={customPathInput}
                onChange={e => setCustomPathInput(e.target.value)}
              />
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleSaveSingBoxPath}>
                {t('appsIsolation.sidecar.savePathBtn')}
              </button>
            </div>
          </div>
        </div>

        {sidecar?.binarySha256 && (
          <div style={{ marginTop: 10, fontSize: 11, color: 'var(--text-muted)' }}>
            {t('appsIsolation.sidecar.sha256Prefix')}<span className="mono">{sidecar.binarySha256}</span>
          </div>
        )}

        <div style={{ display: 'grid', gridTemplateColumns: '1.2fr 1fr auto', gap: 10, marginTop: 12, alignItems: 'end' }}>
          <div>
            <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('appsIsolation.sidecar.offlineImportLabel')}
            </div>
            <input
              className="clean-input mono"
              placeholder={t('appsIsolation.sidecar.offlineImportPlaceholder')}
              value={importPkgPath}
              onChange={e => setImportPkgPath(e.target.value)}
            />
          </div>
          <div>
            <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 4 }}>
              {t('appsIsolation.sidecar.expectedShaLabel')}
            </div>
            <input
              className="clean-input mono"
              placeholder={t('appsIsolation.sidecar.expectedShaPlaceholder')}
              value={importSha256}
              onChange={e => setImportSha256(e.target.value)}
            />
          </div>
          <button
            type="button"
            className="btn-pill btn-indigo btn-sm"
            style={{ height: 34 }}
            disabled={importingSb || !importPkgPath.trim()}
            onClick={handleImportOfflineSingBox}
          >
            {importingSb ? t('appsIsolation.sidecar.importingBtn') : t('appsIsolation.sidecar.importBtn')}
          </button>
        </div>

        {sidecar?.lastError && (
          <div style={{ marginTop: 10, fontSize: 11.5, color: 'var(--accent-coral-text)' }}>
            {t('appsIsolation.sidecar.lastErrorPrefix')}{translateBackend(sidecar.lastError)}
          </div>
        )}
      </div>

      {onOpenSettings && (
        <div
          className="surface-card surface-card-pad"
          style={{
            gridColumn: 'span 2',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
            padding: '12px 18px'
          }}
        >
          <span style={{ fontSize: 12.5, color: 'var(--text-secondary)' }}>
            {t('appsIsolation.settingsBanner.text')}
          </span>
          <button type="button" className="btn-pill btn-soft btn-sm" onClick={onOpenSettings}>
            {t('appsIsolation.settingsBanner.goSettingsBtn')}
          </button>
        </div>
      )}
    </div>
  );
});
