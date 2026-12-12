import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AccountExportFormat,
  AccountExportResponse,
  AccountExportScope,
  AccountExportSecretLevel,
  AccountPlatformId,
  AccountPublicDto,
  OverviewResponse,
  api
} from '../api';
import { maskEmail, maskSensitiveText } from '../privacy';
import { useI18n } from '../i18n';
import { TierBadge } from './TierBadge';

interface Props {
  open: boolean;
  onClose: () => void;
  data: OverviewResponse;
  currentPlatform: AccountPlatformId;
  currentPlatformName: string;
  initialSelectedIds: string[];
  singleCardMode?: boolean;
  privacyMode?: boolean;
  onToast: (msg: string) => void;
}

const PLATFORM_LABELS: Record<string, string> = {
  antigravity: 'Antigravity',
  codex: 'Codex',
  claude: 'Claude Code',
  'gemini-cli': 'Gemini CLI',
  cursor: 'Cursor',
  copilot: 'Copilot',
  kiro: 'Kiro',
  windsurf: 'Windsurf',
  zed: 'Zed',
  trae: 'Trae',
  codebuddy: 'CodeBuddy',
  'grok-build': 'Grok Build',
  opencode: 'OpenCode',
  openclaw: 'OpenClaw',
  hermes: 'Hermes',
  pi: 'Pi',
  'minimax-code': 'MiniMax',
  'kimi-code': 'Kimi',
  'deepseek-harness': 'DeepSeek',
  'oh-my-pi': 'Oh My Pi'
};

interface FlatAccountItem {
  account: AccountPublicDto;
  platform: string;
  platformName: string;
}

type PassphraseErrorCode = 'short' | 'mismatch' | 'confirm';
type PreviewErrorState =
  | { kind: 'empty' }
  | { kind: 'passphrase'; code: PassphraseErrorCode }
  | { kind: 'api'; message: string }
  | { kind: 'failed' };

