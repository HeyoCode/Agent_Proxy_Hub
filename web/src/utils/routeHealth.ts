import type { AccountPublicDto, AppSeat, ProxyNode } from '../api';
import { maskIp } from '../privacy';

export interface SeatRouteHealthSummary {
  seatNode: ProxyNode | null;
  relayNode: ProxyNode | null;
  hasRelayIssue: boolean;
  isOfflineDirect: boolean;
  hasOfflineAlert: boolean;
  recommendedOnlineNode: ProxyNode | null;
}

export interface AccountRouteRisk {
  effectiveNode: ProxyNode | null;
  isExplicitNode: boolean;
  isOfflineOrDisabled: boolean;
  willAutoFailover: boolean;
  recommendedOnlineNode: ProxyNode | null;
  needsPreSwitchConfirm: boolean;
}

/** 格式化节点代理入口（尊重隐私脱敏） */
export function formatNodeEndpoint(node: ProxyNode | null | undefined, privacyMode: boolean): string {
  if (!node || node.protocol === 'DIRECT_PHYSICAL' || !node.host) return '';
  const host = privacyMode ? maskIp(node.host, true) : node.host;
  return node.port > 0 ? `${host}:${node.port}` : host;
}

/** 从线路池按「席位备用 -> 同分组在线 -> 全局低延迟在线代理」挑选推荐在线节点 */
export function findRecommendedOnlineNode(
  nodes: ProxyNode[],
  seat: AppSeat | undefined,
  excludeNodeId?: string | null
): ProxyNode | null {
  const currentNode = excludeNodeId ? nodes.find(n => n.id === excludeNodeId) : undefined;
  const isHealthyProxy = (n: ProxyNode): boolean =>
    n.id !== excludeNodeId &&
    n.enabled &&
    !n.isInfoEntry &&
    n.protocol !== 'DIRECT_PHYSICAL' &&
    n.status === 'online';

  if (seat?.fallbackNodeId) {
    const fb = nodes.find(n => n.id === seat.fallbackNodeId && isHealthyProxy(n));
    if (fb) return fb;
  }

  const curGroup = currentNode?.group?.trim().toLowerCase() ?? '';
  if (curGroup) {
    const sameGroup = nodes
      .filter(n => isHealthyProxy(n) && (n.group?.trim().toLowerCase() ?? '') === curGroup)
      .sort((a, b) => (a.latencyMs ?? 999999) - (b.latencyMs ?? 999999));
    if (sameGroup.length > 0) return sameGroup[0];
  }

  const allOnline = nodes
    .filter(isHealthyProxy)
    .sort((a, b) => (a.latencyMs ?? 999999) - (b.latencyMs ?? 999999));
  return allOnline[0] ?? null;
}

/** 评估席位默认出口与前置中转的健康状态 */
export function evaluateSeatRouteHealth(
  seat: AppSeat | undefined,
  nodes: ProxyNode[]
): SeatRouteHealthSummary {
  const seatNode = seat?.boundNodeId ? (nodes.find(n => n.id === seat.boundNodeId) ?? null) : null;
  const relayId = seat?.relayNodeId?.trim() || '';
  const relayNode = relayId ? (nodes.find(n => n.id === relayId) ?? null) : null;

  const hasValidOnlineRelay = Boolean(
    relayNode && relayNode.enabled && relayNode.status === 'online'
  );
  const hasRelayIssue = Boolean(
    relayId && (!relayNode || !relayNode.enabled || relayNode.status === 'offline')
  );
  const isOfflineDirect = Boolean(
    seatNode &&
      seatNode.protocol !== 'DIRECT_PHYSICAL' &&
      (!seatNode.enabled || seatNode.status === 'offline') &&
      !hasValidOnlineRelay
  );

  const hasOfflineAlert = hasRelayIssue || isOfflineDirect;
  const recommendedOnlineNode = hasOfflineAlert
    ? findRecommendedOnlineNode(nodes, seat, seatNode?.id)
    : null;

  return {
    seatNode,
    relayNode,
    hasRelayIssue,
    isOfflineDirect,
    hasOfflineAlert,
    recommendedOnlineNode
  };
}

/** 评估单账号切号时的目标出口离线风险 */
export function evaluateAccountRouteRisk(
  acct: AccountPublicDto,
  seat: AppSeat | undefined,
  nodes: ProxyNode[]
): AccountRouteRisk {
  const explicitId = acct.boundNodeId?.trim() || '';
  const isExplicitNode = explicitId.length > 0;
  const effectiveId = explicitId || seat?.boundNodeId || '';
  const effectiveNode = effectiveId ? (nodes.find(n => n.id === effectiveId) ?? null) : null;

  const inheritsSeatRelay = !isExplicitNode || explicitId === (seat?.boundNodeId?.trim() || '');
  const relayId = inheritsSeatRelay ? (seat?.relayNodeId?.trim() || '') : '';
  const relayNode = relayId ? (nodes.find(n => n.id === relayId) ?? null) : null;
  const hasValidOnlineRelay = Boolean(
    relayNode && relayNode.enabled && relayNode.status === 'online'
  );
  const relayBroken = Boolean(
    relayId && (!relayNode || !relayNode.enabled || relayNode.status === 'offline')
  );

  const nodeOfflineOrDisabled = Boolean(
    effectiveNode &&
      effectiveNode.protocol !== 'DIRECT_PHYSICAL' &&
      (!effectiveNode.enabled || effectiveNode.status === 'offline') &&
      !hasValidOnlineRelay
  );
  const isOfflineOrDisabled = nodeOfflineOrDisabled || relayBroken;
  const recommendedOnlineNode =
    !isExplicitNode && isOfflineOrDisabled
      ? findRecommendedOnlineNode(nodes, seat, effectiveNode?.id)
      : null;

  const willAutoFailover = Boolean(!isExplicitNode && !relayId && nodeOfflineOrDisabled && recommendedOnlineNode);
  // 显式绑定离线专属节点（防串号不可自动换线），或跟随离线席位且池中无可用在线节点时，点击切号前即刻弹出明确提示
  const needsPreSwitchConfirm = isOfflineOrDisabled && !willAutoFailover;

  return {
    effectiveNode,
    isExplicitNode,
    isOfflineOrDisabled,
    willAutoFailover,
    recommendedOnlineNode,
    needsPreSwitchConfirm
  };
}
