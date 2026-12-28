import React, { useEffect, useRef, useState } from 'react';
import { formatMembershipExpiry, shiftMembershipDateByMonths } from '../api';
import { Locale } from '../i18n';

export interface MembershipExpiryRowLabels {
  label: string;
  unset: string;
  setBtn: string;
  editBtn: string;
  quick1m: string;
  quick1y: string;
  clearBtn: string;
  saveBtn: string;
  cancelAria: string;
  dateAria: string;
}

interface Props {
  value?: string | null;
  nowMs: number;
  locale: Locale;
  disabled?: boolean;
  labels: MembershipExpiryRowLabels;
  onSave: (nextDate: string | null) => Promise<void>;
}

/**
 * 账号卡片内的会员到期时间展示与行内快捷设置行：
 * - 展示态：紧凑对齐专属出口线路行，按剩余天数自动切换绿/靛/琥珀/珊瑚提醒配色
 * - 编辑态：原地展开日期选择与 +1月 / +1年 快捷续期按钮，支持回车保存与一键清空
 */
export const MembershipExpiryRow: React.FC<Props> = ({
  value,
  nowMs,
  locale,
  disabled = false,
  labels,
  onSave
}) => {
  const [editing, setEditing] = useState(false);
  const [draftDate, setDraftDate] = useState('');
  const [saving, setSaving] = useState(false);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const expInfo = formatMembershipExpiry(value, nowMs, locale);

  useEffect(() => {
    if (editing) {
      inputRef.current?.focus();
    }
  }, [editing]);

  function openEditor() {
    if (disabled || saving) return;
    setDraftDate((value ?? '').trim() || shiftMembershipDateByMonths(null, 1));
    setEditing(true);
  }

  async function submitDate(nextDate: string | null) {
    if (saving) return;
    const normalized = nextDate ? nextDate.trim() : null;
    if (nextDate !== null && !normalized) return;
    setSaving(true);
    try {
      await onSave(normalized);
      setEditing(false);
    } catch {
      // 保存失败时保留行内编辑器与用户草稿，错误提示由调用方 toast 呈现
    } finally {
      setSaving(false);
    }
  }

  if (editing) {
    return (
      <div className="agy-membership-row is-editing">
        <span className="agy-binding-label">{labels.label}</span>
        <div className="agy-membership-editor">
          <input
            ref={inputRef}
            type="date"
            className="agy-membership-date-input mono"
            aria-label={labels.dateAria}
            value={draftDate}
            disabled={saving}
            onChange={e => setDraftDate(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Enter') {
                e.preventDefault();
                void submitDate(draftDate);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                setEditing(false);
              }
            }}
          />
          <div className="agy-membership-editor-actions">
            <button
              type="button"
              className="vault-tiny-btn"
              disabled={saving}
              onClick={() => setDraftDate(shiftMembershipDateByMonths(draftDate, 1))}
            >
              {labels.quick1m}
            </button>
            <button
              type="button"
              className="vault-tiny-btn"
              disabled={saving}
              onClick={() => setDraftDate(shiftMembershipDateByMonths(draftDate, 12))}
            >
              {labels.quick1y}
            </button>
            <button
              type="button"
              className="vault-tiny-btn is-primary"
              disabled={saving || !draftDate.trim()}
              onClick={() => void submitDate(draftDate)}
            >
              {labels.saveBtn}
            </button>
            {Boolean(value && value.trim()) && (
              <button
                type="button"
                className="vault-tiny-btn is-danger"
                disabled={saving}
                onClick={() => void submitDate(null)}
              >
                {labels.clearBtn}
              </button>
            )}
            <button
              type="button"
              className="vault-tiny-btn"
              disabled={saving}
              onClick={() => setEditing(false)}
              aria-label={labels.cancelAria}
            >
              ✕
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      className={`agy-membership-row ${
        expInfo?.state === 'soon'
          ? 'is-soon'
          : expInfo?.state === 'expired' || expInfo?.state === 'today'
            ? 'is-expired'
            : ''
      }`}
    >
      <span className="agy-binding-label">{labels.label}</span>
      <div className="agy-membership-val">
        {expInfo ? (
          <>
            <button
              type="button"
              className="agy-membership-trigger"
              disabled={disabled || saving}
              onClick={openEditor}
              title={labels.editBtn}
            >
              <span className="agy-membership-date mono">{expInfo.dateText}</span>
              <span className={`agy-pill ${expInfo.tone} mono`}>{expInfo.badgeText}</span>
            </button>
            <button
              type="button"
              className="vault-tiny-btn"
              disabled={disabled || saving}
              onClick={openEditor}
            >
              {labels.editBtn}
            </button>
          </>
        ) : (
          <>
            <span className="agy-membership-empty">{labels.unset}</span>
            <button
              type="button"
              className="vault-tiny-btn"
              disabled={disabled || saving}
              onClick={openEditor}
            >
              {labels.setBtn}
            </button>
          </>
        )}
      </div>
    </div>
  );
};
