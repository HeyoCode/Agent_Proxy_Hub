import type { ProxyNode } from '../api';

export type NodeSortField =
  | 'recommended'
  | 'default'
  | 'name'
  | 'protocol'
  | 'purity'
  | 'ai'
  | 'latency';

export type NodeSortDirection = 'asc' | 'desc';

export interface NodeSortState {
  field: NodeSortField;
  direction: NodeSortDirection;
}

export const NODE_SORT_STORAGE_KEY = 'aph_nodes_sort_pref';

/** 首次进入默认采用「综合推荐」排序 */
export const DEFAULT_NODE_SORT: NodeSortState = {
  field: 'recommended',
  direction: 'desc',
};

/** 点击各列首次进入的默认方向 */
export function getDefaultDirectionForField(field: NodeSortField): NodeSortDirection {
  switch (field) {
    case 'name':
    case 'protocol':
    case 'latency':
      return 'asc';
    case 'recommended':
    case 'purity':
    case 'ai':
    case 'default':
    default:
      return 'desc';
  }
}

export function loadSavedNodeSort(): NodeSortState {
  try {
    const raw = window.localStorage.getItem(NODE_SORT_STORAGE_KEY);
    if (!raw) return DEFAULT_NODE_SORT;
    const parsed = JSON.parse(raw) as Partial<NodeSortState>;
    const validFields: NodeSortField[] = [
      'recommended',
      'default',
      'name',
      'protocol',
      'purity',
      'ai',
      'latency',
    ];
    if (
      parsed.field &&
      validFields.includes(parsed.field) &&
      (parsed.direction === 'asc' || parsed.direction === 'desc')
    ) {
      return { field: parsed.field, direction: parsed.direction };
    }
  } catch {
    // 忽略本地存储读取异常
  }
  return DEFAULT_NODE_SORT;
}

export function saveNodeSort(state: NodeSortState): void {
  try {
    window.localStorage.setItem(NODE_SORT_STORAGE_KEY, JSON.stringify(state));
  } catch {
    // 忽略存储配额等异常
  }
}

/**
 * 点击表头列时的三态循环：
 * 1) 切到新列 → 使用该列默认推荐方向
 * 2) 再次点击当前列 → 反转方向
 * 3) 第三次点击 → 回到「综合推荐」（默认）
 */
export function toggleColumnSort(
  current: NodeSortState,
  column: Exclude<NodeSortField, 'recommended' | 'default'>
): NodeSortState {
  const defaultDir = getDefaultDirectionForField(column);
  if (current.field !== column) {
    return { field: column, direction: defaultDir };
  }
  if (current.direction === defaultDir) {
    return { field: column, direction: defaultDir === 'asc' ? 'desc' : 'asc' };
  }
  return DEFAULT_NODE_SORT;
}

export interface AiReachabilityMetrics {
  /** 可达 AI 平台数（0~3） */
  okCount: number;
  /** 明确失败的 AI 平台数（Claude ✕ 等） */
  failCount: number;
  /** 是否命中 Cloudflare 拦截盾 */
  cfChallenged: boolean;
  /** 是否已执行过 AI 探测（包含全挂或部分通） */
  hasProbed: boolean;
  /** 可达 AI 平台的平均延迟 (ms)，不可用时为 null */
  avgMs: number | null;
}

/** 解析后端 aiReachability 标签数组，提取可比较的量化指标 */
export function parseAiReachability(tags: string[] | undefined | null): AiReachabilityMetrics {
  if (!Array.isArray(tags) || tags.length === 0) {
    return { okCount: 0, failCount: 0, cfChallenged: false, hasProbed: false, avgMs: null };
  }
  let okCount = 0;
  let failCount = 0;
  let cfChallenged = false;
  let msSum = 0;
  let msCount = 0;

  for (const raw of tags) {
    const lower = raw.toLowerCase();
    if (lower.includes('1020') || raw.includes('CF盾') || lower.includes('challenge')) {
      cfChallenged = true;
      failCount += 1;
      continue;
    }
    const isFailed = raw.includes('✕') || raw.includes('×') || /http\s*[45]\d\d/i.test(raw);
    if (isFailed) {
      failCount += 1;
      continue;
    }
    const msMatch = raw.match(/(\d+)\s*ms/i);
    if (msMatch) {
      okCount += 1;
      const val = Number(msMatch[1]);
      if (Number.isFinite(val) && val > 0) {
        msSum += val;
        msCount += 1;
      }
    }
  }

  const hasProbed = okCount > 0 || failCount > 0 || cfChallenged;
  return {
    okCount,
    failCount,
    cfChallenged,
    hasProbed,
    avgMs: msCount > 0 ? Math.round(msSum / msCount) : null,
  };
}

