//! Bounded DNS SRV, MX, and TXT lookups for permissioned App network access
//! (`dns.resolve_srv`, `dns.resolve_mx`, `dns.resolve_txt`).
use super::policy::AppTcpPolicy;
use hickory_resolver::proto::rr::RData;
use hickory_resolver::TokioResolver;
use serde::Serialize;
use std::time::Duration;

const DNS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RECORDS: usize = 32;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SrvRecordOutput {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) priority: u16,
    pub(crate) weight: u16,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MxRecordOutput {
    pub(crate) host: String,
    pub(crate) priority: u16,
}

fn system_resolver() -> Result<TokioResolver, (&'static str, String)> {
    TokioResolver::builder_tokio()
        .map_err(|error| {
            (
                "DNS_ERROR",
                format!("Failed to initialize resolver: {error}"),
            )
        })?
        .build()
        .map_err(|error| ("DNS_ERROR", format!("Failed to build resolver: {error}")))
}

pub(crate) async fn resolve_srv(
    policy: &AppTcpPolicy,
    name: &str,
) -> Result<Vec<SrvRecordOutput>, (&'static str, String)> {
    policy.check_srv_prefix(name)?;
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(("INVALID_INPUT", "Invalid SRV lookup name".into()));
    }
    let resolver = system_resolver()?;
    let lookup = tokio::time::timeout(DNS_TIMEOUT, resolver.srv_lookup(trimmed))
        .await
        .map_err(|_| {
            (
                "DNS_TIMEOUT",
                format!("DNS SRV lookup timed out for `{trimmed}`"),
            )
        })?;
    let Ok(records) = lookup else {
        return Ok(Vec::new());
    };
    let mut out: Vec<SrvRecordOutput> = records
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::SRV(srv) => {
                let host = srv
                    .target
                    .to_utf8()
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if host.is_empty() {
                    return None;
                }
                Some(SrvRecordOutput {
                    host,
                    port: srv.port,
                    priority: srv.priority,
                    weight: srv.weight,
                })
            }
            _ => None,
        })
        .take(MAX_RECORDS)
        .collect();
    out.sort_by_key(|record| (record.priority, std::cmp::Reverse(record.weight)));
    Ok(out)
}

pub(crate) async fn resolve_mx(
    policy: &AppTcpPolicy,
    domain: &str,
) -> Result<Vec<MxRecordOutput>, (&'static str, String)> {
    let normalized = policy.check_host_syntax(domain)?;
    let resolver = system_resolver()?;
    let lookup = tokio::time::timeout(DNS_TIMEOUT, resolver.mx_lookup(normalized.as_str()))
        .await
        .map_err(|_| {
            (
                "DNS_TIMEOUT",
                format!("DNS MX lookup timed out for `{normalized}`"),
            )
        })?;
    let Ok(records) = lookup else {
        return Ok(Vec::new());
    };
    let mut out: Vec<MxRecordOutput> = records
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::MX(mx) => {
                let host = mx
                    .exchange
                    .to_utf8()
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if host.is_empty() {
                    return None;
                }
                Some(MxRecordOutput {
                    host,
                    priority: mx.preference,
                })
            }
            _ => None,
        })
        .take(MAX_RECORDS)
        .collect();
    out.sort_by_key(|record| record.priority);
    Ok(out)
}

pub(crate) async fn resolve_txt(
    policy: &AppTcpPolicy,
    name: &str,
) -> Result<Vec<String>, (&'static str, String)> {
    let normalized = policy.check_host_syntax(name)?;
    let resolver = system_resolver()?;
    let lookup = tokio::time::timeout(DNS_TIMEOUT, resolver.txt_lookup(normalized.as_str()))
        .await
        .map_err(|_| {
            (
                "DNS_TIMEOUT",
                format!("DNS TXT lookup timed out for `{normalized}`"),
            )
        })?;
    let Ok(records) = lookup else {
        return Ok(Vec::new());
    };
    let out: Vec<String> = records
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::TXT(txt) => {
                let mut joined = String::new();
                for chunk in &txt.txt_data {
                    joined.push_str(&String::from_utf8_lossy(chunk));
                }
                Some(joined)
            }
            _ => None,
        })
        .take(MAX_RECORDS)
        .collect();
    Ok(out)
}
