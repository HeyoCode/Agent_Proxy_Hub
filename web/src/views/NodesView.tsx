import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  BatchParseResult,
  ProxyNode,
  ProxyProtocol,
  SubscriptionSourceDto,
  SubscriptionTrafficCardDto,
  api,
  formatBytes
} from '../api';
import { CustomSelect } from '../components/CustomSelect';
import { PlusIcon, RefreshSpinIcon, UploadBatchIcon } from '../components/Icons';
import { SegmentedTabs } from '../components/SegmentedTabs';
import { useI18n } from '../i18n';
import { maskEndpoint, maskGeneric, maskIp } from '../privacy';
import {
  NodeSortDirection,
  NodeSortField,
  NodeSortState,
  isDirectPhysicalNode,
  isPurityFreshForNode,
  loadSavedNodeSort,
  saveNodeSort,
  sortProxyNodes,
  toggleColumnSort,
} from '../utils/nodeSort';

interface Props {
  nodes: ProxyNode[];
  subscriptions?: SubscriptionSourceDto[];
  trafficPools?: SubscriptionTrafficCardDto[];
  privacyMode?: boolean;
  autoHealthCheckEnabled?: boolean;
  autoHealthCheckMinutes?: number;
  showManual: boolean;
  showBatch: boolean;
  onCloseModals: () => void;
  onOpenManual: () => void;
  onOpenBatch: () => void;
  onToggleAutoHealthCheck?: () => Promise<void>;
  onReload: () => Promise<void>;
  onToast: (msg: string) => void;
}

const SS_METHOD_OPTIONS = [
  { value: 'aes-256-gcm', label: 'aes-256-gcm' },
  { value: 'chacha20-ietf-poly1305', label: 'chacha20-ietf-poly1305' },
  { value: 'aes-128-gcm', label: 'aes-128-gcm' }
];