/** 判断节点是否为内置物理网卡直出通道 */
export function isDirectPhysicalNode(node: ProxyNode): boolean {
  return node.id === 'direct-phy' || node.protocol === 'DIRECT_PHYSICAL';
}

/** 判断节点当前纯净度报告是否对应当前真实出口 IP（离线或出口 IP 已变则视为陈旧） */
export function isPurityFreshForNode(node: ProxyNode): boolean {
  if (!node.purity) return false;
  const exitIp = (node.exitIp ?? '').trim();
  const hasRealIp = Boolean(exitIp) && exitIp !== '—';
  if (!hasRealIp) return false;
  const analyzedIp = (node.purity.analyzedExitIp ?? '').trim();
  if (analyzedIp && analyzedIp.toLowerCase() !== exitIp.toLowerCase()) {
    return false;
  }
  return true;
}

function getEffectiveLatency(node: ProxyNode): number | null {
  if (node.status !== 'online') return null;
  if (typeof node.latencyMs === 'number' && Number.isFinite(node.latencyMs) && node.latencyMs > 0) {
    return node.latencyMs;
  }
  return null;
}

function getStatusRank(node: ProxyNode): number {
  if (node.status === 'online') return 0;
  if (node.status === 'unverified') return 1;
  return 2; // offline
}

function getPurityRankScore(node: ProxyNode): number | null {
  if (!node.purity) return null;
  return node.purity.score;
}

function compareNullableNumbers(
  a: number | null,
  b: number | null,
  direction: NodeSortDirection
): number {
  if (a === null && b === null) return 0;
  if (a === null) return 1; // 缺失值始终沉底
  if (b === null) return -1;
  return direction === 'asc' ? a - b : b - a;
}

function isL2Node(node: ProxyNode): boolean {
  return Boolean(
    node.requiresSidecarEngine ||
      ['VLESS', 'HYSTERIA2', 'TUIC', 'WIREGUARD'].includes(node.protocol)
  );
}

/**
 * 综合推荐比较器：
 * 1) 在线优先（在线 > 待测 > 离线）
 * 2) 未触发 CF 盾优先
 * 3) AI 可用平台数降序（3/3 > 2/3 > 1/3 > 0/3）
 * 4) 有效纯净度分数降序（优先当前出口 IP 有效评分，其次历史评分）
 * 5) 实测延迟升序（含 AI 平均延迟）
 * 6) 原始索引稳定兜底
 */
function compareRecommended(
  a: ProxyNode,
  b: ProxyNode,
  aiA: AiReachabilityMetrics,
  aiB: AiReachabilityMetrics
): number {
  const statusDiff = getStatusRank(a) - getStatusRank(b);
  if (statusDiff !== 0) return statusDiff;

  // 在线节点按综合质量排；待测/离线节点则按历史纯净度与名称排
  if (a.status === 'online' && b.status === 'online') {
    const cfDiff = Number(aiA.cfChallenged) - Number(aiB.cfChallenged);
    if (cfDiff !== 0) return cfDiff;

    const aiOkDiff = aiB.okCount - aiA.okCount;
    if (aiOkDiff !== 0) return aiOkDiff;

    const freshA = isPurityFreshForNode(a) ? getPurityRankScore(a) : null;
    const freshB = isPurityFreshForNode(b) ? getPurityRankScore(b) : null;
    const freshDiff = compareNullableNumbers(freshA, freshB, 'desc');
    if (freshDiff !== 0) return freshDiff;

    const latDiff = compareNullableNumbers(
      getEffectiveLatency(a),
      getEffectiveLatency(b),
      'asc'
    );
    if (latDiff !== 0) return latDiff;

    const aiMsDiff = compareNullableNumbers(aiA.avgMs, aiB.avgMs, 'asc');
    if (aiMsDiff !== 0) return aiMsDiff;
  } else {
    const purityDiff = compareNullableNumbers(
      getPurityRankScore(a),
      getPurityRankScore(b),
      'desc'
    );
    if (purityDiff !== 0) return purityDiff;
  }

  return 0;
}

export interface SortNodesOptions {
  translateName?: (name: string) => string;
  locale?: string;
}

/**
 * 对独立线路池节点执行稳定排序：
 * - 物理网卡直出通道（direct-phy）在排序模式下始终固定置顶（仅「默认顺序」保持后端原始顺序）
 * - 异常/缺失数据（离线、待测、未体检、连接超时）始终沉底
 */
