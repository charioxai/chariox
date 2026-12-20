// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

export const STORE_CATALOG_SCHEMA = "chariox.store.catalog.v1";

export interface StorePublisher {
  id: string;
  name: string;
  key_id: string;
}

export interface StoreCatalogEntry {
  app_id: string;
  display_name: string;
  summary: string;
  description: string;
  category: string;
  version: string;
  publisher: StorePublisher;
  min_kernel_protocol: number;
  required_features: string[];
  runtime_engine: "wasm" | "node";
  package_url: string;
  package_sha256: string;
  package_bytes: number;
  icon_url: string | null;
  icon_sha256: string | null;
  icon_data_url: string | null;
  access_summary: string[];
}

export interface StoreCatalogV1 {
  schema: typeof STORE_CATALOG_SCHEMA;
  generated_at_ms: number;
  expires_at_ms: number;
  publisher: StorePublisher;
  apps: StoreCatalogEntry[];
}
