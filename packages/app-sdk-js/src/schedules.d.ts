import type { AppError } from './index.js';
export interface ScheduleSpec { scheduleId: string; eventName: string; spec: string; enabled: boolean; attestationRef: string | null }
export interface Schedule { scheduleId: string; eventName: string; enabled: boolean; nextFireAtMs: bigint }
type ImportPromise<T> = Promise<T>;
export const schedules: {
  upsertSchedule(spec: ScheduleSpec): ImportPromise<Schedule>;
  removeSchedule(scheduleId: string): ImportPromise<void>;
  listSchedules(): ImportPromise<Schedule[]>;
};
export type { AppError };
