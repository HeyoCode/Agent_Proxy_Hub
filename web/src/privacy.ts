export function loadPrivacyMode(): boolean {
  try {
    return window.localStorage.getItem('aph_privacy_mode') === '1';
  } catch {
    return false;
  }
}

export function savePrivacyMode(enabled: boolean): void {
  try {
    window.localStorage.setItem('aph_privacy_mode', enabled ? '1' : '0');
  } catch {
    // ignore storage quota errors
  }
}

export function maskIp(ip: string | null | undefined, privacyMode: boolean): string {
  if (!ip || ip === '—') return ip ?? '—';
  if (!privacyMode) return ip;
  if (ip === '物理网卡直出') return '物理出口 (已脱敏)';
  if (ip.includes('.')) {
    const parts = ip.split('.');
    if (parts.length === 4) return `${parts[0]}.${parts[1]}.*.*`;
  }
  if (ip.includes(':')) {
    const parts = ip.split(':').filter(Boolean);
    return parts.length >= 2 ? `${parts[0]}:${parts[1]}:*:*` : 'IPv6:*:*';
  }
  return '•••.•••';
}

export function maskHost(host: string | null | undefined, privacyMode: boolean): string {
  if (!host) return '—';
  if (!privacyMode) return host;
  if (/^\d+\.\d+\.\d+\.\d+$/.test(host) || host.includes(':')) return maskIp(host, true);
  const segs = host.split('.');
  if (segs.length >= 2) {
    const head = segs[0].length > 2 ? `${segs[0].slice(0, 2)}***` : '***';
    return `${head}.${segs.slice(-1)[0]}`;
  }
  return '***';
}

export function maskEndpoint(host: string | null | undefined, port: number, privacyMode: boolean): string {
  if (!privacyMode) return `${host ?? '—'}:${port}`;
  return `${maskHost(host, true)}:${port}`;
}

export function maskGeneric(text: string | null | undefined, privacyMode: boolean): string {
  if (!text) return '—';
  if (!privacyMode) return text;
  if (text.length <= 4) return '••••';
  return `${text.slice(0, 2)}••••${text.slice(-2)}`;
}

export function maskEmail(email: string | null | undefined, privacyMode: boolean): string {
  if (!email) return '—';
  if (!privacyMode) return email;
  const at = email.indexOf('@');
  if (at <= 0) return maskGeneric(email, true);
  const user = email.slice(0, at);
  const domain = email.slice(at + 1);
  return `${user.slice(0, Math.min(2, user.length))}***@${domain}`;
}

export function maskUrlHost(rawUrl: string | null | undefined, privacyMode: boolean): string {
  if (!rawUrl) return '—';
  if (!privacyMode) return rawUrl;
  try {
    const u = new URL(rawUrl);
    return `${u.protocol}//${maskHost(u.hostname, true)}${u.port ? `:${u.port}` : ''}${u.pathname !== '/' ? '/•••' : ''}`;
  } catch {
    return maskGeneric(rawUrl, true);
  }
}

export function maskApiKeyValue(key: string, reveal: boolean, privacyMode: boolean): string {
  if (privacyMode || !reveal) {
    if (key.length <= 8) return '••••••••';
    return `${key.slice(0, 4)}••••${key.slice(-4)}`;
  }
  return key;
}

/** 面向 Toast、横幅与步骤详情的通用隐私脱敏（仅在开启演示/隐私模式时生效） */
export function maskSensitiveText(text: string | null | undefined, privacyMode: boolean): string {
  if (!text) return '';
  if (!privacyMode) return text;
  let out = text.replace(/\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g, m => maskEmail(m, true));
  out = out.replace(/\b\d{1,3}(?:\.\d{1,3}){3}\b/g, m => maskIp(m, true));
  out = out.replace(/https?:\/\/[^\s)）"']+/g, m => maskUrlHost(m, true));
  return out;
}
