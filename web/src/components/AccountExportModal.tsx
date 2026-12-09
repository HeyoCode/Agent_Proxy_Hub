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
  const [previewError, setPreviewError] = useState<string | null>(null);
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

  const passphraseValidationError = useMemo(() => {
    if (format !== 'aphbak') return null;
    if (!passphrase.trim() || passphrase.length < 4) {
      return '请输入至少 4 位加密口令以生成 .aphbak 加密备份包';
    }
    if (confirmPassphrase && passphrase !== confirmPassphrase) {
      return '两次输入的加密口令不一致';
    }
    if (!confirmPassphrase) {
      return '请再次输入确认口令，防止遗忘导致备份无法解密';
    }
    return null;
  }, [format, passphrase, confirmPassphrase]);

  const canExport = baseScopeItems.length > 0 && !passphraseValidationError;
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
          ? '当前范围内没有可导出的账号，请调整范围或勾选账号。'
          : passphraseValidationError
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
        setPreviewError(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '生成导出预览失败');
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
    passphraseValidationError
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
      onToast(`已复制 ${fresh.count} 个账号的导出内容到剪贴板`);
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '复制导出内容失败');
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
        onToast(`已安全保存 ${res.count} 个账号至本机：${res.fileName}`);
      }
    } catch (err) {
      onToast(err instanceof Error ? maskSensitiveText(err.message, privacyMode) : '保存导出文件失败');
    } finally {
      setSavingDisk(false);
    }
  }

  async function handleRevealFolder() {
    if (!savedBanner?.fileName) return;
    try {
      await api.revealExportedAccountFile(savedBanner.fileName);
    } catch (err) {
      onToast(err instanceof Error ? err.message : '打开文件所在目录失败');
    }
  }

  if (!open) return null;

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
                ? '导出单个账号信息'
                : '导出多平台账号信息与安全备份'}
            </div>
            <div className="agy-modal-sub">
              支持无损 JSON 跨机迁移、TXT 快捷分发、Excel 资产台账与 AES-256-GCM 口令加密包，100% 对称回导。
            </div>
          </div>
          <button type="button" className="btn-pill btn-soft btn-xs" onClick={handleClose}>
            关闭
          </button>
        </div>

        {/* 1. 导出范围 */}
        <div className="agy-field">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <label className="agy-field-label">① 导出范围</label>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <label className="agy-inline-switch" style={{ fontSize: 11.5 }}>
                <input
                  type="checkbox"
                  checked={onlyValid}
                  onChange={e => setOnlyValid(e.target.checked)}
                />
                <span>仅导出有效号（排除待验证/失效/封禁）</span>
              </label>
              <button
                type="button"
                className="btn-pill btn-soft btn-xs"
                onClick={() => setPickerExpanded(v => !v)}
              >
                {pickerExpanded ? '收起账号微调 ▴' : `勾选微调 (${baseScopeItems.length}) ▾`}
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
              <span>已勾选账号</span>
              <span className="mono export-pill-cnt">{workingSelectedIds.size}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${scope === 'platform' ? 'active' : ''}`}
              onClick={() => setScope('platform')}
            >
              <span>当前平台 · {currentPlatformName}</span>
              <span className="mono export-pill-cnt">{currentPlatformAccounts.length}</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${scope === 'all' ? 'active' : ''}`}
              onClick={() => setScope('all')}
            >
              <span>全部 20 平台全量</span>
              <span className="mono export-pill-cnt">{allAccounts.length}</span>
            </button>
          </div>

          {pickerExpanded && (
            <div className="export-picker-box">
              <div className="export-picker-head">
                <span style={{ fontSize: 11, color: 'var(--text-secondary)' }}>
                  点击复选框可精确微调本次导出账号（已选中 {effectiveSelectedIdSet.size} / {pickerCandidates.length}）
                </span>
                <div style={{ display: 'flex', gap: 6 }}>
                  <button type="button" className="vault-tiny-btn" onClick={() => selectAllPickerCandidates(true)}>
                    全选
                  </button>
                  <button type="button" className="vault-tiny-btn" onClick={() => selectAllPickerCandidates(false)}>
                    清空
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
                      {item.account.status === 'revoked' && <span className="agy-pill coral">失效</span>}
                      {item.account.status === 'banned' && <span className="agy-pill coral">封禁</span>}
                    </label>
                  );
                })}
                {pickerCandidates.length === 0 && (
                  <div style={{ fontSize: 11.5, color: 'var(--text-muted)', padding: '10px 4px', textAlign: 'center' }}>
                    暂无可选账号
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* 2. 导出格式 */}
        <div className="agy-field">
          <label className="agy-field-label">② 导出格式</label>
          <div className="export-format-grid">
            {[
              { id: 'json' as const, title: '标准无损 JSON', sub: '跨机迁移首选 · 100% 导回' },
              { id: 'txt' as const, title: '单行文本 TXT', sub: '邮箱----密码----2FA----RT' },
              { id: 'csv' as const, title: 'Excel 台账 CSV', sub: 'UTF-8 BOM + 防公式注入' },
              { id: 'aphbak' as const, title: '加密备份 .aphbak', sub: 'PBKDF2 + AES-256-GCM' }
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
                <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>文本模式：</span>
                <button
                  type="button"
                  className={`btn-pill btn-xs ${format === 'txt' ? 'btn-primary' : 'btn-soft'}`}
                  onClick={() => setFormat('txt')}
                >
                  复合列 (账号+凭据)
                </button>
                <button
                  type="button"
                  className={`btn-pill btn-xs ${format === 'txt_tokens' ? 'btn-primary' : 'btn-soft'}`}
                  onClick={() => setFormat('txt_tokens')}
                >
                  纯令牌 / Key 列表
                </button>
              </div>
              {format === 'txt' && (
                <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                  <span style={{ fontSize: 11.5, color: 'var(--text-secondary)' }}>分隔符：</span>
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
                <label className="agy-field-label">设置加密口令（至少 4 位）</label>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder="导入此 .aphbak 文件时需输入相同口令"
                  value={passphrase}
                  onChange={e => setPassphrase(e.target.value)}
                />
              </div>
              <div className="agy-field">
                <label className="agy-field-label">确认加密口令</label>
                <input
                  type="password"
                  className="nordic-input mono"
                  placeholder="再次输入口令确认"
                  value={confirmPassphrase}
                  onChange={e => setConfirmPassphrase(e.target.value)}
                />
              </div>
            </div>
          )}
        </div>

        {/* 3. 凭据敏感度级别 */}
        <div className="agy-field">
          <label className="agy-field-label">③ 凭据包含级别</label>
          <div className="export-scope-row">
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'full' ? 'active' : ''}`}
              onClick={() => setSecretLevel('full')}
            >
              <span>完整迁移（含令牌 + 密码/辅邮/2FA）</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'tokens_only' ? 'active' : ''}`}
              onClick={() => setSecretLevel('tokens_only')}
            >
              <span>仅认证令牌（不含登录密码/2FA）</span>
            </button>
            <button
              type="button"
              className={`export-scope-pill ${secretLevel === 'redacted' ? 'active' : ''}`}
              onClick={() => setSecretLevel('redacted')}
            >
              <span>安全脱敏台账（零凭据泄露）</span>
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
                <span>附带短期 Access Token（Cursor / Copilot / Zed / Trae / Windsurf 等长效令牌平台已自动保留）</span>
              </label>
            )}
            {secretLevel === 'redacted' && (
              <label className="agy-inline-switch" style={{ fontSize: 11.5 }}>
                <input
                  type="checkbox"
                  checked={maskEmails}
                  onChange={e => setMaskEmails(e.target.checked)}
                />
                <span>同时将账号邮箱打码（如 al***@gmail.com）</span>
              </label>
            )}
          </div>
        </div>

        {/* 4. 防窥预览区 */}
        <div className="agy-field">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <label className="agy-field-label">
              ④ 内容预览
              {previewResp && (
                <span className="mono" style={{ marginLeft: 8, color: 'var(--accent-indigo)' }}>
                  共 {previewResp.count} 个账号 · {previewResp.fileName}
                </span>
              )}
              {previewLoading && (
                <span style={{ marginLeft: 8, fontSize: 11, color: 'var(--text-muted)' }}>
                  更新中...
                </span>
              )}
            </label>
            {secretLevel !== 'redacted' && format !== 'aphbak' && !privacyMode && previewResp && (
              <button
                type="button"
                className="vault-tiny-btn"
                onClick={() => setRevealPlaintext(v => !v)}
              >
                {revealPlaintext ? '恢复防窥遮罩' : '👁 显示明文预览'}
              </button>
            )}
            {privacyMode && secretLevel !== 'redacted' && format !== 'aphbak' && (
              <span className="agy-pill indigo">隐私模式已强制遮罩预览</span>
            )}
          </div>

          {previewError ? (
            <div className="export-preview-empty">
              <div className="agy-err-banner">
                <span className="agy-err-badge">提示</span>
                <span>{previewError}</span>
              </div>
            </div>
          ) : (
            <pre className="export-preview-box mono">
              {previewLoading && !previewResp
                ? '正在安全生成导出内容...'
                : displayedPreviewText || '等待生成导出预览...'}
            </pre>
          )}
        </div>

        {savedBanner && (
          <div className="export-saved-banner">
            <div style={{ minWidth: 0 }}>
              <div style={{ fontWeight: 700, fontSize: 12, color: 'var(--accent-emerald-text)' }}>
                ✓ 已安全保存 {savedBanner.count} 个账号至本机受控目录
              </div>
              <div className="mono" style={{ fontSize: 11, color: 'var(--text-secondary)', wordBreak: 'break-all', marginTop: 2 }}>
                {savedBanner.savedPath}
              </div>
            </div>
            <button type="button" className="btn-pill btn-emerald-soft btn-xs" onClick={() => void handleRevealFolder()}>
              📂 打开所在文件夹
            </button>
          </div>
        )}

        <div className="agy-security-note">
          🔒 导出接口强制本机同源校验与 <code>Cache-Control: no-store</code>；保存文件原子写入系统下载目录（Unix 权限 <code>0600</code>），请妥善保管含密导出文件或优先选用 <code>.aphbak</code> 口令加密包。
        </div>

        <div className="agy-modal-footer">
          <button type="button" className="btn-pill btn-soft btn-sm" onClick={handleClose}>
            取消
          </button>
          <button
            type="button"
            className="btn-pill btn-emerald-soft btn-sm"
            disabled={!canExport || previewLoading}
            onClick={() => void handleCopyContent()}
          >
            ⧉ 复制导出内容
          </button>
          <button
            type="button"
            className="btn-pill btn-primary btn-sm"
            disabled={!canExport || savingDisk}
            onClick={() => void handleSaveToDisk()}
          >
            {savingDisk ? '正在安全保存...' : `⇡ 保存至下载目录 (${baseScopeItems.length})`}
          </button>
        </div>
      </div>
    </div>
  );
};
