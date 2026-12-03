import React from 'react';

interface TierBadgeProps {
  tier?: string | null;
  provider?: string;
  size?: 'sm' | 'md';
}

export interface NormalizedTierStyle {
  text: string;
  className: string;
}

/**
 * 将各 AI 服务商的订阅套餐字符串归一化为统一且保留品牌语义的角标样式：
 * - Antigravity / Google: ★ ULTRA / PRO / FREE
 * - OpenAI ChatGPT / Codex: PRO / PLUS / TEAM / ENTERPRISE / FREE
 * - Anthropic Claude: MAX 20X / MAX 5X / MAX / PRO / TEAM / API
 * - Cursor: ★ ULTRA / PRO+ / PRO / BUSINESS / FREE
 * - GitHub Copilot: PRO+ / PRO / BUSINESS / ENTERPRISE / FREE
 */
export function normalizeTierBadge(raw?: string | null, provider?: string): NormalizedTierStyle | null {
  const trimmed = raw?.trim();
  if (!trimmed) return null;

  const lower = trimmed.toLowerCase();
  const prov = (provider ?? '').toLowerCase();

  if (lower.includes('ultra')) {
    return { text: '★ ULTRA', className: 'tier-ultra' };
  }
  if (/\bmax\b/.test(lower) || lower.startsWith('max ')) {
    const label = lower.includes('20') ? 'MAX 20X' : lower.includes('5') ? 'MAX 5X' : 'MAX';
    return { text: label, className: 'tier-max' };
  }
  if (lower.includes('plus') && !lower.includes('pro+')) {
    return { text: 'PLUS', className: 'tier-plus' };
  }
  if (lower.includes('pro+') || lower.includes('pro plus')) {
    return {
      text: 'PRO+',
      className: prov.includes('copilot') || prov.includes('vscode') ? 'tier-copilot' : 'tier-pro'
    };
  }
  if (lower.includes('enterprise') || lower.includes('business') || lower.includes('team')) {
    const label = lower.includes('enterprise')
      ? 'ENTERPRISE'
      : lower.includes('business')
        ? 'BUSINESS'
        : 'TEAM';
    return { text: label, className: 'tier-pro' };
  }
  if (lower.includes('pro')) {
    return {
      text: 'PRO',
      className: prov.includes('copilot') || prov.includes('vscode') ? 'tier-copilot' : 'tier-pro'
    };
  }
  if (lower === 'api' || lower === 'api key' || lower === 'api_key' || lower.includes('payg') || lower.includes('usage')) {
    return { text: 'API KEY', className: 'tier-copilot' };
  }
  if (lower.includes('free') || lower.includes('standard') || lower.includes('hobby')) {
    return { text: 'FREE', className: 'tier-free' };
  }

  return {
    text: trimmed.length > 14 ? `${trimmed.slice(0, 12)}…` : trimmed.toUpperCase(),
    className: 'tier-pro'
  };
}

export const TierBadge: React.FC<TierBadgeProps> = ({ tier, provider, size = 'md' }) => {
  const norm = normalizeTierBadge(tier, provider);
  if (!norm) return null;
  return (
    <span className={`tier-badge ${norm.className} ${size === 'sm' ? 'tier-sm' : ''}`}>
      {norm.text}
    </span>
  );
};