export const AccountExportModal: React.FC<Props> = ({
  open,
  onClose,
  data,
  currentPlatform,
  currentPlatformName,
  initialSelectedIds,
  singleCardMode = false,
  privacyMode = false,
  onToast
}) => {
  const { t, tp, translateBackend } = useI18n();
  // 汇总全部 20 平台账号（按 ID 去重）
  const allAccounts = useMemo<FlatAccountItem[]>(() => {
    const seen = new Set<string>();
    const list: FlatAccountItem[] = [];
    const pushOne = (acct: AccountPublicDto, plat: string) => {
      if (seen.has(acct.id)) return;
      seen.add(acct.id);
      const normPlat = (acct.platform || plat || 'antigravity').toLowerCase();
      list.push({
        account: acct,
        platform: normPlat,
        platformName: PLATFORM_LABELS[normPlat] ?? normPlat
      });
    };
    for (const a of data.accountPool?.accounts ?? []) {
      pushOne(a, 'antigravity');
    }
    for (const pool of data.platformPools ?? []) {
      for (const a of pool.accounts ?? []) {
        pushOne(a, pool.platform);
      }
    }
    return list;
  }, [data.accountPool, data.platformPools]);

  const currentPlatformAccounts = useMemo(
    () => allAccounts.filter(item => item.platform === currentPlatform),
    [allAccounts, currentPlatform]
  );

  const [scope, setScope] = useState<AccountExportScope>('platform');
  const [workingSelectedIds, setWorkingSelectedIds] = useState<Set<string>>(new Set());
  const [pickerExpanded, setPickerExpanded] = useState(false);
  const [onlyValid, setOnlyValid] = useState(false);

  const [format, setFormat] = useState<AccountExportFormat>('json');
  const [txtDelimiter, setTxtDelimiter] = useState<'----' | '|'>('----');
  const [secretLevel, setSecretLevel] = useState<AccountExportSecretLevel>('full');
  const [includeAccessToken, setIncludeAccessToken] = useState(false);
  const [maskEmails, setMaskEmails] = useState(false);

  const [passphrase, setPassphrase] = useState('');
  const [confirmPassphrase, setConfirmPassphrase] = useState('');

  const [previewResp, setPreviewResp] = useState<AccountExportResponse | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<PreviewErrorState | null>(null);
  const [revealPlaintext, setRevealPlaintext] = useState(false);

  const [savingDisk, setSavingDisk] = useState(false);
  const [savedBanner, setSavedBanner] = useState<{ fileName: string; savedPath: string; count: number } | null>(null);
  const reqSeqRef = useRef(0);
  const wasOpenRef = useRef(false);

  // 仅在弹窗从关闭 -> 打开的瞬间初始化一次范围与勾选集，避免父组件 WebSocket 实时推送触发重渲染时反复重置状态与闪烁
  useEffect(() => {
    if (!open) {
      wasOpenRef.current = false;
      return;
    }
    if (wasOpenRef.current) return;
    wasOpenRef.current = true;

    const validAllIds = new Set(allAccounts.map(i => i.account.id));
    const filteredInitial = initialSelectedIds.filter(id => validAllIds.has(id));
    setWorkingSelectedIds(new Set(filteredInitial));
    if (filteredInitial.length > 0) {
      setScope('selected');
    } else if (currentPlatformAccounts.length > 0) {
      setScope('platform');
    } else {
      setScope('all');
    }
    setPickerExpanded(false);
    setOnlyValid(false);
    setRevealPlaintext(false);
    setSavedBanner(null);
    setPreviewError(null);
    setPreviewResp(null);
    setPassphrase('');
    setConfirmPassphrase('');
  }, [open, initialSelectedIds, allAccounts, currentPlatformAccounts]);

  // Esc 快捷键关闭
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') handleClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open]);

  function handleClose() {
    setPreviewResp(null);
    setPassphrase('');
    setConfirmPassphrase('');
    setRevealPlaintext(false);
    setSavedBanner(null);
    onClose();
  }

  // 计算当前范围实际命中的账号清单（用于展示计数与二次勾选清单）
  const baseScopeItems = useMemo(() => {
    let base: FlatAccountItem[];
    if (scope === 'selected') {
      base = allAccounts.filter(i => workingSelectedIds.has(i.account.id));
    } else if (scope === 'platform') {
      base = currentPlatformAccounts;
    } else {
      base = allAccounts;
    }
    if (onlyValid) {
      base = base.filter(
        i =>
          i.account.status !== 'revoked' &&
          i.account.status !== 'banned' &&
          i.account.status !== 'verify_required' &&
          i.account.status !== 'region_blocked'
      );
    }
    return base;
  }, [scope, allAccounts, currentPlatformAccounts, workingSelectedIds, onlyValid]);

  // 弹窗内勾选清单的候选全集
  const pickerCandidates = useMemo(() => {
    const base = scope === 'platform' ? currentPlatformAccounts : allAccounts;
    return onlyValid
      ? base.filter(
          i =>
            i.account.status !== 'revoked' &&
            i.account.status !== 'banned' &&
            i.account.status !== 'verify_required' &&
            i.account.status !== 'region_blocked'
        )
      : base;
  }, [scope, currentPlatformAccounts, allAccounts, onlyValid]);

  const effectiveSelectedIdSet = useMemo(() => {
    if (scope === 'selected') return workingSelectedIds;
    return new Set(baseScopeItems.map(i => i.account.id));
  }, [scope, workingSelectedIds, baseScopeItems]);

  function togglePickerItem(accountId: string) {
    const next = new Set(effectiveSelectedIdSet);
    if (next.has(accountId)) {
      next.delete(accountId);
    } else {
      next.add(accountId);
    }
    setWorkingSelectedIds(next);
    setScope('selected');
    setSavedBanner(null);
  }

  function selectAllPickerCandidates(check: boolean) {
    if (check) {
      setWorkingSelectedIds(new Set(pickerCandidates.map(i => i.account.id)));
    } else {
      setWorkingSelectedIds(new Set());
    }
    setScope('selected');
    setSavedBanner(null);
  }

  const passphraseErrorCode = useMemo<PassphraseErrorCode | null>(() => {
    if (format !== 'aphbak') return null;
    if (!passphrase.trim() || passphrase.length < 4) {
      return 'short';
    }
    if (confirmPassphrase && passphrase !== confirmPassphrase) {
      return 'mismatch';
    }
    if (!confirmPassphrase) {
      return 'confirm';
    }
    return null;
  }, [format, passphrase, confirmPassphrase]);

  const canExport = baseScopeItems.length > 0 && !passphraseErrorCode;
  const selectedIdsKey = useMemo(
    () => Array.from(workingSelectedIds).sort().join(','),
    [workingSelectedIds]
  );

  // 防抖实时生成防窥预览（仅在用户修改导出条件或目标账号集合变化时触发，不受后台 WebSocket 推送干扰）
  useEffect(() => {
    if (!open) return;
    setSavedBanner(null);
    if (!canExport) {
      setPreviewLoading(false);
      setPreviewResp(null);
      setPreviewError(
        baseScopeItems.length === 0
          ? { kind: 'empty' }
          : passphraseErrorCode
            ? { kind: 'passphrase', code: passphraseErrorCode }
            : null
      );
      return;
    }

    const seq = ++reqSeqRef.current;
    const delay = format === 'aphbak' ? 320 : 140;
    const selectedArr = selectedIdsKey ? selectedIdsKey.split(',') : [];
    const timer = window.setTimeout(async () => {
      setPreviewLoading(true);
      setPreviewError(null);
      try {
        const res = await api.exportAccounts({
          scope,
          platform: scope === 'platform' ? currentPlatform : undefined,
          accountIds: scope === 'selected' ? selectedArr : undefined,
          onlyValid,
          format,
          secretLevel,
          delimiter: txtDelimiter,
          includeAccessToken,
          maskEmails: secretLevel === 'redacted' ? maskEmails : false,
          passphrase: format === 'aphbak' ? passphrase : undefined,
          saveToDisk: false,
          previewOnly: true
        });
        if (reqSeqRef.current !== seq) return;
        setPreviewResp(res);
      } catch (err) {
        if (reqSeqRef.current !== seq) return;
        setPreviewResp(null);
        setPreviewError(
          err instanceof Error ? { kind: 'api', message: err.message } : { kind: 'failed' }
        );
      } finally {
        if (reqSeqRef.current === seq) {
          setPreviewLoading(false);
        }
      }
    }, delay);

    return () => window.clearTimeout(timer);
  }, [
    open,
    canExport,
    scope,
    currentPlatform,
    selectedIdsKey,
    onlyValid,
    format,
    secretLevel,
    txtDelimiter,
    includeAccessToken,
    maskEmails,
    passphrase,
    confirmPassphrase,
    privacyMode,
    baseScopeItems.length,
    passphraseErrorCode
  ]);

  async function handleCopyContent() {
    if (!canExport) return;
    try {
      const fresh = await api.exportAccounts({
        scope,
        platform: scope === 'platform' ? currentPlatform : undefined,
        accountIds: scope === 'selected' ? Array.from(workingSelectedIds) : undefined,
        onlyValid,
        format,
        secretLevel,
        delimiter: txtDelimiter,
        includeAccessToken,
        maskEmails: secretLevel === 'redacted' ? maskEmails : false,
        passphrase: format === 'aphbak' ? passphrase : undefined,
        saveToDisk: false,
        previewOnly: false
      });
      setPreviewResp(fresh);
      await navigator.clipboard?.writeText(fresh.content);
      onToast(tp('accountsAgy.export.copiedToast', fresh.count));
    } catch (err) {
      onToast(
        err instanceof Error
          ? maskSensitiveText(translateBackend(err.message), privacyMode)
          : t('accountsAgy.export.copyFailed')
      );
    }
  }

  async function handleSaveToDisk() {
    if (!canExport || savingDisk) return;
    setSavingDisk(true);
    try {
      const res = await api.exportAccounts({
        scope,
        platform: scope === 'platform' ? currentPlatform : undefined,
        accountIds: scope === 'selected' ? Array.from(workingSelectedIds) : undefined,
        onlyValid,
        format,
        secretLevel,
        delimiter: txtDelimiter,
        includeAccessToken,
        maskEmails: secretLevel === 'redacted' ? maskEmails : false,
        passphrase: format === 'aphbak' ? passphrase : undefined,
        saveToDisk: true
      });
      setPreviewResp(res);
      if (res.savedPath) {
        setSavedBanner({
          fileName: res.fileName,
          savedPath: res.savedPath,
          count: res.count
        });
        onToast(tp('accountsAgy.export.savedToast', res.count, { fileName: res.fileName }));
      }
    } catch (err) {
      onToast(
        err instanceof Error
          ? maskSensitiveText(translateBackend(err.message), privacyMode)
          : t('accountsAgy.export.saveFailed')
      );
    } finally {
      setSavingDisk(false);
    }
  }

  async function handleRevealFolder() {
    if (!savedBanner?.fileName) return;
    try {
      await api.revealExportedAccountFile(savedBanner.fileName);
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('accountsAgy.export.revealFailed'));
    }
  }

  if (!open) return null;

  const previewErrorText = (() => {
    if (!previewError) return null;
    if (previewError.kind === 'empty') return t('accountsAgy.export.emptyScopeError');
    if (previewError.kind === 'passphrase') {
      if (previewError.code === 'short') return t('accountsAgy.export.passphraseShort');
      if (previewError.code === 'mismatch') return t('accountsAgy.export.passphraseMismatch');
      return t('accountsAgy.export.passphraseConfirmRequired');
    }
    if (previewError.kind === 'api') {
      return maskSensitiveText(translateBackend(previewError.message), privacyMode);
    }
    return t('accountsAgy.export.previewFailed');
  })();

  const displayedPreviewText =
    revealPlaintext && !privacyMode && previewResp
      ? previewResp.content
      : (previewResp?.maskedPreview ?? '');

  return (
    <div className="agy-modal-backdrop" onClick={handleClose}>
      <div className="agy-modal-card export-modal-card" onClick={e => e.stopPropagation()}>
        <div className="agy-modal-head">
          <div>
            <div className="agy-modal-title">
              {singleCardMode && scope === 'selected' && baseScopeItems.length <= 1
                ? t('accountsAgy.export.titleSingle')
                : t('accountsAgy.export.titleMulti')}
            </div>
            <div className="agy-modal-sub">
              {t('accountsAgy.export.subtitle')}
            </div>
          </div>
          <button type="button" className="btn-pill btn-soft btn-xs" onClick={handleClose}>
            {t('common.actions.close')}
          </button>
        </div>

        {/* 1. 导出范围 */}
        <div className="agy-field">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <label className="agy-field-label">{t('accountsAgy.export.scopeLabel')}</label>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <label className="agy-inline-switch" style={{ fontSize: 11.5 }}>
                <input
                  type="checkbox"
                  checked={onlyValid}
                  onChange={e => setOnlyValid(e.target.checked)}
                />
                <span>{t('accountsAgy.export.onlyValidLabel')}</span>
              </label>
              <button
                type="button"
                className="btn-pill btn-soft btn-xs"
                onClick={() => setPickerExpanded(v => !v)}
              >
                {pickerExpanded
                  ? t('accountsAgy.export.pickerCollapseBtn')
                  : t('accountsAgy.export.pickerExpandBtn', { count: baseScopeItems.length })}
              </button>
            </div>
          </div>

          <div className="export-scope-row">
            <button
              type="button"
              className={`export-scope-pill ${scope === 'selected' ? 'active' : ''}`}
              disabled={workingSelectedIds.size === 0 && scope !== 'selected'}
              onClick={() => setScope('selected')}
            >
              <span>{t('accountsAgy.export.scopeSelected')}</span>
              <span className="mono export-pill-cnt">{workingSelectedIds.size}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${scope === 'platform' ? 'active' : ''}`}
              onClick={() => setScope('platform')}
            >
              <span>{t('accountsAgy.export.scopePlatform', { platform: currentPlatformName })}</span>
              <span className="mono export-pill-cnt">{currentPlatformAccounts.length}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${scope === 'all' ? 'active' : ''}`}
              onClick={() => setScope('all')}
            >
              <span>{t('accountsAgy.export.scopeAll')}</span>
              <span className="mono export-pill-cnt">{allAccounts.length}</span>
            </button>
          </div>

          {pickerExpanded && (
            <div className="export-picker-box">
              <div className="export-picker-head">
                <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>
                  {t('accountsAgy.export.pickerHint', {
                    selected: effectiveSelectedIdSet.size,
                    total: pickerCandidates.length
                  })}
                </span>
                <div style={{ display: 'flex', gap: 6 }}>
                  <button type="button" className="vault-tiny-btn" onClick={() => selectAllPickerCandidates(true)}>
                    {t('accountsAgy.export.pickerSelectAll')}
                  </button>
                  <button type="button" className="vault-tiny-btn" onClick={() => selectAllPickerCandidates(false)}>
                    {t('common.actions.clear')}
                  </button>
                </div>
              </div>
              <div className="export-picker-list">
                {pickerCandidates.map(item => {
                  const checked = effectiveSelectedIdSet.has(item.account.id);
                  return (
                    <label key={item.account.id} className={`export-picker-row ${checked ? 'is-checked' : ''}`}>
                      <input
                        type="checkbox"
                        className="agy-select-check-input"
                        checked={checked}
                        onChange={() => togglePickerItem(item.account.id)}
                      />
                      <span className="agy-pill slate" style={{ flexShrink: 0 }}>{item.platformName}</span>
                      <span className="mono export-picker-email" title={maskEmail(item.account.email, privacyMode)}>
                        {maskEmail(item.account.email, privacyMode)}
                      </span>
                      <TierBadge tier={item.account.planTier || item.account.quota?.planTier} provider={item.platform} size="sm" />
                      {item.account.status === 'revoked' && (
                        <span className="agy-pill coral">{t('accountsAgy.export.statusRevoked')}</span>
                      )}
                      {item.account.status === 'banned' && (
                        <span className="agy-pill coral">{t('accountsAgy.export.statusBanned')}</span>
                      )}
                    </label>
                  );
                })}
                {pickerCandidates.length === 0 && (
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', padding: '10px 4px', textAlign: 'center' }}>
                    {t('accountsAgy.export.pickerEmpty')}
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* 2. 导出格式 */}
        <div className="agy-field">
          <label className="agy-field-label">{t('accountsAgy.export.formatLabel')}</label>
          <div className="export-format-grid">
            {[
              { id: 'json' as const, title: t('accountsAgy.export.formatJsonTitle'), sub: t('accountsAgy.export.formatJsonSub') },
              { id: 'txt' as const, title: t('accountsAgy.export.formatTxtTitle'), sub: t('accountsAgy.export.formatTxtSub') },
              { id: 'csv' as const, title: t('accountsAgy.export.formatCsvTitle'), sub: t('accountsAgy.export.formatCsvSub') },
              { id: 'aphbak' as const, title: t('accountsAgy.export.formatAphbakTitle'), sub: t('accountsAgy.export.formatAphbakSub') }
            ].map(card => {
              const isSelected = format === card.id || (card.id === 'txt' && format === 'txt_tokens');
              return (
                <button
                  key={card.id}
                  type="button"
                  className={`export-format-card ${isSelected ? 'active' : ''}`}
                  onClick={() => {
                    if (card.id === 'txt') {
                      if (format !== 'txt' && format !== 'txt_tokens') setFormat('txt');
                    } else {
                      setFormat(card.id);
                    }
                  }}
                >
                  <div className="export-format-title">{card.title}</div>
                  <div className="export-format-sub">{card.sub}</div>
                </button>
              );
            })}
          </div>

          {(format === 'txt' || format === 'txt_tokens') && (
            <div className="export-sub-options">
              <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>{t('accountsAgy.export.txtModeLabel')}</span>
                <button
                  type="button"
                  className={`btn-pill btn-xs ${format === 'txt' ? 'btn-primary' : 'btn-soft'}`}
                  onClick={() => setFormat('txt')}
                >
                  {t('accountsAgy.export.txtModeComposite')}
                </button>
                <button
                  type="button"
                  className={`btn-pill btn-xs ${format === 'txt_tokens' ? 'btn-primary' : 'btn-soft'}`}
                  onClick={() => setFormat('txt_tokens')}
                >
                  {t('accountsAgy.export.txtModeTokens')}
                </button>
              </div>
              {format === 'txt' && (
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                  <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>{t('accountsAgy.export.txtDelimiterLabel')}</span>
                  <button
                    type="button"
                    className={`btn-pill btn-xs mono ${txtDelimiter === '----' ? 'btn-primary' : 'btn-soft'}`}
                    onClick={() => setTxtDelimiter('----')}
                  >
                    ----
                  </button>
                  <button
                    type="button"
                    className={`btn-pill btn-xs mono ${txtDelimiter === '|' ? 'btn-primary' : 'btn-soft'}`}
                    onClick={() => setTxtDelimiter('|')}
                  >
                    |
                  </button>
                </div>
              )}
            </div>
          )}

          {format === 'aphbak' && (
            <div className="export-passphrase-grid">
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.export.passphraseLabel')}</label>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder={t('accountsAgy.export.passphrasePlaceholder')}
                  value={passphrase}
                  onChange={e => setPassphrase(e.target.value)}
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">{t('accountsAgy.export.confirmPassphraseLabel')}</label>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder={t('accountsAgy.export.confirmPassphrasePlaceholder')}
                  value={confirmPassphrase}
                  onChange={e => setConfirmPassphrase(e.target.value)}
                />
              </div>
            </div>
          )}
        </div>

        {/* 3. 凭据敏感度级别 */}
        <div className="agy-field">
          <label className="agy-field-label">{t('accountsAgy.export.secretLevelLabel')}</label>
          <div className="export-scope-row">
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'full' ? 'active' : ''}`}
              onClick={() => setSecretLevel('full')}
            >
              <span>{t('accountsAgy.export.secretFull')}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'tokens_only' ? 'active' : ''}`}
              onClick={() => setSecretLevel('tokens_only')}
            >
              <span>{t('accountsAgy.export.secretTokensOnly')}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'redacted' ? 'active' : ''}`}
              onClick={() => setSecretLevel('redacted')}
            >
              <span>{t('accountsAgy.export.secretRedacted')}</span>
            </button>
          </div>

          <div style={{ display: 'flex', gap: 14, flexWrap: 'wrap', marginTop: 4 }}>
            {secretLevel !== 'redacted' && (format === 'json' || format === 'aphbak') && (
              <label className="agy-inline-switch" style={{ fontSize: 11.5 }}>
                <input
                  type="checkbox"
                  checked={includeAccessToken}
                  onChange={e => setIncludeAccessToken(e.target.checked)}
                />
                <span>{t('accountsAgy.export.includeAccessTokenLabel')}</span>
              </label>
            )}
            {secretLevel === 'redacted' && (
              <label className="agy-inline-switch" style={{ fontSize: 11.5 }}>
                <input
                  type="checkbox"
                  checked={maskEmails}
                  onChange={e => setMaskEmails(e.target.checked)}
                />
                <span>{t('accountsAgy.export.maskEmailsLabel')}</span>
              </label>
            )}
          </div>
        </div>

        {/* 4. 防窥预览区 */}
        <div className="agy-field">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <label className="agy-field-label">
              {t('accountsAgy.export.previewLabel')}
              {previewResp && (
                <span className="mono" style={{ marginLeft: 8, color: 'var(--accent-indigo)' }}>
                  {tp('accountsAgy.export.previewCountFile', previewResp.count, { fileName: previewResp.fileName })}
                </span>
              )}
              {previewLoading && (
                <span style={{ marginLeft: 8, fontSize: 11, color: 'var(--text-muted)' }}>
                  {t('accountsAgy.export.previewUpdating')}
                </span>
              )}
            </label>
            {secretLevel !== 'redacted' && format !== 'aphbak' && !privacyMode && previewResp && (
              <button
                type="button"
                className="vault-tiny-btn"
                onClick={() => setRevealPlaintext(v => !v)}
              >
                {revealPlaintext ? t('accountsAgy.export.restoreMaskBtn') : t('accountsAgy.export.revealPlaintextBtn')}
              </button>
            )}
            {privacyMode && secretLevel !== 'redacted' && format !== 'aphbak' && (
              <span className="agy-pill indigo">{t('accountsAgy.export.privacyForcedMask')}</span>
            )}
          </div>

          {previewErrorText ? (
            <div className="export-preview-empty">
              <div className="agy-err-banner">
                <span className="agy-err-badge">{t('accountsAgy.export.tipBadge')}</span>
                <span>{previewErrorText}</span>
              </div>
            </div>
          ) : (
            <pre className="export-preview-box mono">
              {previewLoading && !previewResp
                ? t('accountsAgy.export.generatingPreview')
                : displayedPreviewText || t('accountsAgy.export.waitingPreview')}
            </pre>
          )}
        </div>

        {savedBanner && (
          <div className="export-saved-banner">
            <div style={{ minWidth: 0 }}>
              <div style={{ fontWeight: 700, fontSize: 12, color: 'var(--accent-emerald-text)' }}>
                {tp('accountsAgy.export.savedBannerTitle', savedBanner.count)}
              </div>
              <div className="mono" style={{ fontSize: 11, color: 'var(--text-secondary)', wordBreak: 'break-all', marginTop: 2 }}>
                {savedBanner.savedPath}
              </div>
            </div>
            <button type="button" className="btn-pill btn-emerald-soft btn-xs" onClick={() => void handleRevealFolder()}>
              {t('accountsAgy.export.openFolderBtn')}
            </button>
          </div>
        )}

        <div className="agy-security-note">
          {t('accountsAgy.export.securityNotePart1')}
          <code>Cache-Control: no-store</code>
          {t('accountsAgy.export.securityNotePart2')}
          <code>0600</code>
          {t('accountsAgy.export.securityNotePart3')}
          <code>.aphbak</code>
          {t('accountsAgy.export.securityNotePart4')}
        </div>

        <div className="agy-modal-footer">
          <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleClose}>
            {t('common.actions.cancel')}
          </button>
          <button
            type="button"
            className="btn-pill btn-emerald-soft btn-sm"
            disabled={!canExport || previewLoading}
            onClick={() => void handleCopyContent()}
          >
            {t('accountsAgy.export.copyBtn')}
          </button>
          <button
            type="button"
            className="btn-pill btn-primary btn-sm"
            disabled={!canExport || savingDisk}
            onClick={() => void handleSaveToDisk()}
          >
            {savingDisk
              ? t('accountsAgy.export.savingBtn')
              : t('accountsAgy.export.saveBtn', { count: baseScopeItems.length })}
          </button>
        </div>
      </div>
    </div>
  );
};