export const NodesView: React.FC<Props> = ({
  nodes,
  subscriptions = [],
  trafficPools = [],
  privacyMode = false,
  autoHealthCheckEnabled = true,
  autoHealthCheckMinutes = 5,
  showManual,
  showBatch,
  onCloseModals,
  onOpenManual,
  onOpenBatch,
  onToggleAutoHealthCheck,
  onReload,
  onToast
}) => {
  const {
    t,
    tp,
    locale,
    formatDate,
    formatTime,
    translateNodeName,
    translatePurityGrade,
    translatePurityBadge,
    translateBackend
  } = useI18n();

  const protocolOptions = useMemo(() => [
    { value: 'SOCKS5', label: 'SOCKS5 / SOCKS5h', sublabel: t('nodes.protocols.SOCKS5') },
    { value: 'HTTPS', label: 'HTTPS (TLS)', sublabel: t('nodes.protocols.HTTPS') },
    { value: 'TROJAN', label: 'Trojan (TLS 1.3)', sublabel: t('nodes.protocols.TROJAN') },
    { value: 'SHADOWSOCKS', label: 'Shadowsocks AEAD', sublabel: t('nodes.protocols.SHADOWSOCKS') },
    { value: 'HTTP', label: 'HTTP CONNECT', sublabel: t('nodes.protocols.HTTP') },
    { value: 'SOCKS4', label: 'SOCKS4a', sublabel: t('nodes.protocols.SOCKS4') },
    { value: 'VLESS', label: 'VLESS (Reality / TLS)', sublabel: t('nodes.protocols.VLESS') },
    { value: 'HYSTERIA2', label: 'Hysteria2 (QUIC)', sublabel: t('nodes.protocols.HYSTERIA2') },
    { value: 'TUIC', label: 'TUIC v5 (QUIC)', sublabel: t('nodes.protocols.TUIC') },
    { value: 'WIREGUARD', label: 'WireGuard (VPN)', sublabel: t('nodes.protocols.WIREGUARD') }
  ], [t]);

  const l1DefaultProtocolOptions = useMemo(() => protocolOptions.slice(0, 6), [protocolOptions]);

  const vlessSecurityOptions = useMemo(() => [
    { value: 'reality', label: 'Reality (XTLS)' },
    { value: 'tls', label: 'TLS' },
    { value: 'none', label: t('nodes.manual.vlessSecurityNone') }
  ], [t]);

  const tuicCcOptions = useMemo(() => [
    { value: 'bbr', label: t('nodes.manual.tuicCcBbr') },
    { value: 'cubic', label: 'CUBIC' },
    { value: 'new_reno', label: 'NewReno' }
  ], [t]);

  const defaultManualGroup = t('nodes.defaults.manualGroup');
  const defaultBatchGroup = t('nodes.defaults.batchGroup');
  const defaultSampleText = t('nodes.batch.sampleText');
  const prevDefaultManualGroupRef = useRef(defaultManualGroup);
  const prevDefaultBatchGroupRef = useRef(defaultBatchGroup);
  const prevDefaultSampleTextRef = useRef(defaultSampleText);

  const [filter, setFilter] = useState<'all' | 'NATIVE' | 'SIDECAR'>('all');
  const [sortState, setSortState] = useState<NodeSortState>(() => loadSavedNodeSort());
  const [showInfoEntries, setShowInfoEntries] = useState(false);
  const [testingAll, setTestingAll] = useState(false);
  const [verifyingIds, setVerifyingIds] = useState<Record<string, boolean>>({});
  const [togglingPatrol, setTogglingPatrol] = useState(false);
  const verifyAbortRef = useRef<AbortController | null>(null);
  const singleVerifyAbortsRef = useRef<Record<string, AbortController>>({});
  const [refreshingSubId, setRefreshingSubId] = useState<string | null>(null);
  const [importingBatch, setImportingBatch] = useState(false);
  const [checkingPurityAll, setCheckingPurityAll] = useState(false);

  useEffect(() => {
    return () => {
      verifyAbortRef.current?.abort();
      for (const ctrl of Object.values(singleVerifyAbortsRef.current)) {
        ctrl.abort();
      }
      singleVerifyAbortsRef.current = {};
    };
  }, []);
  const [purityCheckingId, setPurityCheckingId] = useState<string | null>(null);
  const [purityModalNode, setPurityModalNode] = useState<ProxyNode | null>(null);
  const [deleteSubTarget, setDeleteSubTarget] = useState<SubscriptionSourceDto | null>(null);
  const [deleteSubWithNodes, setDeleteSubWithNodes] = useState(true);
  const [deletingSub, setDeletingSub] = useState(false);

  // 手动添加表单（L1 + L2 全协议）
  const [mProto, setMProto] = useState<ProxyProtocol>('SOCKS5');
  const [mName, setMName] = useState('');
  const [mGroup, setMGroup] = useState(defaultManualGroup);
  const [mHost, setMHost] = useState('');
  const [mPort, setMPort] = useState('1080');
  const [mUser, setMUser] = useState('');
  const [mPass, setMPass] = useState('');
  const [mMethod, setMMethod] = useState('aes-256-gcm');
  const [mSni, setMSni] = useState('');
  const [mInsecure, setMInsecure] = useState(false);
  const [mQuickUri, setMQuickUri] = useState('');
  // L2 扩展专属字段
  const [mVlessSecurity, setMVlessSecurity] = useState('reality');
  const [mVlessFlow, setMVlessFlow] = useState('xtls-rprx-vision');
  const [mVlessPbk, setMVlessPbk] = useState('');
  const [mVlessSid, setMVlessSid] = useState('');
  const [mVlessFp, setMVlessFp] = useState('chrome');
  const [mHy2Obfs, setMHy2Obfs] = useState('');
  const [mHy2ObfsPass, setMHy2ObfsPass] = useState('');
  const [mTuicCc, setMTuicCc] = useState('bbr');
  const [mWgPubKey, setMWgPubKey] = useState('');
  const [mWgAddr, setMWgAddr] = useState('10.0.0.2/32');
  const [mWgMtu, setMWgMtu] = useState('1280');

  // 批量导入与机场订阅拉取（支持本地记忆最近一次订阅配置）
  const [importMode, setImportMode] = useState<'subscription' | 'text'>('subscription');
  const [savedSub, setSavedSub] = useState<{ url: string; group: string; proxy: string } | null>(() => {
    try {
      const raw = window.localStorage.getItem('aph_saved_sub_meta');
      return raw ? (JSON.parse(raw) as { url: string; group: string; proxy: string }) : null;
    } catch {
      return null;
    }
  });
  const [subUrl, setSubUrl] = useState(() => savedSub?.url ?? '');
  const [subName, setSubName] = useState('');
  const [subProxy, setSubProxy] = useState(() => savedSub?.proxy ?? '');
  const [subAutoHours, setSubAutoHours] = useState<number>(6);
  const [saveSubToBackend, setSaveSubToBackend] = useState(true);
  const [subDetectedFormat, setSubDetectedFormat] = useState<string | null>(null);
  const [fetchingSub, setFetchingSub] = useState(false);
  const [refreshingSavedSub, setRefreshingSavedSub] = useState(false);
  const [previewSearch, setPreviewSearch] = useState('');
  const [batchText, setBatchText] = useState(defaultSampleText);
  const [batchProto, setBatchProto] = useState<ProxyProtocol>('SOCKS5');
  const [batchGroup, setBatchGroup] = useState(() => savedSub?.group || defaultBatchGroup);
  const [preview, setPreview] = useState<BatchParseResult | null>(null);

  // 语言切换时，仅同步尚未被用户手动编辑过的默认值
  useEffect(() => {
    if (mGroup === prevDefaultManualGroupRef.current) {
      setMGroup(defaultManualGroup);
    }
    prevDefaultManualGroupRef.current = defaultManualGroup;
  }, [defaultManualGroup, mGroup]);

  useEffect(() => {
    if (batchGroup === prevDefaultBatchGroupRef.current) {
      setBatchGroup(defaultBatchGroup);
    }
    prevDefaultBatchGroupRef.current = defaultBatchGroup;
  }, [defaultBatchGroup, batchGroup]);

  useEffect(() => {
    if (batchText === prevDefaultSampleTextRef.current) {
      setBatchText(defaultSampleText);
    }
    prevDefaultSampleTextRef.current = defaultSampleText;
  }, [defaultSampleText, batchText]);

  function translatePurityLabel(
    grade?: string | null,
    rawLabel?: string | null,
    confidence?: 'high' | 'medium' | 'low'
  ): string {
    const g = (grade ?? '').toUpperCase();
    if (g === 'S') return t('nodes.purity.grades.S');
    if (g === 'A') return t('nodes.purity.grades.A');
    if (g === 'B') return confidence === 'low' ? t('nodes.purity.grades.BLow') : t('nodes.purity.grades.B');
    if (g === 'C') return t('nodes.purity.grades.C');
    const badge = translatePurityBadge(rawLabel);
    return badge || translatePurityGrade(grade);
  }

  function translateDimLabel(key: string, rawLabel: string): string {
    switch (key) {
      case 'asn': return t('nodes.purity.dimensions.asn');
      case 'reputation': return t('nodes.purity.dimensions.reputation');
      case 'ptr': return t('nodes.purity.dimensions.ptr');
      case 'ai_probe': return t('nodes.purity.dimensions.ai_probe');
      case 'consistency': return t('nodes.purity.dimensions.consistency');
      default: return translateBackend(rawLabel);
    }
  }

  function translateIspSummary(raw: string): string {
    const byNode = translateNodeName(raw);
    return byNode !== raw ? byNode : translateBackend(raw);
  }

  function formatAsnType(rep: NonNullable<ProxyNode['purity']>): string {
    if (rep.isDualIsp) return t('nodes.purity.asnDualIsp');
    if (rep.asnType === 'hosting') return t('nodes.purity.asnHosting');
    if (rep.asnType === 'isp') return t('nodes.purity.asnIsp');
    if (rep.asnType === 'business') return t('nodes.purity.asnBusiness');
    if (rep.asnType === 'education') return t('nodes.purity.asnEducation');
    if (rep.asnType === 'unknown') return t('nodes.purity.asnUnknown');
    return translateBackend(rep.asnType);
  }

  useEffect(() => {
    if (!showBatch) return;
    const t = setTimeout(() => {
      void api.previewBatch(batchText, batchProto, batchGroup).then(setPreview);
    }, 150);
    return () => clearTimeout(t);
  }, [showBatch, batchText, batchProto, batchGroup]);

  const infoEntriesCount = nodes.filter(n => n.isInfoEntry).length;
  const visibleNodes = useMemo(
    () => (showInfoEntries ? nodes : nodes.filter(n => !n.isInfoEntry)),
    [nodes, showInfoEntries]
  );

  const filtered = useMemo(
    () =>
      visibleNodes.filter(n => {
        const isL2 = n.requiresSidecarEngine || ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(n.protocol);
        if (filter === 'NATIVE') return !isL2;
        if (filter === 'SIDECAR') return isL2;
        return true;
      }),
    [visibleNodes, filter]
  );

  const sortedNodes = useMemo(
    () => sortProxyNodes(filtered, sortState, { translateName: translateNodeName, locale }),
    [filtered, sortState, translateNodeName, locale]
  );

  function updateSortState(next: NodeSortState) {
    setSortState(next);
    saveNodeSort(next);
  }

  function handleColumnSort(col: Exclude<NodeSortField, 'recommended' | 'default'>) {
    updateSortState(toggleColumnSort(sortState, col));
  }

  const sortSelectValue = `${sortState.field}:${sortState.direction}`;
  const sortSelectOptions = useMemo(() => {
    const base = [
      { value: 'recommended:desc', label: t('nodes.sort.recommended'), sublabel: t('nodes.sort.recommendedSub') },
      { value: 'latency:asc', label: t('nodes.sort.latencyAsc') },
      { value: 'purity:desc', label: t('nodes.sort.purityDesc') },
      { value: 'ai:desc', label: t('nodes.sort.aiDesc') },
      { value: 'name:asc', label: t('nodes.sort.nameAsc') },
      { value: 'protocol:asc', label: t('nodes.sort.protocolAsc') },
      { value: 'default:desc', label: t('nodes.sort.defaultOrder'), sublabel: t('nodes.sort.defaultOrderSub') },
    ];
    if (!base.some(opt => opt.value === sortSelectValue)) {
      const reverseLabels: Record<string, string> = {
        'latency:desc': t('nodes.sort.latencyDesc'),
        'purity:asc': t('nodes.sort.purityAsc'),
        'ai:asc': t('nodes.sort.aiAsc'),
        'name:desc': t('nodes.sort.nameDesc'),
        'protocol:desc': t('nodes.sort.protocolDesc'),
      };
      const extraLabel = reverseLabels[sortSelectValue];
      if (extraLabel) {
        base.splice(1, 0, { value: sortSelectValue, label: extraLabel });
      }
    }
    return base;
  }, [sortSelectValue, t]);

  function handleSelectSort(val: string) {
    const [fieldRaw, dirRaw] = val.split(':');
    const field = fieldRaw as NodeSortField;
    const direction: NodeSortDirection = dirRaw === 'asc' ? 'asc' : 'desc';
    updateSortState({ field, direction });
  }

  function renderSortableTh(
    col: Exclude<NodeSortField, 'recommended' | 'default'>,
    label: string,
    opts?: { alignRight?: boolean; title?: string }
  ) {
    const isActive = sortState.field === col;
    const ariaSort: 'ascending' | 'descending' | 'none' = isActive
      ? (sortState.direction === 'asc' ? 'ascending' : 'descending')
      : 'none';
    return (
      <th className={opts?.alignRight ? 'num-r' : undefined} aria-sort={ariaSort}>
        <button
          type="button"
          className={`th-sort-btn ${isActive ? 'is-active' : ''} ${opts?.alignRight ? 'th-sort-btn--right' : ''}`}
          title={opts?.title ?? t('nodes.sort.clickToSort', { column: label })}
          onClick={() => handleColumnSort(col)}
        >
          <span>{label}</span>
          <span className="th-sort-arrows" aria-hidden="true">
            <span className={`th-sort-arrow th-sort-arrow--up ${isActive && sortState.direction === 'asc' ? 'is-on' : ''}`} />
            <span className={`th-sort-arrow th-sort-arrow--down ${isActive && sortState.direction === 'desc' ? 'is-on' : ''}`} />
          </span>
        </button>
      </th>
    );
  }

  async function handleQuickParseUri() {
    const trimmed = mQuickUri.trim();
    if (!trimmed) return;
    try {
      const res = await api.previewBatch(trimmed, mProto, mGroup);
      const first = res.items.find(it => it.node)?.node;
      if (!first) {
        const rawErr = res.items[0]?.errorReason;
        onToast(rawErr ? translateBackend(rawErr) : t('nodes.toast.uriUnrecognized'));
        return;
      }
      setMProto(first.protocol);
      setMName(first.name);
      setMHost(first.host);
      setMPort(String(first.port));
      setMUser(first.username ?? '');
      setMPass(first.password ?? '');
      if (first.method) setMMethod(first.method);
      setMSni(first.sni ?? '');
      setMInsecure(!!first.allowInsecure);
      const ex = first.extra ?? {};
      if (first.protocol === 'VLESS') {
        setMVlessSecurity(ex.security || 'reality');
        setMVlessFlow(ex.flow || '');
        setMVlessPbk(ex.pbk || '');
        setMVlessSid(ex.sid || '');
        setMVlessFp(ex.fp || 'chrome');
      } else if (first.protocol === 'HYSTERIA2') {
        setMHy2Obfs(ex.obfs || '');
        setMHy2ObfsPass(ex['obfs-password'] || '');
      } else if (first.protocol === 'TUIC') {
        setMTuicCc(ex.congestion_control || 'bbr');
      } else if (first.protocol === 'WIREGUARD') {
        setMWgPubKey(ex.publickey || '');
        setMWgAddr(ex.address || '10.0.0.2/32');
        setMWgMtu(ex.mtu || '1280');
      }
      onToast(t('nodes.toast.uriParsed', { protocol: first.protocol }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.uriParseFailed'));
    }
  }

  async function handleSaveManual(e: React.FormEvent) {
    e.preventDefault();
    const extra: Record<string, string> = {};
    if (mProto === 'VLESS') {
      extra.security = mVlessSecurity;
      if (mVlessFlow.trim()) extra.flow = mVlessFlow.trim();
      if (mVlessSecurity === 'reality') {
        if (mVlessPbk.trim()) extra.pbk = mVlessPbk.trim();
        if (mVlessSid.trim()) extra.sid = mVlessSid.trim();
      }
      if (mVlessFp.trim()) extra.fp = mVlessFp.trim();
    } else if (mProto === 'HYSTERIA2') {
      if (mHy2Obfs.trim()) extra.obfs = mHy2Obfs.trim();
      if (mHy2ObfsPass.trim()) extra['obfs-password'] = mHy2ObfsPass.trim();
    } else if (mProto === 'TUIC') {
      extra.congestion_control = mTuicCc;
    } else if (mProto === 'WIREGUARD') {
      if (mWgPubKey.trim()) extra.publickey = mWgPubKey.trim();
      if (mWgAddr.trim()) extra.address = mWgAddr.trim();
      if (mWgMtu.trim()) extra.mtu = mWgMtu.trim();
    }

    const supportsTls = ['HTTPS', 'TROJAN', 'VLESS', 'HYSTERIA2', 'TUIC'].includes(mProto);
    await api.addManualNode({
      protocol: mProto,
      name: mName,
      group: mGroup,
      host: mHost,
      port: Number(mPort) || (mProto === 'WIREGUARD' ? 51820 : supportsTls ? 443 : 1080),
      username: mUser || undefined,
      password: mPass || undefined,
      method: mProto === 'SHADOWSOCKS' ? mMethod : undefined,
      sni: supportsTls && mSni.trim() ? mSni.trim() : undefined,
      allowInsecure: supportsTls ? mInsecure : false,
      extra: Object.keys(extra).length > 0 ? extra : undefined
    });
    setMHost('');
    setMName('');
    setMSni('');
    setMQuickUri('');
    onCloseModals();
    await onReload();
    onToast(t('nodes.toast.manualAdded', { protocol: mProto }));
  }

  async function handleFetchSubscription() {
    if (!subUrl.trim() || fetchingSub) return;
    setFetchingSub(true);
    try {
      const targetGroup = batchGroup || t('nodes.defaults.subscriptionGroup');
      const res = await api.fetchSubscription(subUrl.trim(), targetGroup, subProxy);
      setBatchText(res.rawText);
      setPreview(res.preview);
      setSubDetectedFormat(res.detectedFormat);
      if (res.suggestedTitle && !subName.trim()) setSubName(res.suggestedTitle);
      const nextSaved = { url: subUrl.trim(), group: targetGroup, proxy: subProxy.trim() };
      setSavedSub(nextSaved);
      try {
        window.localStorage.setItem('aph_saved_sub_meta', JSON.stringify(nextSaved));
      } catch { }
      const meta = res.suggestedTitle
        ? `${res.detectedFormat} · ${res.suggestedTitle}`
        : res.detectedFormat;
      onToast(t('nodes.toast.subFetched', {
        meta,
        valid: res.preview.validCount,
        duplicate: res.preview.duplicateCount
      }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.subFetchFailed'));
    } finally {
      setFetchingSub(false);
    }
  }

  async function handleRefreshBackendSub(sub: SubscriptionSourceDto) {
    if (refreshingSubId) return;
    setRefreshingSubId(sub.id);
    try {
      const res = await api.refreshSubscription(sub.id);
      await onReload();
      const d = res.diff;
      onToast(t('nodes.toast.subRefreshed', {
        name: translateNodeName(sub.name),
        added: d.addedCount,
        updated: d.updatedCount,
        drift: d.driftCount
      }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.subRefreshFailed'));
    } finally {
      setRefreshingSubId(null);
    }
  }

  function openDeleteSubModal(sub: SubscriptionSourceDto) {
    setDeleteSubTarget(sub);
    setDeleteSubWithNodes(true);
  }

  async function handleConfirmDeleteSub() {
    if (!deleteSubTarget || deletingSub) return;
    const sub = deleteSubTarget;
    const removeNodes = deleteSubWithNodes;
    setDeletingSub(true);
    try {
      const res = await api.deleteSubscription(sub.id, removeNodes);
      setDeleteSubTarget(null);
      await onReload();
      const name = translateNodeName(sub.name);
      if (!removeNodes) {
        onToast(t('nodes.toast.subRemoved', { name }));
      } else {
        const removedCount = res.removedNodes ?? 0;
        const keptCount = res.keptBoundNodes ?? 0;
        if (keptCount > 0) {
          onToast(t('nodes.toast.subRemovedWithNodesAndKept', { name, removed: removedCount, kept: keptCount }));
        } else {
          onToast(t('nodes.toast.subRemovedWithNodes', { name, removed: removedCount }));
        }
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.subRemoveFailed'));
    } finally {
      setDeletingSub(false);
    }
  }

  async function handleApproveInsecure(node: ProxyNode) {
    try {
      await api.approveNodeInsecure(node.id);
      await onReload();
      onToast(t('nodes.toast.insecureApproved', { name: translateNodeName(node.name) }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.insecureApproveFailed'));
    }
  }

  async function handleQuickRefreshSavedSub() {
    if (!savedSub?.url || refreshingSavedSub) return;
    setRefreshingSavedSub(true);
    try {
      const targetGroup = savedSub.group || t('nodes.defaults.subscriptionGroup');
      const fetched = await api.fetchSubscription(savedSub.url, targetGroup, savedSub.proxy);
      if (fetched.preview.validCount === 0) {
        onToast(t('nodes.toast.savedSubUpToDate', { count: fetched.preview.duplicateCount }));
        return;
      }
      const imported = await api.importBatch(fetched.rawText, 'SOCKS5', targetGroup);
      await onReload();
      onToast(t('nodes.toast.savedSubRefreshed', {
        added: imported.addedCount,
        duplicate: imported.duplicateCount
      }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.subRefreshFailed'));
    } finally {
      setRefreshingSavedSub(false);
    }
  }

  const savedSubHostHint = (() => {
    if (!savedSub?.url) return '';
    try {
      return new URL(savedSub.url).host;
    } catch {
      return t('nodes.toolbar.savedSubFallback');
    }
  })();

  function formatCompactCred(node: ProxyNode): string {
    if (node.protocol === 'SHADOWSOCKS') return node.method ?? 'AEAD';
    if (node.protocol === 'TROJAN') return node.sni ? `SNI ${node.sni}` : 'TLS 1.3';
    if (node.protocol === 'WIREGUARD') return t('nodes.cred.wireguardKey');
    if (node.username) {
      return node.username.length > 14 ? `${node.username.slice(0, 8)}…` : node.username;
    }
    return node.hasCredential || node.password ? t('nodes.cred.encrypted') : t('nodes.cred.none');
  }

  const previewItems = (preview?.items ?? []).filter(it => {
    const kw = previewSearch.trim().toLowerCase();
    if (!kw) return true;
    const text = `${it.node?.name ?? ''} ${it.node?.host ?? ''} ${it.node?.protocol ?? ''} ${it.rawLine}`.toLowerCase();
    return text.includes(kw);
  });

  const protocolBreakdown = Object.entries(
    (preview?.items ?? []).reduce<Record<string, number>>((acc, it) => {
      if (it.valid && it.node) {
        acc[it.node.protocol] = (acc[it.node.protocol] ?? 0) + 1;
      }
      return acc;
    }, {})
  );

  async function handleImportBatch() {
    if (importingBatch) return;
    setImportingBatch(true);
    try {
      if (importMode === 'subscription' && saveSubToBackend && subUrl.trim()) {
        const res = await api.upsertSubscription({
          name: subName.trim() || undefined,
          url: subUrl.trim(),
          group: batchGroup || t('nodes.defaults.subscriptionGroup'),
          proxyUrl: subProxy.trim() || undefined,
          autoRefreshHours: subAutoHours
        });
        onCloseModals();
        await onReload();
        const d = res.diff;
        onToast(t('nodes.toast.subManaged', {
          name: translateNodeName(res.subscription.name),
          added: d.addedCount,
          total: d.totalInSubscription
        }));
        return;
      }

      const res = await api.importBatch(batchText, batchProto, batchGroup);
      onCloseModals();
      await onReload();
      onToast(t('nodes.toast.batchImported', {
        added: res.addedCount,
        duplicate: res.duplicateCount,
        errors: res.errorCount
      }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.batchImportFailed'));
    } finally {
      setImportingBatch(false);
    }
  }

  async function handleVerifyOne(id: string) {
    if (verifyingIds[id]) {
      singleVerifyAbortsRef.current[id]?.abort();
      delete singleVerifyAbortsRef.current[id];
      setVerifyingIds(prev => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
      onToast(t('nodes.toast.verifyOneCancelled'));
      return;
    }

    const ctrl = new AbortController();
    singleVerifyAbortsRef.current[id] = ctrl;
    setVerifyingIds(prev => ({ ...prev, [id]: true }));
    onToast(t('nodes.toast.verifyingOne'));
    try {
      const res = await api.verifyNode(id, ctrl.signal);
      await onReload();
      onToast(
        res.status === 'online'
          ? t('nodes.toast.verifyOneOnline', { ip: maskIp(res.exitIp, privacyMode), ms: res.latencyMs ?? 1 })
          : t('nodes.toast.verifyOneOffline', { reason: translateIspSummary(res.ispSummary) })
      );
    } catch (err) {
      if (!(err instanceof DOMException && err.name === 'AbortError')) {
        onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.verifyFailed'));
        void onReload();
      }
    } finally {
      delete singleVerifyAbortsRef.current[id];
      setVerifyingIds(prev => {
        const next = { ...prev };
        delete next[id];
        return next;
      });
    }
  }

  async function handleVerifyAll() {
    if (testingAll) {
      verifyAbortRef.current?.abort();
      verifyAbortRef.current = null;
      setTestingAll(false);
      onToast(t('nodes.toast.verifyAllCancelled'));
      return;
    }

    const ctrl = new AbortController();
    verifyAbortRef.current = ctrl;
    setTestingAll(true);
    try {
      await api.verifyAllNodes(ctrl.signal);
      await onReload();
      onToast(t('nodes.toast.verifyAllDone'));
    } catch (err) {
      if (!(err instanceof DOMException && err.name === 'AbortError')) {
        onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.verifyAllInterrupted'));
      }
    } finally {
      verifyAbortRef.current = null;
      setTestingAll(false);
    }
  }

  async function handleDelete(id: string) {
    await api.deleteNode(id);
    await onReload();
    onToast(t('nodes.toast.nodeRemoved'));
  }

  async function handleCheckNodePurity(node: ProxyNode, force = false) {
    if (purityCheckingId) return;
    setPurityCheckingId(node.id);
    try {
      const updated = await api.checkNodePurity(node.id, force);
      await onReload();
      if (updated.purity) {
        setPurityModalNode(updated);
        onToast(t('nodes.toast.purityResult', {
          name: translateNodeName(updated.name),
          score: updated.purity.score,
          grade: updated.purity.grade,
          label: translatePurityLabel(updated.purity.grade, updated.purity.gradeLabel, updated.purity.confidence)
        }));
      } else {
        onToast(t('nodes.toast.purityNoExitIp', { name: translateNodeName(updated.name) }));
      }
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.purityCheckFailed'));
    } finally {
      setPurityCheckingId(null);
    }
  }

  async function handleCheckAllPurity() {
    if (checkingPurityAll) return;
    setCheckingPurityAll(true);
    try {
      const res = await api.checkAllNodesPurity(false);
      await onReload();
      const extra: string[] = [];
      if ((res.skippedOffline ?? 0) > 0) extra.push(tp('nodes.toast.puritySkippedOffline', res.skippedOffline!));
      if ((res.skippedNoExitIp ?? 0) > 0) extra.push(tp('nodes.toast.puritySkippedNoIp', res.skippedNoExitIp!));
      const suffix = extra.length > 0
        ? t('nodes.toast.puritySkippedSuffix', { details: extra.join(t('nodes.common.listSeparator')) })
        : '';
      onToast(res.analyzed > 0
        ? t('nodes.toast.purityAllDone', { analyzed: res.analyzed, total: res.totalCandidates, suffix })
        : t('nodes.toast.purityAllCached', { suffix }));
    } catch (err) {
      onToast(err instanceof Error ? translateBackend(err.message) : t('nodes.toast.purityAllFailed'));
    } finally {
      setCheckingPurityAll(false);
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 18 }}>
      <div className="surface-card">
        <div style={{ padding: '14px 18px', display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: 10 }}>
          <div className="nodes-toolbar-left">
            <SegmentedTabs<'all' | 'NATIVE' | 'SIDECAR'>
              value={filter}
              onChange={setFilter}
              items={[
                { value: 'all', label: t('nodes.filter.all'), count: visibleNodes.length },
                {
                  value: 'NATIVE',
                  label: t('nodes.filter.native'),
                  count: visibleNodes.filter(n => !(n.requiresSidecarEngine || ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(n.protocol))).length
                },
                {
                  value: 'SIDECAR',
                  label: t('nodes.filter.sidecar'),
                  count: visibleNodes.filter(n => n.requiresSidecarEngine || ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(n.protocol)).length
                }
              ]}
            />
            <CustomSelect
              variant="light"
              size="sm"
              className="nodes-sort-select"
              minMenuWidth={228}
              value={sortSelectValue}
              options={sortSelectOptions}
              onChange={handleSelectSort}
              ariaLabel={t('nodes.sort.ariaLabel')}
              prefixIcon={
                <svg width={12} height={12} viewBox="0 0 16 16" fill="none" aria-hidden="true">
                  <path d="M5.5 3.5v9m0-9L3 6m2.5-2.5L8 6M10.5 12.5v-9m0 9L8 10m2.5 2.5L13 10" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
                </svg>
              }
            />
          </div>

          <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
            {onToggleAutoHealthCheck && (
              <button
                type="button"
                className="btn-pill btn-soft btn-sm"
                disabled={togglingPatrol}
                style={{
                  border: autoHealthCheckEnabled ? '1px solid rgba(16, 185, 129, 0.28)' : '1px solid transparent',
                  color: autoHealthCheckEnabled ? 'var(--accent-emerald-text)' : 'var(--text-muted)'
                }}
                title={t('nodes.toolbar.autoCheckTitle', { minutes: autoHealthCheckMinutes })}
                onClick={async () => {
                  setTogglingPatrol(true);
                  try {
                    await onToggleAutoHealthCheck();
                  } finally {
                    setTogglingPatrol(false);
                  }
                }}
              >
                <span className={`live-sync-dot ${autoHealthCheckEnabled ? 'on' : ''}`} />
                <span>
                  {autoHealthCheckEnabled
                    ? t('nodes.toolbar.autoCheckOn', { minutes: autoHealthCheckMinutes })
                    : t('nodes.toolbar.autoCheckOff')}
                </span>
              </button>
            )}
            {savedSub?.url && subscriptions.length === 0 && (
              <button
                type="button"
                className="btn-pill btn-soft btn-sm"
                title={t('nodes.toolbar.refreshSavedSubTitle', { host: savedSubHostHint })}
                onClick={handleQuickRefreshSavedSub}
                disabled={refreshingSavedSub}
              >
                <RefreshSpinIcon size={13} spinning={refreshingSavedSub} />
                <span>{refreshingSavedSub ? t('nodes.toolbar.syncing') : t('nodes.toolbar.refreshSub')}</span>
              </button>
            )}
            <button
              type="button"
              className="btn-pill btn-soft btn-sm"
              disabled={checkingPurityAll}
              title={t('nodes.toolbar.purityAllTitle')}
              onClick={handleCheckAllPurity}
            >
              <RefreshSpinIcon size={13} spinning={checkingPurityAll} />
              <span>{checkingPurityAll ? t('nodes.toolbar.purityChecking') : t('nodes.toolbar.purityCheck')}</span>
            </button>
            <button type="button" className={`btn-pill btn-sm ${testingAll ? 'btn-coral' : 'btn-soft'}`} onClick={handleVerifyAll}>
              <RefreshSpinIcon size={13} spinning={testingAll} />
              <span>{testingAll ? t('nodes.toolbar.cancelVerify') : t('nodes.toolbar.verifyAll')}</span>
            </button>
            <button type="button" className="btn-pill btn-soft btn-sm" onClick={onOpenManual}>
              <PlusIcon size={12} />
              <span>{t('nodes.toolbar.addManual')}</span>
            </button>
            <button type="button" className="btn-pill btn-indigo btn-sm" onClick={onOpenBatch}>
              <UploadBatchIcon size={13} />
              <span>{t('nodes.toolbar.batchImport')}</span>
            </button>
          </div>
        </div>

        {(trafficPools.length > 0 || subscriptions.length > 0 || infoEntriesCount > 0) && (
          <>
            <div className="soft-divider" />
            <div className="sub-quota-strip">
              {(trafficPools.length > 0 ? trafficPools : subscriptions.map(s => ({
                id: s.id,
                name: s.name,
                group: s.group,
                isManagedSubscription: true,
                autoRefreshHours: s.autoRefreshHours,
                lastError: s.lastError,
                nodeCount: s.nodeCount,
                infoEntryCount: s.infoEntryCount ?? 0,
                usedBytes: s.uploadBytes != null || s.downloadBytes != null ? (s.uploadBytes ?? 0) + (s.downloadBytes ?? 0) : null,
                totalBytes: s.totalBytes,
                remainingBytes: s.remainingBytes,
                usedPercent: null,
                remainingPercent: null,
                expireAt: s.expireAt,
                remainingDays: null,
                resetInDays: s.resetInDays,
                tone: 'ok' as const
              }))).map(pool => {
                const subObj = pool.isManagedSubscription ? subscriptions.find(s => s.id === pool.id) : undefined;
                const isBusy = refreshingSubId === pool.id;
                const poolDisplayName = translateNodeName(pool.name);
                const remText = pool.remainingBytes != null
                  ? t('nodes.subStrip.remaining', { size: formatBytes(pool.remainingBytes) })
                  : t('nodes.subStrip.trafficNormal');
                const totalText = pool.totalBytes != null && pool.usedBytes != null
                  ? (pool.usedPercent != null
                    ? t('nodes.subStrip.usedWithPct', {
                      used: formatBytes(pool.usedBytes),
                      total: formatBytes(pool.totalBytes),
                      percent: pool.usedPercent
                    })
                    : t('nodes.subStrip.used', {
                      used: formatBytes(pool.usedBytes),
                      total: formatBytes(pool.totalBytes)
                    }))
                  : (pool.isManagedSubscription
                    ? t('nodes.subStrip.managedSource')
                    : t('nodes.subStrip.extractedFromInfo'));
                const barWidth = pool.remainingPercent != null
                  ? Math.max(4, pool.remainingPercent)
                  : (pool.remainingBytes != null ? 100 : 100);

                return (
                  <div key={pool.id} className="sub-quota-card">
                    <div style={{ minWidth: 0 }}>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                        <span className="cell-ellipsis" style={{ fontWeight: 700, fontSize: 12.5, maxWidth: 145 }} title={poolDisplayName}>
                          {poolDisplayName}
                        </span>
                        <span className="pill-tag pill-tag--xs tag-indigo num">{tp('nodes.subStrip.nodesCount', pool.nodeCount)}</span>
                      </div>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 6, marginTop: 4, fontSize: 10.5, color: 'var(--text-muted)', flexWrap: 'wrap' }}>
                        {pool.autoRefreshHours > 0 && (
                          <span className="pill-tag pill-tag--xs tag-emerald num">
                            {t('nodes.subStrip.autoHours', { hours: pool.autoRefreshHours })}
                          </span>
                        )}
                        {pool.lastError && (
                          <span className="pill-tag pill-tag--xs tag-coral" title={translateBackend(pool.lastError)}>
                            {t('nodes.subStrip.syncError')}
                          </span>
                        )}
                        {pool.infoEntryCount > 0 && (
                          <button
                            type="button"
                            className="btn-link-subtle"
                            onClick={() => setShowInfoEntries(v => !v)}
                          >
                            {showInfoEntries
                              ? tp('nodes.subStrip.collapseInfoEntries', pool.infoEntryCount)
                              : tp('nodes.subStrip.collapsedInfoEntries', pool.infoEntryCount)}
                          </button>
                        )}
                      </div>
                    </div>

                    <div style={{ display: 'flex', flexDirection: 'column', gap: 5, minWidth: 0 }}>
                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap', fontSize: 11.5 }}>
                        <span className="num">
                          <strong style={{
                            color: pool.tone === 'critical'
                              ? 'var(--accent-coral-text)'
                              : (pool.tone === 'warn' ? 'var(--accent-amber-text)' : 'var(--accent-emerald-text)')
                          }}>
                            {remText}
                          </strong>
                          <span style={{ color: 'var(--text-muted)', marginLeft: 8, fontSize: 11 }}>{totalText}</span>
                        </span>
                        <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                          {pool.expireAt && (
                            <span className={`pill-tag pill-tag--xs num ${pool.tone === 'critical' ? 'tag-coral' : (pool.tone === 'warn' ? 'tag-amber' : 'tag-neutral')}`}>
                              {t('nodes.subStrip.expiresAt', { date: formatDate(pool.expireAt) })}
                              {pool.remainingDays != null
                                ? ` (${tp('nodes.subStrip.daysLeft', Math.max(0, pool.remainingDays))})`
                                : ''}
                            </span>
                          )}
                          {pool.resetInDays != null && (
                            <span className="pill-tag pill-tag--xs tag-neutral num">
                              {tp('nodes.subStrip.resetInDays', pool.resetInDays)}
                            </span>
                          )}
                        </div>
                      </div>
                      <div className="meter-track" style={{ height: 7 }}>
                        <div className={`meter-fill tone-${pool.tone}`} style={{ width: `${barWidth}%` }} />
                      </div>
                    </div>

                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
                      {subObj && (
                        <>
                          <button
                            type="button"
                            className="btn-pill btn-soft btn-sm btn-tbl"
                            disabled={Boolean(refreshingSubId)}
                            onClick={() => handleRefreshBackendSub(subObj)}
                          >
                            <RefreshSpinIcon size={11} spinning={isBusy} />
                            <span>{isBusy ? t('nodes.toolbar.syncing') : t('common.actions.refresh')}</span>
                          </button>
                          <button
                            type="button"
                            style={{ border: 'none', background: 'transparent', color: 'var(--text-muted)', cursor: 'pointer', fontSize: 12, padding: '0 4px' }}
                            title={t('nodes.subStrip.removeSubTitle')}
                            aria-label={t('nodes.subStrip.removeSubTitle')}
                            onClick={() => openDeleteSubModal(subObj)}
                          >
                            ✕
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                );
              })}

              {trafficPools.length === 0 && infoEntriesCount > 0 && (
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 11.5, color: 'var(--text-secondary)' }}>
                  <span>{tp('nodes.subStrip.autoCollapsedHint', infoEntriesCount)}</span>
                  <button type="button" className="btn-pill btn-soft btn-sm btn-tbl" onClick={() => setShowInfoEntries(v => !v)}>
                    {showInfoEntries ? t('nodes.subStrip.hideInfoEntries') : t('nodes.subStrip.expandInfoEntries')}
                  </button>
                </div>
              )}
            </div>
          </>
        )}

        <div className="soft-divider" />

        <div className="table-scroll-wrap">
          <table className="clean-table clean-table--nodes">
            <thead>
              <tr>
                {renderSortableTh('name', t('nodes.table.colNameGroup'))}
                {renderSortableTh('protocol', t('nodes.table.colProtocol'))}
                <th>{t('nodes.table.colEndpoint')}</th>
                {renderSortableTh('purity', t('nodes.table.colExit'), {
                  title: `${t('nodes.sort.colPurityHint')} · ${t('nodes.sort.clickToSort', { column: t('nodes.table.colExit') })}`
                })}
                {renderSortableTh('ai', t('nodes.table.colReachability'))}
                {renderSortableTh('latency', t('nodes.table.colLatency'), { alignRight: true })}
                <th className="num-r sticky-col-right">{t('nodes.table.colActions')}</th>
              </tr>
            </thead>
            <tbody>
              {sortedNodes.map(n => {
                const displayName = translateNodeName(n.name);
                const displayGroup = translateNodeName(n.group);
                const isDirectPin = sortState.field !== 'default' && isDirectPhysicalNode(n);
                const purityFresh = isPurityFreshForNode(n);
                const compactProto = n.protocol === 'DIRECT_PHYSICAL'
                  ? t('nodes.table.directPhysicalShort')
                  : (n.protocol === 'SHADOWSOCKS'
                    ? 'SS'
                    : (n.protocol === 'HYSTERIA2'
                      ? 'HY2'
                      : (n.protocol === 'WIREGUARD' ? 'WG' : n.protocol)));
                const endpointText = n.protocol === 'DIRECT_PHYSICAL'
                  ? `${n.host}:${n.port}`
                  : maskEndpoint(n.host, n.port, privacyMode);
                const endpointSubText = n.method
                  ? t('nodes.table.subCipher', { method: n.method })
                  : (n.sni
                    ? t('nodes.table.subSni', { sni: maskGeneric(n.sni, privacyMode) })
                    : (n.username
                      ? t('nodes.table.subAuth', { user: maskGeneric(n.username, privacyMode) })
                      : (n.hasCredential ? t('nodes.table.subEncrypted') : t('nodes.cred.none'))));
                const maskedExitIp = maskIp(n.exitIp, privacyMode);
                const purityLabel = n.purity
                  ? translatePurityLabel(n.purity.grade, n.purity.gradeLabel, n.purity.confidence)
                  : '';
                const translatedIsp = translateIspSummary(n.ispSummary);

                return (
                  <tr key={n.id}>
                    <td>
                      <div className="cell-ellipsis" style={{ fontWeight: 600, maxWidth: 'clamp(156px, 15vw, 340px)' }} title={displayName}>
                        {displayName}
                      </div>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 5, marginTop: 2 }}>
                        <span className="cell-ellipsis" style={{ fontSize: 11, color: 'var(--text-muted)', maxWidth: 'clamp(148px, 14vw, 300px)' }} title={displayGroup}>
                          {displayGroup}
                        </span>
                        {isDirectPin && (
                          <span className="pill-tag pill-tag--xs tag-indigo">{t('nodes.sort.pinnedDirectBadge')}</span>
                        )}
                        {n.allowInsecure && !n.insecureApproved && (
                          <span className="pill-tag pill-tag--xs tag-amber">{t('nodes.table.pendingCert')}</span>
                        )}
                      </div>
                    </td>
                    <td className="nowrap">
                      <div style={{ display: 'inline-flex', alignItems: 'center', gap: 4 }}>
                        <span
                          className={`pill-tag pill-tag--xs ${n.requiresSidecarEngine ? 'tag-amber' : 'tag-indigo'} mono`}
                          title={n.protocol === 'DIRECT_PHYSICAL' ? t('nodes.table.directPhysicalTitle') : n.protocol}
                        >
                          {compactProto}
                        </span>
                        {n.requiresSidecarEngine && (
                          <span className="pill-tag pill-tag--xs tag-neutral" title={t('nodes.table.sidecarEngineTitle')}>L2</span>
                        )}
                      </div>
                    </td>
                    <td>
                      <div className="mono cell-ellipsis" style={{ fontSize: 11.5, maxWidth: 'clamp(184px, 16vw, 340px)' }} title={endpointText}>
                        {endpointText}
                      </div>
                      <div className="num cell-ellipsis" style={{ fontSize: 10.5, color: 'var(--text-muted)', maxWidth: 'clamp(184px, 16vw, 340px)' }} title={endpointSubText}>
                        {endpointSubText}
                      </div>
                    </td>
                    <td>
                      <div style={{ display: 'flex', alignItems: 'center', gap: 5 }}>
                        <span className="num cell-ellipsis" style={{ fontWeight: 600, maxWidth: 'clamp(118px, 11vw, 220px)' }} title={maskedExitIp}>
                          {maskedExitIp}
                        </span>
                        {n.protocol !== 'DIRECT_PHYSICAL' && !n.isInfoEntry && (
                          n.purity ? (
                            <button
                              type="button"
                              className={`purity-pill-btn tone-${n.purity.tone} num ${!purityFresh ? 'is-stale' : ''}`}
                              title={t(
                                purityFresh ? 'nodes.table.purityPillTitle' : 'nodes.sort.stalePurityTitle',
                                {
                                  score: n.purity.score,
                                  grade: n.purity.grade,
                                  label: purityLabel
                                }
                              )}
                              onClick={() => setPurityModalNode(n)}
                            >
                              {n.purity.grade} {n.purity.score}
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="purity-pill-btn tone-idle"
                              disabled={purityCheckingId === n.id}
                              title={n.status === 'offline' ? t('nodes.table.purityOfflineTitle') : t('nodes.table.purityCheckTitle')}
                              onClick={() => void handleCheckNodePurity(n, false)}
                            >
                              {purityCheckingId === n.id
                                ? t('nodes.table.purityCheckingShort')
                                : (n.status === 'offline' ? t('nodes.table.needOnline') : t('nodes.table.purityCheckShort'))}
                            </button>
                          )
                        )}
                      </div>
                      <div className="cell-ellipsis" style={{ fontSize: 11, color: 'var(--text-secondary)', maxWidth: 'clamp(162px, 16vw, 340px)' }} title={n.purity?.asnOrg ? `${purityLabel} · ${n.purity.asnOrg}` : translatedIsp}>
                        {n.purity
                          ? `${purityLabel}${n.purity.isDualIsp ? ` · ${t('nodes.purity.dualIspTag')}` : ''}${n.purity.isBroadcastIp ? ` · ${t('nodes.purity.broadcastIpTag')}` : ''}`
                          : translatedIsp}
                      </div>
                    </td>
                    <td>
                      <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap', maxWidth: 'clamp(162px, 15vw, 320px)' }}>
                        {n.aiReachability.map(tag => {
                          const displayTag = translatePurityBadge(tag);
                          const isBad =
                            tag.includes('✕') ||
                            tag.includes('×') ||
                            displayTag.includes(t('nodes.status.timeout')) ||
                            /timeout|timed out|тайм-аут/i.test(displayTag);
                          return (
                            <span key={tag} className={`pill-tag pill-tag--xs ${isBad ? 'tag-coral' : 'tag-neutral'}`}>
                              {displayTag}
                            </span>
                          );
                        })}
                      </div>
                    </td>
                    <td
                      className="num-r num nowrap"
                      style={{
                        fontWeight: 700,
                        color: n.status === 'offline' ? 'var(--accent-coral-text)' : (n.latencyMs ? 'var(--accent-emerald-text)' : 'var(--text-muted)')
                      }}
                    >
                      <div>{n.latencyMs ? `${n.latencyMs} ms` : (n.status === 'offline' ? t('nodes.status.timeout') : t('nodes.status.pending'))}</div>
                      {n.lastCheckedAt && (
                        <div style={{ fontSize: 10, fontWeight: 400, color: 'var(--text-muted)' }}>
                          {formatTime(n.lastCheckedAt)}
                        </div>
                      )}
                    </td>
                    <td className="num-r nowrap sticky-col-right">
                      <div style={{ display: 'inline-flex', gap: 5 }}>
                        {n.allowInsecure && !n.insecureApproved && (
                          <button type="button" className="btn-pill btn-indigo btn-sm btn-tbl" onClick={() => handleApproveInsecure(n)}>
                            {t('nodes.table.approve')}
                          </button>
                        )}
                        <button
                          type="button"
                          className={`btn-pill btn-sm btn-tbl ${verifyingIds[n.id] ? 'btn-coral' : 'btn-soft'}`}
                          onClick={() => handleVerifyOne(n.id)}
                        >
                          {verifyingIds[n.id] ? <RefreshSpinIcon size={11} spinning /> : null}
                          <span>{verifyingIds[n.id] ? t('common.actions.cancel') : t('nodes.table.verify')}</span>
                        </button>
                        {n.id !== 'direct-phy' && (
                          <button type="button" className="btn-pill btn-soft btn-sm btn-tbl" onClick={() => handleDelete(n.id)}>
                            {t('common.actions.delete')}
                          </button>
                        )}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>

      {/* 移除订阅源确认弹窗（支持一键联动批量删除订阅节点） */}
      {deleteSubTarget && (() => {
        const linkedCount = nodes.filter(
          n => n.sourceSubscriptionId === deleteSubTarget.id && !n.isInfoEntry
        ).length;
        const displayCount = linkedCount > 0 ? linkedCount : deleteSubTarget.nodeCount;
        const subTitle = translateNodeName(deleteSubTarget.name);
        return (
          <div className="modal-backdrop" onClick={() => { if (!deletingSub) setDeleteSubTarget(null); }}>
            <div className="modal-surface" style={{ maxWidth: 440, width: '92vw' }} onClick={e => e.stopPropagation()}>
              <div style={{ padding: '16px 20px 12px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
                <div className="card-title-sm cell-ellipsis" title={subTitle}>
                  {t('nodes.subStrip.deleteModalTitle', { name: subTitle })}
                </div>
                <button
                  type="button"
                  className="btn-pill btn-soft btn-sm"
                  disabled={deletingSub}
                  onClick={() => setDeleteSubTarget(null)}
                >
                  {t('common.actions.close')}
                </button>
              </div>
              <div className="soft-divider" />
              <div style={{ padding: '14px 20px 18px', display: 'flex', flexDirection: 'column', gap: 12 }}>
                <div style={{ fontSize: 12.5, color: 'var(--text-secondary)', lineHeight: 1.5 }}>
                  {t('nodes.subStrip.deleteModalSummary', { count: displayCount })}
                </div>
                <label
                  style={{
                    display: 'flex',
                    alignItems: 'flex-start',
                    gap: 9,
                    padding: '10px 12px',
                    borderRadius: 10,
                    background: 'var(--bg-subtle)',
                    border: deleteSubWithNodes ? '1px solid rgba(239, 68, 68, 0.32)' : '1px solid var(--divider)',
                    cursor: deletingSub ? 'not-allowed' : 'pointer',
                  }}
                >
                  <input
                    type="checkbox"
                    checked={deleteSubWithNodes}
                    disabled={deletingSub}
                    onChange={e => setDeleteSubWithNodes(e.target.checked)}
                    style={{ marginTop: 2, accentColor: 'var(--accent-coral-text)', cursor: 'pointer' }}
                  />
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 3 }}>
                    <span style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text-primary)' }}>
                      {t('nodes.subStrip.deleteWithNodesLabel', { count: displayCount })}
                    </span>
                    <span style={{ fontSize: 11, color: 'var(--text-muted)', lineHeight: 1.45 }}>
                      {t('nodes.subStrip.deleteWithNodesHint')}
                    </span>
                  </div>
                </label>
                <div style={{ display: 'flex', justifyContent: 'flex-end', gap: 8, marginTop: 4 }}>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    disabled={deletingSub}
                    onClick={() => setDeleteSubTarget(null)}
                  >
                    {t('common.actions.cancel')}
                  </button>
                  <button
                    type="button"
                    className={`btn-pill btn-sm ${deleteSubWithNodes ? 'btn-coral' : 'btn-indigo'}`}
                    disabled={deletingSub}
                    onClick={() => void handleConfirmDeleteSub()}
                  >
                    {deletingSub
                      ? t('nodes.subStrip.deletingBtn')
                      : (deleteSubWithNodes
                        ? t('nodes.subStrip.deleteConfirmWithNodes')
                        : t('nodes.subStrip.deleteConfirmOnlySub'))}
                  </button>
                </div>
              </div>
            </div>
          </div>
        );
      })()}

      {/* 线路五维纯净度与风控体检弹窗 */}
      {purityModalNode && (() => {
        const curNode = nodes.find(x => x.id === purityModalNode.id) ?? purityModalNode;
        const rep = curNode.purity;
        const modalGradeLabel = rep
          ? translatePurityLabel(rep.grade, rep.gradeLabel, rep.confidence)
          : '';
        return (
          <div className="modal-backdrop" onClick={() => setPurityModalNode(null)}>
            <div className="modal-surface" style={{ maxWidth: 560, width: '92vw' }} onClick={e => e.stopPropagation()}>
              <div style={{ padding: '16px 20px 12px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
                <div style={{ minWidth: 0 }}>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                    <span className="card-title-sm cell-ellipsis" style={{ maxWidth: 280 }}>{translateNodeName(curNode.name)}</span>
                    {rep && (
                      <span className={`purity-pill-btn tone-${rep.tone} num`} style={{ cursor: 'default' }}>
                        {t('nodes.purity.modalGradeBadge', {
                          grade: rep.grade,
                          score: rep.score,
                          label: modalGradeLabel
                        })}
                      </span>
                    )}
                  </div>
                  <div className="mono" style={{ fontSize: 11, color: 'var(--text-muted)', marginTop: 3 }}>
                    {t('nodes.purity.exitLabel')} {maskIp(curNode.exitIp, privacyMode)}
                    {rep?.asn ? ` · ${rep.asn}` : ''}
                    {rep?.asnOrg ? ` (${rep.asnOrg})` : ''}
                  </div>
                  {rep && (
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap', marginTop: 4 }}>
                      <span className={`pill-tag pill-tag--xs ${rep.confidence === 'high' ? 'tag-emerald' : (rep.confidence === 'low' ? 'tag-amber' : 'tag-indigo')}`}>
                        {rep.confidence === 'high'
                          ? t('nodes.purity.confidenceHigh')
                          : (rep.confidence === 'low' ? t('nodes.purity.confidenceLow') : t('nodes.purity.confidenceMedium'))}
                      </span>
                      {(rep.dataSources?.length ?? 0) > 0 && (
                        <span style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>
                          {t('nodes.purity.dataSources', { sources: rep.dataSources!.join(' + ') })}
                        </span>
                      )}
                    </div>
                  )}
                </div>
                <div style={{ display: 'flex', gap: 6, flexShrink: 0 }}>
                  <button
                    type="button"
                    className="btn-pill btn-soft btn-sm"
                    disabled={purityCheckingId === curNode.id}
                    onClick={() => void handleCheckNodePurity(curNode, true)}
                  >
                    {purityCheckingId === curNode.id ? t('nodes.toolbar.purityChecking') : t('nodes.purity.recheck')}
                  </button>
                  <button type="button" className="btn-pill btn-soft btn-sm" onClick={() => setPurityModalNode(null)}>
                    {t('common.actions.close')}
                  </button>
                </div>
              </div>
              <div className="soft-divider" />

              {rep ? (
                <div style={{ padding: '14px 20px 18px', display: 'flex', flexDirection: 'column', gap: 12 }}>
                  <div style={{ display: 'grid', gridTemplateColumns: 'repeat(3, 1fr)', gap: 8 }}>
                    <div style={{ background: 'var(--bg-subtle)', borderRadius: 9, padding: '8px 10px' }}>
                      <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('nodes.purity.cardAsnType')}</div>
                      <div style={{ fontSize: 12, fontWeight: 700, marginTop: 2 }}>
                        {formatAsnType(rep)}
                      </div>
                    </div>
                    <div style={{ background: 'var(--bg-subtle)', borderRadius: 9, padding: '8px 10px' }}>
                      <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('nodes.purity.cardGeoTz')}</div>
                      <div className="num" style={{ fontSize: 12, fontWeight: 700, marginTop: 2 }}>
                        {rep.countryCode ?? '—'}
                        {rep.isBroadcastIp ? ` (${t('nodes.purity.broadcastFrom', { country: rep.asnCountryCode ?? '—' })})` : ''}
                        {rep.exitTimezone ? ` · ${rep.exitTimezone.split('/').pop()}` : ''}
                      </div>
                    </div>
                    <div style={{ background: 'var(--bg-subtle)', borderRadius: 9, padding: '8px 10px' }}>
                      <div style={{ fontSize: 10.5, color: 'var(--text-muted)' }}>{t('nodes.purity.cardReputation')}</div>
                      <div className="num" style={{ fontSize: 12, fontWeight: 700, marginTop: 2, color: rep.cloudflareChallenged || rep.isTor ? 'var(--accent-coral-text)' : undefined }}>
                        {rep.cloudflareChallenged
                          ? t('nodes.purity.cfChallenged')
                          : (rep.ipqsFraudScore != null
                            ? t('nodes.purity.ipqsScore', { score: rep.ipqsFraudScore })
                            : (rep.proxyCheckRisk != null
                              ? (rep.isProxyOrVpn
                                ? t('nodes.purity.riskScoreProxy', { score: rep.proxyCheckRisk })
                                : t('nodes.purity.riskScore', { score: rep.proxyCheckRisk }))
                              : (rep.isProxyOrVpn ? t('nodes.purity.publicProxyFlag') : t('nodes.purity.noBlacklist'))))}
                      </div>
                    </div>
                  </div>

                  <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                    {rep.dimensions.map(dim => (
                      <div key={dim.key} className="quota-win-row">
                        <div className="quota-win-top">
                          <span className="quota-win-lbl">{translateDimLabel(dim.key, dim.label)}</span>
                          <span className="quota-win-val num">
                            {dim.score} / {dim.maxScore}
                            <span style={{ fontWeight: 400, color: 'var(--text-muted)', marginLeft: 6, fontSize: 10.5 }}>
                              · {translateBackend(dim.detail)}
                            </span>
                          </span>
                        </div>
                        <div className="meter-track" style={{ height: 5 }}>
                          <div
                            className={`meter-fill tone-${dim.tone}`}
                            style={{ width: `${Math.max(4, Math.round((dim.score * 100) / Math.max(1, dim.maxScore)))}%` }}
                          />
                        </div>
                      </div>
                    ))}
                  </div>

                  {rep.riskFlags.length > 0 && (
                    <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                      {rep.riskFlags.map(f => (
                        <span key={f} className="pill-tag pill-tag--xs tag-amber">{translatePurityBadge(f)}</span>
                      ))}
                    </div>
                  )}

                  {rep.recommendations.length > 0 && (
                    <div style={{ background: 'var(--bg-subtle)', borderRadius: 10, padding: '10px 12px', display: 'flex', flexDirection: 'column', gap: 5 }}>
                      <div style={{ fontSize: 11.5, fontWeight: 700, color: 'var(--text-primary)' }}>{t('nodes.purity.recommendationsTitle')}</div>
                      {rep.recommendations.map((r, i) => (
                        <div key={i} style={{ fontSize: 11.5, color: 'var(--text-secondary)', lineHeight: 1.45 }}>• {translateBackend(r)}</div>
                      ))}
                    </div>
                  )}
                </div>
              ) : (
                <div style={{ padding: 28, textAlign: 'center', fontSize: 12.5, color: 'var(--text-muted)' }}>
                  {t('nodes.purity.emptyReport')}
                </div>
              )}
            </div>
          </div>
        );
      })()}

      {/* 手动添加弹窗（支持 L1 + L2 全协议动态表单与链接回填） */}
      {showManual && (
        <div className="modal-backdrop" onClick={onCloseModals}>
          <form className="modal-surface" style={{ maxWidth: 560 }} onSubmit={handleSaveManual} onClick={e => e.stopPropagation()}>
            <div style={{ padding: '18px 22px 14px', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <div style={{ fontSize: 15, fontWeight: 700 }}>{t('nodes.manual.title')}</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {t('nodes.manual.subtitle')}
                </div>
              </div>
              <button type="button" className="btn-pill btn-soft btn-sm" onClick={onCloseModals}>
                {t('common.actions.close')}
              </button>
            </div>
            <div className="soft-divider" />
            <div style={{ padding: '16px 22px', display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 11, maxHeight: '68vh', overflowY: 'auto' }}>
              {/* 快捷粘贴单条节点链接回填 */}
              <div style={{ gridColumn: 'span 2', display: 'flex', gap: 8, alignItems: 'center' }}>
                <input
                  className="clean-input mono"
                  style={{ flex: 1 }}
                  placeholder={t('nodes.manual.quickUriPlaceholder')}
                  value={mQuickUri}
                  onChange={e => setMQuickUri(e.target.value)}
                />
                <button type="button" className="btn-pill btn-soft btn-sm" style={{ flexShrink: 0 }} onClick={handleQuickParseUri}>
                  {t('nodes.manual.parseUriBtn')}
                </button>
              </div>

              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('nodes.manual.protocolLabel')}
                </div>
                <CustomSelect
                  variant="light"
                  value={mProto}
                  options={protocolOptions}
                  onChange={v => {
                    const next = v as ProxyProtocol;
                    setMProto(next);
                    if (next === 'WIREGUARD' && (mPort === '1080' || mPort === '443')) setMPort('51820');
                    else if (['HTTPS', 'TROJAN', 'VLESS', 'HYSTERIA2', 'TUIC'].includes(next) && mPort === '1080') setMPort('443');
                  }}
                  ariaLabel={t('nodes.manual.protocolAria')}
                />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('nodes.manual.nameLabel')}
                </div>
                <input className="clean-input" placeholder={t('nodes.manual.namePlaceholder')} value={mName} onChange={e => setMName(e.target.value)} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('nodes.manual.hostLabel')}
                </div>
                <input className="clean-input mono" required placeholder={t('nodes.manual.hostPlaceholder')} value={mHost} onChange={e => setMHost(e.target.value)} />
              </div>
              <div>
                <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                  {t('nodes.manual.portLabel')}
                </div>
                <input className="clean-input num" required value={mPort} onChange={e => setMPort(e.target.value)} />
              </div>

              {/* 协议专属动态字段 */}
              {mProto === 'SHADOWSOCKS' && (
                <>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.ssMethodLabel')}
                    </div>
                    <CustomSelect
                      variant="light"
                      value={mMethod}
                      options={SS_METHOD_OPTIONS}
                      onChange={setMMethod}
                      ariaLabel={t('nodes.manual.ssMethodAria')}
                    />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.passwordKeyRequired')}
                    </div>
                    <input className="clean-input mono" type="password" value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                </>
              )}

              {(mProto === 'TROJAN' || mProto === 'HTTPS') && (
                <>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.tlsSniOptional')}
                    </div>
                    <input className="clean-input mono" placeholder={t('nodes.manual.sniPlaceholder')} value={mSni} onChange={e => setMSni(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {mProto === 'TROJAN' ? t('nodes.manual.trojanPasswordRequired') : t('nodes.manual.passwordOptional')}
                    </div>
                    <input className="clean-input mono" type="password" value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                  {mProto === 'HTTPS' && (
                    <div style={{ gridColumn: 'span 2' }}>
                      <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                        {t('nodes.manual.usernameOptional')}
                      </div>
                      <input className="clean-input mono" value={mUser} onChange={e => setMUser(e.target.value)} />
                    </div>
                  )}
                </>
              )}

              {(mProto === 'SOCKS5' || mProto === 'SOCKS4' || mProto === 'HTTP') && (
                <>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.usernameOptional')}
                    </div>
                    <input className="clean-input mono" value={mUser} onChange={e => setMUser(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.passwordOptional')}
                    </div>
                    <input className="clean-input mono" type="password" value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                </>
              )}

              {mProto === 'VLESS' && (
                <>
                  <div style={{ gridColumn: 'span 2' }}>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.uuidRequired')}
                    </div>
                    <input className="clean-input mono" required placeholder="xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" value={mUser} onChange={e => setMUser(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.vlessSecurityLabel')}
                    </div>
                    <CustomSelect
                      variant="light"
                      value={mVlessSecurity}
                      options={vlessSecurityOptions}
                      onChange={setMVlessSecurity}
                      ariaLabel={t('nodes.manual.vlessSecurityAria')}
                    />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.vlessSniLabel')}
                    </div>
                    <input className="clean-input mono" placeholder={t('nodes.manual.vlessSniPlaceholder')} value={mSni} onChange={e => setMSni(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.flowOptional')}
                    </div>
                    <input className="clean-input mono" placeholder="xtls-rprx-vision" value={mVlessFlow} onChange={e => setMVlessFlow(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.utlsFingerprintLabel')}
                    </div>
                    <input className="clean-input mono" placeholder="chrome" value={mVlessFp} onChange={e => setMVlessFp(e.target.value)} />
                  </div>
                  {mVlessSecurity === 'reality' && (
                    <>
                      <div>
                        <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                          {t('nodes.manual.realityPbkLabel')}
                        </div>
                        <input className="clean-input mono" placeholder={t('nodes.manual.realityPbkPlaceholder')} value={mVlessPbk} onChange={e => setMVlessPbk(e.target.value)} />
                      </div>
                      <div>
                        <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                          {t('nodes.manual.realitySidLabel')}
                        </div>
                        <input className="clean-input mono" placeholder={t('nodes.manual.realitySidPlaceholder')} value={mVlessSid} onChange={e => setMVlessSid(e.target.value)} />
                      </div>
                    </>
                  )}
                </>
              )}

              {mProto === 'HYSTERIA2' && (
                <>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.authPasswordRequired')}
                    </div>
                    <input className="clean-input mono" type="password" required value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.tlsSniOptional')}
                    </div>
                    <input className="clean-input mono" placeholder={t('nodes.manual.sniPlaceholder')} value={mSni} onChange={e => setMSni(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.obfsTypeOptional')}
                    </div>
                    <input className="clean-input mono" placeholder={t('nodes.manual.obfsTypePlaceholder')} value={mHy2Obfs} onChange={e => setMHy2Obfs(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.obfsPasswordOptional')}
                    </div>
                    <input className="clean-input mono" type="password" value={mHy2ObfsPass} onChange={e => setMHy2ObfsPass(e.target.value)} />
                  </div>
                </>
              )}

              {mProto === 'TUIC' && (
                <>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.uuidRequired')}
                    </div>
                    <input className="clean-input mono" required value={mUser} onChange={e => setMUser(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.passwordLabel')}
                    </div>
                    <input className="clean-input mono" type="password" value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.tlsSniOptional')}
                    </div>
                    <input className="clean-input mono" placeholder={t('nodes.manual.sniPlaceholder')} value={mSni} onChange={e => setMSni(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.tuicCcLabel')}
                    </div>
                    <CustomSelect
                      variant="light"
                      value={mTuicCc}
                      options={tuicCcOptions}
                      onChange={setMTuicCc}
                      ariaLabel={t('nodes.manual.tuicCcAria')}
                    />
                  </div>
                </>
              )}

              {mProto === 'WIREGUARD' && (
                <>
                  <div style={{ gridColumn: 'span 2' }}>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.wgPrivateKeyRequired')}
                    </div>
                    <input className="clean-input mono" type="password" required value={mPass} onChange={e => setMPass(e.target.value)} />
                  </div>
                  <div style={{ gridColumn: 'span 2' }}>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.wgPeerPublicKeyRequired')}
                    </div>
                    <input className="clean-input mono" required value={mWgPubKey} onChange={e => setMWgPubKey(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.wgAddressLabel')}
                    </div>
                    <input className="clean-input mono" placeholder="10.0.0.2/32" value={mWgAddr} onChange={e => setMWgAddr(e.target.value)} />
                  </div>
                  <div>
                    <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                      {t('nodes.manual.wgMtuLabel')}
                    </div>
                    <input className="clean-input num" placeholder="1280" value={mWgMtu} onChange={e => setMWgMtu(e.target.value)} />
                  </div>
                </>
              )}

              <div style={{ gridColumn: 'span 2', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12 }}>
                <div style={{ flex: 1 }}>
                  <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 5 }}>
                    {t('nodes.manual.groupLabel')}
                  </div>
                  <input className="clean-input" value={mGroup} onChange={e => setMGroup(e.target.value)} />
                </div>
                {['HTTPS', 'TROJAN', 'VLESS', 'HYSTERIA2', 'TUIC'].includes(mProto) && (
                  <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 12, color: 'var(--text-secondary)', marginTop: 18, cursor: 'pointer', flexShrink: 0 }}>
                    <input type="checkbox" checked={mInsecure} onChange={e => setMInsecure(e.target.checked)} />
                    <span>{t('nodes.manual.skipTlsVerify')}</span>
                  </label>
                )}
              </div>
            </div>
            <div className="modal-footer-bar">
              <button type="button" className="btn-pill btn-soft" onClick={onCloseModals}>
                {t('common.actions.cancel')}
              </button>
              <button type="submit" className="btn-pill btn-indigo">
                {t('nodes.manual.saveBtn')}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* 批量导入与机场订阅拉取弹窗（重构优雅双模式工作台） */}
      {showBatch && (
        <div className="modal-backdrop" onClick={onCloseModals}>
          <div className="modal-surface wide-import" onClick={e => e.stopPropagation()}>
            {/* 头部：标题 + 模式切换 + 关闭 */}
            <div style={{ padding: '16px 22px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 12, flexWrap: 'wrap' }}>
              <div style={{ minWidth: 0 }}>
                <div style={{ fontSize: 15.5, fontWeight: 700, color: 'var(--text-primary)' }}>{t('nodes.batch.title')}</div>
                <div style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {t('nodes.batch.subtitle')}
                </div>
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                <SegmentedTabs<'subscription' | 'text'>
                  value={importMode}
                  onChange={setImportMode}
                  items={[
                    { value: 'subscription', label: t('nodes.batch.modeSubscription') },
                    { value: 'text', label: t('nodes.batch.modeText') }
                  ]}
                />
                <button type="button" className="btn-pill btn-soft btn-sm" onClick={onCloseModals}>
                  {t('common.actions.close')}
                </button>
              </div>
            </div>
            <div className="soft-divider" />

            {/* 主体双栏工作区 */}
            <div className="import-modal-body">
              {/* 左栏：订阅拉取 或 文本粘贴 */}
              <div style={{ display: 'flex', flexDirection: 'column', gap: 12, minWidth: 0 }}>
                {importMode === 'subscription' ? (
                  <>
                    <div className="import-sub-card">
                      <div>
                        <div style={{ fontSize: 11.5, fontWeight: 600, color: 'var(--text-secondary)', marginBottom: 6 }}>
                          {t('nodes.batch.subUrlLabel')}
                        </div>
                        <input
                          className="clean-input mono"
                          placeholder="https://example.com/config?token=..."
                          value={subUrl}
                          onChange={e => setSubUrl(e.target.value)}
                        />
                      </div>

                      <div className="import-meta-grid">
                        <div>
                          <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 5 }}>
                            {t('nodes.batch.subNameLabel')}
                          </div>
                          <input
                            className="clean-input"
                            placeholder={t('nodes.batch.subNamePlaceholder')}
                            value={subName}
                            onChange={e => setSubName(e.target.value)}
                          />
                        </div>
                        <div>
                          <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 5 }}>
                            {t('nodes.batch.subProxyLabel')}
                          </div>
                          <input
                            className="clean-input mono"
                            placeholder={t('nodes.batch.subProxyPlaceholder')}
                            title={t('nodes.batch.subProxyTitle')}
                            value={subProxy}
                            onChange={e => setSubProxy(e.target.value)}
                          />
                        </div>
                      </div>

                      <div className="import-meta-grid">
                        <div>
                          <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 5 }}>
                            {t('nodes.batch.groupLabel')}
                          </div>
                          <input
                            className="clean-input"
                            placeholder={t('nodes.batch.groupPlaceholder')}
                            value={batchGroup}
                            onChange={e => setBatchGroup(e.target.value)}
                          />
                        </div>
                        <div style={{ display: 'flex', flexDirection: 'column', justifyContent: 'flex-end', gap: 5 }}>
                          <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 11.5, color: 'var(--text-secondary)', cursor: 'pointer' }}>
                            <input type="checkbox" checked={saveSubToBackend} onChange={e => setSaveSubToBackend(e.target.checked)} />
                            <span>{t('nodes.batch.saveSubToPool')}</span>
                          </label>
                          {saveSubToBackend && (
                            <label style={{ display: 'inline-flex', alignItems: 'center', gap: 6, fontSize: 11, color: 'var(--text-muted)', cursor: 'pointer' }}>
                              <input
                                type="checkbox"
                                checked={subAutoHours > 0}
                                onChange={e => setSubAutoHours(e.target.checked ? 6 : 0)}
                              />
                              <span>{t('nodes.batch.autoRefreshHint')}</span>
                            </label>
                          )}
                        </div>
                      </div>

                      <button
                        type="button"
                        className="btn-pill btn-indigo"
                        style={{ width: '100%', justifyContent: 'center', height: 36 }}
                        disabled={!subUrl.trim() || fetchingSub}
                        onClick={handleFetchSubscription}
                      >
                        <RefreshSpinIcon size={13} spinning={fetchingSub} />
                        <span>{fetchingSub ? t('nodes.batch.fetchingSub') : t('nodes.batch.fetchSubBtn')}</span>
                      </button>
                    </div>

                    {/* 解析摘要卡片（取代丑陋的 Base64 原始乱码展示） */}
                    <div className="import-sub-card" style={{ flex: 1, justifyContent: 'space-between' }}>
                      <div>
                        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: 8 }}>
                          <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-primary)' }}>
                            {subDetectedFormat
                              ? t('nodes.batch.detectedFormat', { format: subDetectedFormat })
                              : t('nodes.batch.supportedFormatsTitle')}
                          </span>
                          {subDetectedFormat && (
                            <span className="pill-tag tag-emerald">{t('nodes.batch.parseReady')}</span>
                          )}
                        </div>

                        {protocolBreakdown.length > 0 ? (
                          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6, marginTop: 6 }}>
                            {protocolBreakdown.map(([proto, count]) => {
                              const isL2 = ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(proto);
                              return (
                                <span key={proto} className={`pill-tag ${isL2 ? 'tag-indigo' : 'tag-emerald'} mono`}>
                                  {proto} · {count}
                                </span>
                              );
                            })}
                          </div>
                        ) : (
                          <div style={{ fontSize: 11.5, color: 'var(--text-muted)', lineHeight: 1.7 }}>
                            {t('nodes.batch.supportedLine1Prefix')}
                            <strong>Clash / Mihomo YAML</strong>
                            {t('nodes.batch.supportedLine1Mid')}
                            <strong>Base64 / v2rayN</strong>
                            {t('nodes.batch.supportedLine1Suffix')}
                            <br />
                            {t('nodes.batch.supportedLine2')}
                            <br />
                            {t('nodes.batch.supportedLine3')}
                          </div>
                        )}
                      </div>

                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', paddingTop: 10, borderTop: '1px solid var(--divider)' }}>
                        <span style={{ fontSize: 11, color: 'var(--text-muted)' }}>
                          {t('nodes.batch.needRawTextHint')}
                        </span>
                        <button
                          type="button"
                          className="btn-pill btn-soft btn-sm"
                          onClick={() => setImportMode('text')}
                        >
                          {t('nodes.batch.viewRawTextBtn')}
                        </button>
                      </div>
                    </div>
                  </>
                ) : (
                  <>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                      <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
                        {t('nodes.batch.pasteLabel')}
                      </span>
                      <button
                        type="button"
                        style={{ border: 'none', background: 'transparent', color: 'var(--text-muted)', fontSize: 11.5, cursor: 'pointer' }}
                        onClick={() => { setBatchText(''); setSubDetectedFormat(null); }}
                      >
                        {t('common.actions.clear')}
                      </button>
                    </div>
                    <textarea
                      className="clean-textarea mono"
                      rows={10}
                      style={{ resize: 'none', lineHeight: 1.55, wordBreak: 'break-all', height: 224 }}
                      placeholder={t('nodes.batch.textareaPlaceholder')}
                      value={batchText}
                      onChange={e => setBatchText(e.target.value)}
                    />
                    <div className="import-meta-grid">
                      <div>
                        <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 5 }}>
                          {t('nodes.batch.defaultProtoLabel')}
                        </div>
                        <CustomSelect
                          variant="light"
                          value={batchProto}
                          options={l1DefaultProtocolOptions}
                          onChange={v => setBatchProto(v as ProxyProtocol)}
                          ariaLabel={t('nodes.batch.defaultProtoAria')}
                        />
                      </div>
                      <div>
                        <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--text-muted)', marginBottom: 5 }}>
                          {t('nodes.batch.groupLabel')}
                        </div>
                        <input
                          className="clean-input"
                          value={batchGroup}
                          onChange={e => setBatchGroup(e.target.value)}
                        />
                      </div>
                    </div>
                  </>
                )}
              </div>

              {/* 右栏：实时解析与去重预览列表 */}
              <div style={{ display: 'flex', flexDirection: 'column', gap: 10, minWidth: 0 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
                  <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--text-secondary)' }}>
                    {t('nodes.batch.previewTitle')}
                  </span>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                    <span className="pill-tag tag-emerald num">
                      {t('nodes.batch.validBadge', { count: preview?.validCount ?? 0 })}
                    </span>
                    {(preview?.duplicateCount ?? 0) > 0 && (
                      <span className="pill-tag tag-neutral num">
                        {t('nodes.batch.duplicateBadge', { count: preview?.duplicateCount })}
                      </span>
                    )}
                    {(preview?.errorCount ?? 0) > 0 && (
                      <span className="pill-tag tag-coral num">
                        {t('nodes.batch.errorBadge', { count: preview?.errorCount })}
                      </span>
                    )}
                  </div>
                </div>

                <input
                  className="clean-input"
                  style={{ height: 32, fontSize: 12 }}
                  placeholder={t('nodes.batch.previewSearchPlaceholder')}
                  value={previewSearch}
                  onChange={e => setPreviewSearch(e.target.value)}
                />

                <div className="import-preview-shell">
                  {previewItems.length === 0 ? (
                    <div style={{ margin: 'auto', textAlign: 'center', padding: 28, color: 'var(--text-muted)', fontSize: 12 }}>
                      {previewSearch.trim() ? t('nodes.batch.previewNoMatch') : t('nodes.batch.previewEmpty')}
                    </div>
                  ) : (
                    previewItems.map(it => {
                      const isL2 = it.node && ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(it.node.protocol);
                      const tagClass = it.valid
                        ? (isL2 ? 'tag-indigo' : 'tag-emerald')
                        : (it.isDuplicate ? 'tag-neutral' : 'tag-coral');
                      const previewTitle = it.valid && it.node
                        ? translateNodeName(it.node.name)
                        : (privacyMode ? t('nodes.batch.maskedRawLine') : it.rawLine);
                      const previewErrorText = it.errorReason ? translateBackend(it.errorReason) : '';
                      return (
                        <div key={it.lineNumber} className="import-preview-row">
                          <span className="import-row-idx num">{String(it.lineNumber).padStart(2, '0')}</span>
                          <div className="import-row-text">
                            <div
                              className="import-row-title"
                              title={previewTitle}
                            >
                              {it.valid && it.node
                                ? translateNodeName(it.node.name)
                                : (privacyMode ? maskGeneric(it.rawLine, true) : it.rawLine)}
                            </div>
                            <div
                              className="import-row-sub num"
                              style={{ color: it.valid ? 'var(--text-secondary)' : (it.isDuplicate ? 'var(--text-muted)' : 'var(--accent-coral-text)') }}
                              title={it.valid && it.node ? maskEndpoint(it.node.host, it.node.port, privacyMode) : previewErrorText}
                            >
                              {it.valid && it.node
                                ? `${maskEndpoint(it.node.host, it.node.port, privacyMode)} · ${formatCompactCred(it.node)}`
                                : previewErrorText}
                            </div>
                          </div>
                          <span className={`pill-tag ${tagClass} mono`} style={{ flexShrink: 0 }}>
                            {it.valid && it.node
                              ? it.node.protocol
                              : (it.isDuplicate ? t('nodes.batch.tagDuplicate') : t('nodes.batch.tagError'))}
                          </span>
                        </div>
                      );
                    })
                  )}
                </div>
              </div>
            </div>

            {/* 底部汇总与操作栏 */}
            <div className="modal-footer-bar" style={{ justifyContent: 'space-between' }}>
              <span className="num" style={{ fontSize: 12, color: 'var(--text-muted)' }}>
                {t('nodes.batch.footerPrefix')}
                <strong style={{ color: 'var(--text-primary)' }}>{preview?.validCount ?? 0}</strong>
                {tp('nodes.batch.footerSuffix', preview?.validCount ?? 0, {
                  group: batchGroup || t('nodes.defaults.batchGroup')
                })}
              </span>
              <div style={{ display: 'flex', gap: 10 }}>
                <button type="button" className="btn-pill btn-soft" onClick={onCloseModals}>
                  {t('common.actions.cancel')}
                </button>
                <button type="button" className="btn-pill btn-indigo" disabled={!preview || preview.validCount === 0} onClick={handleImportBatch}>
                  {tp('nodes.batch.confirmImportBtn', preview?.validCount ?? 0)}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
