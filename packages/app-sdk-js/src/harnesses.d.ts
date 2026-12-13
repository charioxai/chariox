import type { AppError, ImportPromise } from './index.js';
export interface HarnessLaunchRequest {
  provider: string;
  scope?: 'app_data' | 'approved_folders';
  grantId?: string;
  requiresWrite?: boolean;
  args?: string[];
  env?: Record<string, string>;
}
export interface HarnessRunHandle {
  runId: string;
  scope: 'app_data' | 'approved_folders';
  grantId: string | null;
}
export interface HarnessRunOutput {
  runId: string;
  exitCode: number | null;
  signal: number | null;
  stdout: string;
  stderr: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
  terminatedByRevocation: boolean;
  workspaceSynced: boolean;
}
export const harnesses: {
  launch(request: HarnessLaunchRequest): ImportPromise<HarnessRunHandle>;
  wait(runId: string): ImportPromise<HarnessRunOutput>;
  cancel(runId: string): ImportPromise<HarnessRunOutput>;
  run(request: HarnessLaunchRequest): ImportPromise<HarnessRunOutput>;
};
export type { AppError };
