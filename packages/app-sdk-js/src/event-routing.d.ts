import type { AppError } from './index.js';
export interface RouteSpec { routeId: string; event: string; repository: string; sourceEventType: string; sourceEventVersion: number }
export interface Route extends RouteSpec { active: boolean; pending: bigint; delivered: bigint; failed: bigint; expired: bigint }
export interface ConnectionState { generatorId: string; connectionId: string | null; status: string; maxRoutes: number; routes: number }
export interface Target { automationId: string; event: string; kind: 'agent' | 'workflow'; agentId: string | null; agentLabel?: string; state: string }
export interface FilterRuleSpec { ruleId: string; repository: string; sourceEvent: string; sourceEventVersion: number; targetEvent: string; filter: string; enabled: boolean; attestationRef: string | null }
export interface FilterRule { ruleId: string; routeId: string; sourceEvent: string; targetEvent: string; enabled: boolean }
type ImportPromise<T> = Promise<T>;
export const eventRouting: {
  ensureRoute(spec: RouteSpec): ImportPromise<Route>;
  removeRoute(routeId: string): ImportPromise<void>;
  setRouteActive(routeId: string, active: boolean): ImportPromise<Route>;
  listRoutes(): ImportPromise<Route[]>;
  connectionStatus(): ImportPromise<ConnectionState>;
  connectionResources(query: string | null, cursor: string | null, limit: number): ImportPromise<string>;
  startAuthorization(returnUrl: string | null): ImportPromise<{ authorizationId: string; url: string }>;
  bindAgent(event: string, agentId: string | null): ImportPromise<Target>;
  bindWorkflow(event: string, sessionId: string, publicationRef: string, queueRef: string | null): ImportPromise<Target>;
  unbindTarget(automationId: string): ImportPromise<void>;
  listTargets(): ImportPromise<Target[]>;
  upsertFilterRule(spec: FilterRuleSpec): ImportPromise<FilterRule>;
};
export type { AppError };
