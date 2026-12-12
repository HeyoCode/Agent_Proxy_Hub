import type { DeepSchema } from '../../types';
import type { ZhCNMessages } from '../zh-CN';
import { accountsAgyEn } from './accountsAgy';
import { accountsMultiEn } from './accountsMulti';
import { appsIsolationEn } from './appsIsolation';
import { commonEn } from './common';
import { nodesEn } from './nodes';
import { overviewEn } from './overview';
import { usageSettingsEn } from './usageSettings';

export const en: DeepSchema<ZhCNMessages> = {
  common: commonEn,
  overview: overviewEn,
  nodes: nodesEn,
  appsIsolation: appsIsolationEn,
  accountsAgy: accountsAgyEn,
  accountsMulti: accountsMultiEn,
  usageSettings: usageSettingsEn,
};
