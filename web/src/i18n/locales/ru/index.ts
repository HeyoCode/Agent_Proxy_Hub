import type { DeepSchema } from '../../types';
import type { ZhCNMessages } from '../zh-CN';
import { accountsAgyRu } from './accountsAgy';
import { accountsMultiRu } from './accountsMulti';
import { appsIsolationRu } from './appsIsolation';
import { commonRu } from './common';
import { nodesRu } from './nodes';
import { overviewRu } from './overview';
import { usageSettingsRu } from './usageSettings';

export const ru: DeepSchema<ZhCNMessages> = {
  common: commonRu,
  overview: overviewRu,
  nodes: nodesRu,
  appsIsolation: appsIsolationRu,
  accountsAgy: accountsAgyRu,
  accountsMulti: accountsMultiRu,
  usageSettings: usageSettingsRu,
};