export function sortProxyNodes(
  nodes: ProxyNode[],
  sort: NodeSortState,
  options?: SortNodesOptions
): ProxyNode[] {
  if (sort.field === 'default') {
    return nodes;
  }

  const translateName = options?.translateName ?? ((s: string) => s);
  const locale = options?.locale ?? 'zh-CN';
  const collator = new Intl.Collator(locale, { numeric: true, sensitivity: 'base' });

  const decorated = nodes.map((node, idx) => ({
    node,
    idx,
    isDirect: isDirectPhysicalNode(node),
    ai: parseAiReachability(node.aiReachability),
    displayName: translateName(node.name),
    displayGroup: translateName(node.group),
  }));

  decorated.sort((a, b) => {
    // 物理网卡直出通道固定置顶
    if (a.isDirect !== b.isDirect) {
      return a.isDirect ? -1 : 1;
    }

    let cmp = 0;
    switch (sort.field) {
      case 'recommended': {
        cmp = compareRecommended(a.node, b.node, a.ai, b.ai);
        if (sort.direction === 'asc') cmp = -cmp;
        break;
      }
      case 'name': {
        cmp = collator.compare(a.displayName, b.displayName);
        if (cmp === 0) cmp = collator.compare(a.displayGroup, b.displayGroup);
        if (sort.direction === 'desc') cmp = -cmp;
        break;
      }
      case 'protocol': {
        const tierDiff = Number(isL2Node(a.node)) - Number(isL2Node(b.node));
        cmp = tierDiff !== 0 ? tierDiff : a.node.protocol.localeCompare(b.node.protocol);
        if (sort.direction === 'desc') cmp = -cmp;
        if (cmp === 0) cmp = collator.compare(a.displayName, b.displayName);
        break;
      }
      case 'purity': {
        // 有效出口 IP 的纯净度优先于离线陈旧评分；无评分始终沉底
        const hasA = a.node.purity != null;
        const hasB = b.node.purity != null;
        if (hasA !== hasB) {
          cmp = hasA ? -1 : 1;
        } else if (hasA && hasB) {
          const freshA = isPurityFreshForNode(a.node);
          const freshB = isPurityFreshForNode(b.node);
          if (freshA !== freshB) {
            cmp = freshA ? -1 : 1;
          } else {
            cmp = compareNullableNumbers(
              getPurityRankScore(a.node),
              getPurityRankScore(b.node),
              sort.direction
            );
          }
        }
        if (cmp === 0) cmp = getStatusRank(a.node) - getStatusRank(b.node);
        if (cmp === 0) {
          cmp = compareNullableNumbers(
            getEffectiveLatency(a.node),
            getEffectiveLatency(b.node),
            'asc'
          );
        }
        break;
      }
      case 'ai': {
        // 未在线或未实测/连接超时节点始终沉底
        const onlineA = a.node.status === 'online' && a.ai.hasProbed;
        const onlineB = b.node.status === 'online' && b.ai.hasProbed;
        if (onlineA !== onlineB) {
          cmp = onlineA ? -1 : 1;
        } else if (onlineA && onlineB) {
          // 命中 CF 盾的节点即使有标签也视为劣于无盾节点
          const scoreA = a.ai.cfChallenged ? -1 : a.ai.okCount;
          const scoreB = b.ai.cfChallenged ? -1 : b.ai.okCount;
          cmp = sort.direction === 'desc' ? scoreB - scoreA : scoreA - scoreB;
          if (cmp === 0) {
            cmp = compareNullableNumbers(a.ai.avgMs, b.ai.avgMs, 'asc');
          }
        } else {
          cmp = getStatusRank(a.node) - getStatusRank(b.node);
        }
        if (cmp === 0) {
          cmp = compareNullableNumbers(
            getEffectiveLatency(a.node),
            getEffectiveLatency(b.node),
            'asc'
          );
        }
        break;
      }
      case 'latency': {
        // 离线 / 待测节点始终沉底，仅在有效延迟之间按升序/降序排列
        const latA = getEffectiveLatency(a.node);
        const latB = getEffectiveLatency(b.node);
        cmp = compareNullableNumbers(latA, latB, sort.direction);
        if (cmp === 0) cmp = getStatusRank(a.node) - getStatusRank(b.node);
        if (cmp === 0) cmp = b.ai.okCount - a.ai.okCount;
        if (cmp === 0) {
          cmp = compareNullableNumbers(
            getPurityRankScore(a.node),
            getPurityRankScore(b.node),
            'desc'
          );
        }
        break;
      }
    }

    return cmp !== 0 ? cmp : a.idx - b.idx;
  });

  return decorated.map(item => item.node);
}
