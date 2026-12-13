import type { AppError, ImportPromise } from './index.js';
export interface FolderEntry {
  name: string;
  kind: 'file' | 'directory';
  size: number;
}
export const folders: {
  list(grantId: string, path?: string): ImportPromise<FolderEntry[]>;
  read(grantId: string, path: string): ImportPromise<Uint8Array>;
  readText(grantId: string, path: string): ImportPromise<string>;
  write(grantId: string, path: string, contents: string | Uint8Array): ImportPromise<number>;
  remove(grantId: string, path: string): ImportPromise<void>;
};
export type { AppError };
