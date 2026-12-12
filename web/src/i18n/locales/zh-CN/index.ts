import { accountsAgyZhCN } from './accountsAgy';
import { accountsMultiZhCN } from './accountsMulti';
import { appsIsolationZhCN } from './appsIsolation';
import { commonZhCN } from './common';
import { nodesZhCN } from './nodes';
import { overviewZhCN } from './overview';
import { usageSettingsZhCN } from './usageSettings';

export const zhCN = {
  common: commonZhCN,
  overview: overviewZhCN,
  nodes: nodesZhCN,
  appsIsolation: appsIsolationZhCN,
  accountsAgy: accountsAgyZhCN,
  accountsMulti: accountsMultiZhCN,
  usageSettings: usageSettingsZhCN,
} as const;

export type ZhCNMessages = typeof zhCN;
