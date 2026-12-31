// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Chariox Store client and owner-scoped request handler (`LocalDaemonRequest::Store`).
//!
//! Fetches the independent Store's signed `v1/catalog.json` + `v1/catalog.sig`,
//! verifies the Ed25519 signature and expiry fail-closed against pinned Chariox
//! (or configured self-hosted Store) public keys, joins entries with this kernel's
//! installed Apps, and routes installs/updates through the single existing
//! `AppPackageUploadControl` -> `AppInstallControl` (`app_installation_operations`) path.
//!
//! Uninstall stays outside the Store (`LocalDaemonRequest::UninstallApp`).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use chariox_app_package::TrustedPublisher;
use chariox_app_runtime::installation::channel::{AcquisitionSource, InstallationChannel};
use chariox_app_runtime::package_upload::MAX_UPLOAD_ARCHIVE_BYTES;
use chariox_app_runtime::publisher_trust::{PublisherTrustError, TrustDecision};
use ed25519_dalek::Signature;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::config::{DaemonConfig, UserStoreConfig};
use crate::durable_state::app_installation_operations::{InstallOperation, InstallOperationError};
use crate::durable_state::app_publishers::{AppPublisherError, AppPublisherMutation};
use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::local::{
    AppInstallOperationRequest, AppInstallOperationSummary, AppPackageUploadPhase,
    AppPackageUploadSummary, AppRequestErrorCode, BeginAppInstallRequest,
    BeginAppPackageUploadRequest, BeginAppUpdateRequest, LocalDaemonRequest, LocalDaemonResponse,
    PutAppPackageUploadChunkRequest, StoreAppDetail, StoreAppInstallStatus, StoreAppSummary,
    StorePublisherSummary, StoreRequest, StoreResponse,
};
use crate::runtime::app_control::AppControlService;
use crate::runtime::app_operation_budget::AppOperationBudget;
use crate::runtime::builtin_apps::chariox_publisher_keys;
use crate::runtime::command::KernelCommand;
use crate::runtime::state::KernelRuntimeState;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

pub mod auto_update;
pub mod progress;
pub use auto_update::{
    apply_deferred_store_updates, auto_update_store_apps, trigger_deferred_store_updates,
};
use progress::StoreInstallRun;

const STORE_CATALOG_SCHEMA: &str = "chariox.store.catalog.v1";
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(30);
const STORE_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// Bounded wait when App upload or install storage is transiently busy (for example
/// while startup maintenance or built-in App bootstrap runs right after kernel start).
const STORE_BUSY_WAIT_LIMIT: Duration = Duration::from_secs(15);
const STORE_BUSY_INITIAL_BACKOFF: Duration = Duration::from_millis(25);
const STORE_BUSY_MAX_BACKOFF: Duration = Duration::from_millis(200);
/// Package downloads: connect and first byte within the Store's 15 s, then the body runs as long as it
/// keeps moving. A gap of `stall` with no bytes ends it, and one overall deadline (the first-byte limit
/// plus the signed package length at `min_bytes_per_sec`) bounds the whole request, so a 13 MB App
/// installs over a slow phone link while a trickle can never hold an install open.
const STORE_PACKAGE_DOWNLOAD: PackageDownloadLimits = PackageDownloadLimits {
    first_byte: STORE_HTTP_TIMEOUT,
    stall: Duration::from_secs(30),
    min_bytes_per_sec: 64 * 1024,
};
const STORE_NOT_CONFIGURED_MESSAGE: &str = "No Store is set up on this machine.";
const CATALOG_NOT_FOUND_MESSAGE: &str = "Store catalog returned HTTP 404";

#[derive(Debug, Clone, Deserialize)]
struct SignedCatalogPublisher {
    id: String,
    name: String,
    key_id: String,
}

#[derive(Debug, Clone, Deserialize)]
struct SignedCatalogEntry {
    app_id: String,
    display_name: String,
    summary: String,
    description: String,
    category: String,
    version: String,
    publisher: SignedCatalogPublisher,
    min_kernel_protocol: u32,
    #[serde(default)]
    required_features: Vec<String>,
    runtime_engine: String,
    package_url: String,
    package_sha256: String,
    package_bytes: u64,
    #[serde(default)]
    icon_data_url: Option<String>,
    #[serde(default)]
    access_summary: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SignedCatalogV1 {
    schema: String,
    generated_at_ms: u64,
    expires_at_ms: u64,
    publisher: SignedCatalogPublisher,
    apps: Vec<SignedCatalogEntry>,
}

#[derive(Clone)]
struct CachedCatalog {
    store_url: String,
    etag: Option<String>,
    fetched_at: Instant,
    catalog: SignedCatalogV1,
    verified_key: TrustedPublisher,
}

fn catalog_cache() -> &'static Mutex<Option<CachedCatalog>> {
    static CACHE: OnceLock<Mutex<Option<CachedCatalog>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

#[cfg(any(test, feature = "test-support"))]
pub fn clear_catalog_cache_for_test() {
    *catalog_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

fn http_agent() -> ureq::Agent {
    crate::outbound_dial::agent_builder()
        .timeout(STORE_HTTP_TIMEOUT)
        .redirects(0)
        .build()
}

#[derive(Debug, Clone, Copy)]
struct PackageDownloadLimits {
    first_byte: Duration,
    stall: Duration,
    min_bytes_per_sec: u64,
}

impl PackageDownloadLimits {
    /// The longest a download of `package_bytes` may run in total.
    fn cap(&self, package_bytes: u64) -> Duration {
        self.first_byte + Duration::from_secs(package_bytes.div_ceil(self.min_bytes_per_sec.max(1)))
    }
}

/// Shared deadline and cancellation state for one Store package download.
///
/// Enforced directly on the raw TCP stream beneath rustls so that a trickled TLS
/// handshake or record cannot keep the download worker or its socket alive past
/// the caller's first-byte, stall, or overall deadline.
struct DownloadCancel {
    deadline: Instant,
    abandoned: AtomicBool,
    socket: Mutex<Option<std::net::TcpStream>>,
}

impl DownloadCancel {
    fn new(deadline: Instant) -> Self {
        Self {
            deadline,
            abandoned: AtomicBool::new(false),
            socket: Mutex::new(None),
        }
    }

    fn is_stopped(&self) -> bool {
        self.abandoned.load(Ordering::SeqCst) || Instant::now() >= self.deadline
    }

    fn remaining(&self) -> io::Result<Duration> {
        if self.abandoned.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Store package download cancelled",
            ));
        }
        let now = Instant::now();
        if now >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Store package download deadline reached",
            ));
        }
        Ok(self.deadline - now)
    }

    fn track_socket(&self, stream: &std::net::TcpStream) {
        if let Ok(cloned) = stream.try_clone() {
            let mut slot = self
                .socket
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot = Some(cloned);
            if self.abandoned.load(Ordering::SeqCst) {
                if let Some(sock) = slot.take() {
                    let _ = sock.shutdown(std::net::Shutdown::Both);
                }
            }
        }
    }

    fn cancel(&self) {
        self.abandoned.store(true, Ordering::SeqCst);
        let sock = self
            .socket
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(sock) = sock {
            let _ = sock.shutdown(std::net::Shutdown::Both);
        }
    }
}

struct CancelOnDrop(Arc<DownloadCancel>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct DeadlineIo {
    inner: Box<dyn ureq::ReadWrite>,
    cancel: Arc<DownloadCancel>,
}

impl std::fmt::Debug for DeadlineIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeadlineIo")
            .field("inner", &self.inner)
            .finish()
    }
}

impl ureq::ReadWrite for DeadlineIo {
    fn socket(&self) -> Option<&std::net::TcpStream> {
        self.inner.socket()
    }
}

impl Read for DeadlineIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.cancel.remaining()?;
        if let Some(sock) = self.inner.socket() {
            let _ = sock.set_read_timeout(Some(remaining));
        }
        let result = self.inner.read(buf);
        if self.cancel.is_stopped() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Store package download deadline reached",
            ));
        }
        result
    }
}

impl Write for DeadlineIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let remaining = self.cancel.remaining()?;
        if let Some(sock) = self.inner.socket() {
            let _ = sock.set_write_timeout(Some(remaining));
        }
        let result = self.inner.write(buf);
        if self.cancel.is_stopped() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Store package download deadline reached",
            ));
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        let remaining = self.cancel.remaining()?;
        if let Some(sock) = self.inner.socket() {
            let _ = sock.set_write_timeout(Some(remaining));
        }
        self.inner.flush()
    }
}

struct DeadlineTlsConnector {
    inner: Arc<rustls::ClientConfig>,
    cancel: Arc<DownloadCancel>,
}

impl ureq::TlsConnector for DeadlineTlsConnector {
    fn connect(
        &self,
        dns_name: &str,
        io: Box<dyn ureq::ReadWrite>,
    ) -> Result<Box<dyn ureq::ReadWrite>, ureq::Error> {
        if let Some(sock) = io.socket() {
            self.cancel.track_socket(sock);
        }
        let wrapped: Box<dyn ureq::ReadWrite> = Box::new(DeadlineIo {
            inner: io,
            cancel: Arc::clone(&self.cancel),
        });
        self.inner.connect(dns_name, wrapped)
    }
}

fn default_store_tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    Arc::clone(CONFIG.get_or_init(|| {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(
                rustls::crypto::ring::default_provider().into(),
            )
            .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
            .expect("ring crypto provider supports TLS 1.2 and TLS 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth(),
        )
    }))
}

/// Downloads one package archive of the signed length `package_bytes` under `limits`.
fn download_package(
    endpoint: &str,
    package_bytes: u64,
    max_bytes: usize,
    limits: PackageDownloadLimits,
    on_received: &dyn Fn(u64),
) -> Result<Vec<u8>, DaemonError> {
    download_package_with(
        crate::outbound_dial::agent_builder(),
        default_store_tls_config(),
        endpoint,
        package_bytes,
        max_bytes,
        limits,
        on_received,
    )
}

/// What the download worker reports while it reads.
enum DownloadEvent {
    /// The response head arrived, or more of the body: the body bytes read so far.
    Progress(u64),
    Done(Result<Vec<u8>, DaemonError>),
}

/// One overall deadline covers the whole request (connect, TLS handshake, response head and body).
/// A blocking read cannot see time pass while rustls collects a whole TLS record, so the caller
/// watches the worker's progress and gives up at the cap, or when nothing arrives for the
/// first-byte or stall limit. `DeadlineTlsConnector` enforces that deadline and caller cancellation
/// directly on the underlying TCP stream (shutting the socket down when the caller gives up), so
/// the worker thread and socket end immediately instead of outliving the cap.
fn download_package_with(
    builder: ureq::AgentBuilder,
    tls_config: Arc<rustls::ClientConfig>,
    endpoint: &str,
    package_bytes: u64,
    max_bytes: usize,
    limits: PackageDownloadLimits,
    on_received: &dyn Fn(u64),
) -> Result<Vec<u8>, DaemonError> {
    download_package_run(
        builder,
        tls_config,
        endpoint,
        package_bytes,
        max_bytes,
        limits,
        on_received,
    )
    .0
}

fn download_package_run(
    builder: ureq::AgentBuilder,
    tls_config: Arc<rustls::ClientConfig>,
    endpoint: &str,
    package_bytes: u64,
    max_bytes: usize,
    limits: PackageDownloadLimits,
    on_received: &dyn Fn(u64),
) -> (
    Result<Vec<u8>, DaemonError>,
    Option<std::thread::JoinHandle<()>>,
) {
    if package_bytes > max_bytes as u64 {
        return (
            Err(store_error(
                "store_payload_too_large",
                format!("Store App package exceeds maximum size ({max_bytes} bytes)"),
            )),
            None,
        );
    }
    let started = Instant::now();
    let cap = limits.cap(package_bytes);
    let cancel = Arc::new(DownloadCancel::new(started + cap));
    let _cancel_guard = CancelOnDrop(Arc::clone(&cancel));
    let agent = builder
        .tls_connector(Arc::new(DeadlineTlsConnector {
            inner: tls_config,
            cancel: Arc::clone(&cancel),
        }))
        .timeout_connect(limits.first_byte)
        .timeout(cap)
        .redirects(0)
        .build();
    let (events, received) = std::sync::mpsc::channel();
    let endpoint = endpoint.to_owned();
    let worker = match std::thread::Builder::new()
        .name("store-package-download".into())
        .spawn(move || {
            let result = fetch_package_body(&agent, &endpoint, package_bytes, &events);
            let _ = events.send(DownloadEvent::Done(result));
        }) {
        Ok(handle) => handle,
        Err(error) => {
            return (
                Err(store_error(
                    "store_unavailable",
                    format!("could not start the package download: {error}"),
                )),
                None,
            );
        }
    };
    let mut last_progress: Option<Instant> = None;
    let outcome = loop {
        let (quiet_since, quiet_limit) = match last_progress {
            Some(at) => (at, limits.stall),
            None => (started, limits.first_byte),
        };
        let wait = quiet_limit
            .saturating_sub(quiet_since.elapsed())
            .min(cap.saturating_sub(started.elapsed()));
        match received.recv_timeout(wait) {
            Ok(DownloadEvent::Progress(received)) => {
                last_progress = Some(Instant::now());
                on_received(received);
            }
            Ok(DownloadEvent::Done(result)) => break result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if started.elapsed() >= cap => {
                break Err(store_error(
                    "store_download_timeout",
                    format!(
                        "Store App package download took longer than {} s; check the connection and try again",
                        cap.as_secs()
                    ),
                ));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let (code, message) = match last_progress {
                    None => (
                        "store_unavailable",
                        format!(
                            "the Store did not answer the package download within {} s; check the Store URL and connection, then try again",
                            limits.first_byte.as_secs()
                        ),
                    ),
                    Some(_) => (
                        "store_download_timeout",
                        format!(
                            "the Store App package download stalled for {} s; check the connection and try again",
                            limits.stall.as_secs()
                        ),
                    ),
                };
                break Err(store_error(code, message));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break Err(store_error(
                    "store_unavailable",
                    "the Store App package download stopped without a result; check the connection and try again",
                ));
            }
        }
    };
    (outcome, Some(worker))
}

/// Reads the package body on the download worker, reporting each arrival to the caller.
fn fetch_package_body(
    agent: &ureq::Agent,
    endpoint: &str,
    package_bytes: u64,
    events: &std::sync::mpsc::Sender<DownloadEvent>,
) -> Result<Vec<u8>, DaemonError> {
    let response = match agent.get(endpoint).call() {
        Ok(res) => res,
        Err(ureq::Error::Status(code, _)) => {
            return Err(store_error(
                "store_unavailable",
                format!("Store package download returned HTTP {code}"),
            ));
        }
        Err(ureq::Error::Transport(err)) => {
            return Err(store_error(
                "store_unavailable",
                format!("failed to download package: {err}"),
            ));
        }
    };
    let _ = events.send(DownloadEvent::Progress(0));
    if let Some(len) = response
        .header("content-length")
        .and_then(|value| value.parse::<u64>().ok())
    {
        if len > package_bytes {
            return Err(store_error(
                "store_payload_too_large",
                format!("Store App package is larger than its signed size ({package_bytes} bytes)"),
            ));
        }
    }
    let mut reader = response.into_reader().take(package_bytes.saturating_add(1));
    let mut out = Vec::with_capacity(usize::try_from(package_bytes).unwrap_or(0).min(16 << 20));
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut chunk).map_err(|error| {
            let code = if matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                "store_download_timeout"
            } else {
                "store_unavailable"
            };
            store_error(code, format!("reading Store App package failed: {error}"))
        })?;
        if read == 0 {
            return Ok(out);
        }
        out.extend_from_slice(&chunk[..read]);
        if out.len() as u64 > package_bytes {
            return Err(store_error(
                "store_payload_too_large",
                format!("Store App package is larger than its signed size ({package_bytes} bytes)"),
            ));
        }
        // The caller may already have given up; a closed channel ends the read early.
        if events
            .send(DownloadEvent::Progress(out.len() as u64))
            .is_err()
        {
            return Err(store_error(
                "store_unavailable",
                "the Store App package download was abandoned",
            ));
        }
    }
}

fn store_error(code: &'static str, message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: code,
        message: message.into(),
    }
}

struct StoreRegistry {
    url: String,
    trusted: Vec<TrustedPublisher>,
}

fn resolve_store(config: &UserStoreConfig) -> Result<Option<StoreRegistry>, DaemonError> {
    let mut trusted = chariox_publisher_keys();
    let Some(url) = config.configured_url()? else {
        // The default registry has no independent trust root. A source build
        // without the release pins can still use an explicitly configured store.
        trusted.retain(|pin| pin.publisher_id == "com.chariox");
        if trusted.is_empty() {
            return Ok(None);
        }
        return Ok(Some(StoreRegistry {
            url: UserStoreConfig::public_url()?,
            trusted,
        }));
    };
    Ok(Some(registry_with_owner_pin(url, trusted, config)))
}

fn registry_with_owner_pin(
    url: String,
    mut trusted: Vec<TrustedPublisher>,
    config: &UserStoreConfig,
) -> StoreRegistry {
    if let Some(pin) = config.configured_publisher_pin() {
        if !trusted
            .iter()
            .any(|k| k.publisher_id == pin.publisher_id && k.key_id == pin.key_id)
        {
            trusted.push(pin);
        }
    }
    StoreRegistry { url, trusted }
}

struct LinkedCloudStore {
    registry: StoreRegistry,
    /// The Cloud named no address; its `/store` is assumed and may not exist.
    assumed: bool,
}

/// The Store of the Cloud this kernel is linked to, unless the owner set an address or it is the
/// public Store, which `resolve_store` handles with its own trust rule.
fn linked_cloud_store(config: &DaemonConfig) -> Result<Option<LinkedCloudStore>, DaemonError> {
    let store_config = &config.user_config.store;
    if store_config.configured_url()?.is_some() {
        return Ok(None);
    }
    let Some(profile) = crate::runtime::cloud_relay_control::active_cloud_profile(config)
        .filter(|profile| !profile.kernel_unlinked && !profile.kernel_removal_pending)
    else {
        return Ok(None);
    };
    let parse = |raw: &str| crate::config::store::parse_cloud_store_url(raw).ok();
    let named = config.cloud_store_url.as_deref().and_then(parse);
    let assumed = named.is_none();
    let Some(url) = named.or_else(|| {
        parse(&format!(
            "{}/store",
            profile.api_url.trim().trim_end_matches('/')
        ))
    }) else {
        return Ok(None);
    };
    if url == UserStoreConfig::public_url()? {
        return Ok(None);
    }
    Ok(Some(LinkedCloudStore {
        registry: registry_with_owner_pin(url, chariox_publisher_keys(), store_config),
        assumed,
    }))
}

/// Auto-enrolls a trusted Chariox/Store publisher pin for `owner` ONLY when not yet enrolled.
/// If the owner explicitly revoked the publisher, returns `Err(Revoked)` and never re-enrolls.
pub fn ensure_trusted_publisher_enrolled(
    store: &DurableKernelStateStore,
    owner: &str,
    publisher: &TrustedPublisher,
) -> Result<(), AppPublisherError> {
    match store.trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id) {
        Ok(_) => return Ok(()),
        Err(AppPublisherError::Trust(PublisherTrustError::NotFound)) => {}
        Err(other) => return Err(other),
    }
    let now_ms = crate::session::unix_epoch_ms();
    let mut last_err = AppPublisherError::Trust(PublisherTrustError::NotFound);
    for rev in 0..=8u64 {
        match store.mutate_app_publisher_with_budget(
            owner,
            AppPublisherMutation::Enroll {
                publisher: publisher.clone(),
                expected_revision: rev,
                decision: TrustDecision {
                    decision_id: format!("store-pin-{}", publisher.key_id),
                    authority_ref: "kernel_store_pin".into(),
                },
                now_ms,
            },
            AppOperationBudget::from_supervisor(|| false),
        ) {
            Ok(_) => return Ok(()),
            Err(AppPublisherError::Trust(PublisherTrustError::Revoked)) => {
                return Err(AppPublisherError::Trust(PublisherTrustError::Revoked));
            }
            Err(err) => last_err = err,
        }
    }
    match store.trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id) {
        Ok(_) => Ok(()),
        Err(_) => Err(last_err),
    }
}

fn verify_signed_catalog(
    catalog_bytes: &[u8],
    sig_base64: &str,
    trusted: &[TrustedPublisher],
    now_ms: u64,
) -> Result<(SignedCatalogV1, TrustedPublisher), DaemonError> {
    let catalog: SignedCatalogV1 = serde_json::from_slice(catalog_bytes).map_err(|error| {
        store_error(
            "store_catalog_invalid",
            format!("invalid catalog JSON: {error}"),
        )
    })?;
    if catalog.schema != STORE_CATALOG_SCHEMA {
        return Err(store_error(
            "store_catalog_invalid",
            format!("unexpected Store catalog schema: {}", catalog.schema),
        ));
    }
    if catalog.expires_at_ms <= now_ms {
        return Err(store_error(
            "store_catalog_expired",
            "Store catalog has expired; refresh or re-sign the catalog",
        ));
    }
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(sig_base64.trim().as_bytes())
        .map_err(|_| {
            store_error(
                "store_signature_invalid",
                "Store catalog signature is not valid base64",
            )
        })?;
    let sig_array: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        store_error(
            "store_signature_invalid",
            "Store catalog signature must be 64 Ed25519 bytes",
        )
    })?;
    let signature = Signature::from_bytes(&sig_array);

    let matching: Vec<&TrustedPublisher> = trusted
        .iter()
        .filter(|key| {
            key.publisher_id == catalog.publisher.id && key.key_id == catalog.publisher.key_id
        })
        .collect();
    if matching.is_empty() {
        return Err(store_error(
            "store_publisher_untrusted",
            format!(
                "Store catalog signer {} ({}) is not a trusted publisher pin",
                catalog.publisher.id, catalog.publisher.key_id
            ),
        ));
    }
    for key in matching {
        if key
            .public_key
            .verify_strict(catalog_bytes, &signature)
            .is_ok()
        {
            return Ok((catalog, key.clone()));
        }
    }
    Err(store_error(
        "store_signature_invalid",
        "Store catalog Ed25519 signature verification failed",
    ))
}

fn read_bounded_bytes(
    response: ureq::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, DaemonError> {
    if let Some(len) = response
        .header("content-length")
        .and_then(|value| value.parse::<u64>().ok())
    {
        if len > max_bytes as u64 {
            return Err(store_error(
                "store_payload_too_large",
                format!("{label} exceeds maximum size ({max_bytes} bytes)"),
            ));
        }
    }
    let mut out = Vec::new();
    response
        .into_reader()
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|error| {
            store_error(
                "store_unavailable",
                format!("reading {label} failed: {error}"),
            )
        })?;
    if out.len() > max_bytes {
        return Err(store_error(
            "store_payload_too_large",
            format!("{label} exceeds maximum size ({max_bytes} bytes)"),
        ));
    }
    Ok(out)
}

fn cached_key_is_trusted(entry: &CachedCatalog, trusted: &[TrustedPublisher]) -> bool {
    trusted.iter().any(|k| {
        k.publisher_id == entry.verified_key.publisher_id
            && k.key_id == entry.verified_key.key_id
            && k.public_key == entry.verified_key.public_key
    })
}

fn store_auth_required_error(store_url: &str) -> DaemonError {
    store_error(
        "store_auth_required",
        format!("Store address {store_url} asks for a sign-in; this machine cannot read it"),
    )
}

fn redirect_location_asks_for_sign_in(location: &str) -> bool {
    let lower = location.to_ascii_lowercase();
    [
        "cloudflareaccess.com",
        "/cdn-cgi/access",
        "/login",
        "/signin",
        "/sign-in",
        "/auth/",
        "/oauth",
        "/sso",
        "/authorize",
        "auth0.com",
        "okta.com",
        "accounts.google.com",
        "login.microsoftonline.com",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn html_body_asks_for_sign_in(content_type: Option<&str>, body: &[u8]) -> bool {
    let preview_len = body.len().min(4096);
    let preview = String::from_utf8_lossy(&body[..preview_len]).to_ascii_lowercase();
    let looks_html = content_type.is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"))
        || preview.trim_start().starts_with("<!doctype html")
        || preview.trim_start().starts_with("<html");
    if !looks_html {
        return false;
    }
    [
        "sign in",
        "signin",
        "log in",
        "login",
        "cloudflare access",
        "cdn-cgi/access",
        "authenticate",
        "type=\"password\"",
        "type='password'",
    ]
    .iter()
    .any(|marker| preview.contains(marker))
}

fn classify_store_http_response(
    status: u16,
    location: Option<&str>,
    www_authenticate: Option<&str>,
    store_url: &str,
    label: &str,
) -> Option<DaemonError> {
    if matches!(status, 401 | 403 | 407) || www_authenticate.is_some() {
        return Some(store_auth_required_error(store_url));
    }
    if (300..=399).contains(&status) && status != 304 {
        if location.is_some_and(redirect_location_asks_for_sign_in) {
            return Some(store_auth_required_error(store_url));
        }
        return Some(store_error(
            "store_unavailable",
            format!("{label} returned HTTP {status}"),
        ));
    }
    None
}

async fn fetch_verified_catalog(
    registry: StoreRegistry,
) -> Result<(String, SignedCatalogV1, TrustedPublisher), DaemonError> {
    let StoreRegistry {
        url: store_url,
        trusted,
    } = registry;
    let now_ms = crate::session::unix_epoch_ms();

    let cached = catalog_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(ref entry) = cached {
        if entry.store_url == store_url
            && entry.fetched_at.elapsed() < CATALOG_CACHE_TTL
            && entry.catalog.expires_at_ms > now_ms
            && cached_key_is_trusted(entry, &trusted)
        {
            return Ok((store_url, entry.catalog.clone(), entry.verified_key.clone()));
        }
    }

    let fetch_url = store_url.clone();
    // Never send a conditional ETag for a cached catalog whose publisher pin is no longer trusted.
    let if_none_match = cached
        .as_ref()
        .filter(|e| e.store_url == store_url && cached_key_is_trusted(e, &trusted))
        .and_then(|e| e.etag.clone());
    enum FetchOutcome {
        NotModified,
        Fresh {
            etag: Option<String>,
            catalog_bytes: Vec<u8>,
            sig_text: String,
        },
    }
    let outcome = tokio::task::spawn_blocking(move || -> Result<FetchOutcome, DaemonError> {
        let agent = http_agent();
        let catalog_endpoint = format!("{fetch_url}/v1/catalog.json");
        let mut req = agent.get(&catalog_endpoint);
        if let Some(ref etag) = if_none_match {
            req = req.set("If-None-Match", etag);
        }
        let cat_res = match req.call() {
            Ok(res) => res,
            Err(ureq::Error::Status(304, _)) => return Ok(FetchOutcome::NotModified),
            Err(ureq::Error::Status(404, _)) => {
                return Err(store_error("store_unavailable", CATALOG_NOT_FOUND_MESSAGE));
            }
            Err(ureq::Error::Status(code, res)) => {
                if let Some(auth_err) = classify_store_http_response(
                    code,
                    res.header("location"),
                    res.header("www-authenticate"),
                    &fetch_url,
                    "Store catalog",
                ) {
                    return Err(auth_err);
                }
                return Err(store_error(
                    "store_unavailable",
                    format!("Store catalog returned HTTP {code}"),
                ));
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(store_error(
                    "store_unavailable",
                    format!("failed to reach Store at {fetch_url}: {err}"),
                ));
            }
        };
        if cat_res.status() == 304 {
            return Ok(FetchOutcome::NotModified);
        }
        if let Some(status_err) = classify_store_http_response(
            cat_res.status(),
            cat_res.header("location"),
            cat_res.header("www-authenticate"),
            &fetch_url,
            "Store catalog",
        ) {
            return Err(status_err);
        }
        let cat_content_type = cat_res.header("content-type").map(str::to_owned);
        let etag = cat_res.header("etag").map(str::to_owned);
        let catalog_bytes = read_bounded_bytes(cat_res, MAX_CATALOG_BYTES, "Store catalog")?;
        if html_body_asks_for_sign_in(cat_content_type.as_deref(), &catalog_bytes) {
            return Err(store_auth_required_error(&fetch_url));
        }

        let sig_endpoint = format!("{fetch_url}/v1/catalog.sig");
        let sig_res = match agent.get(&sig_endpoint).call() {
            Ok(res) => res,
            Err(ureq::Error::Status(code, res)) => {
                if let Some(auth_err) = classify_store_http_response(
                    code,
                    res.header("location"),
                    res.header("www-authenticate"),
                    &fetch_url,
                    "Store catalog signature",
                ) {
                    return Err(auth_err);
                }
                return Err(store_error(
                    "store_signature_missing",
                    format!("Store catalog signature returned HTTP {code}"),
                ));
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(store_error(
                    "store_unavailable",
                    format!("failed to fetch Store catalog signature: {err}"),
                ));
            }
        };
        if let Some(status_err) = classify_store_http_response(
            sig_res.status(),
            sig_res.header("location"),
            sig_res.header("www-authenticate"),
            &fetch_url,
            "Store catalog signature",
        ) {
            return Err(status_err);
        }
        let sig_content_type = sig_res.header("content-type").map(str::to_owned);
        let sig_bytes = read_bounded_bytes(sig_res, 1024, "Store catalog signature")?;
        if html_body_asks_for_sign_in(sig_content_type.as_deref(), &sig_bytes) {
            return Err(store_auth_required_error(&fetch_url));
        }
        let sig_text = String::from_utf8(sig_bytes)
            .map_err(|_| store_error("store_signature_invalid", "Store signature is not UTF-8"))?;
        Ok(FetchOutcome::Fresh {
            etag,
            catalog_bytes,
            sig_text,
        })
    })
    .await
    .map_err(|_| store_error("store_unavailable", "Store catalog fetch task failed"))??;

    match outcome {
        FetchOutcome::NotModified => {
            if let Some(mut entry) = cached {
                if entry.store_url == store_url
                    && entry.catalog.expires_at_ms > now_ms
                    && cached_key_is_trusted(&entry, &trusted)
                {
                    entry.fetched_at = Instant::now();
                    *catalog_cache()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(entry.clone());
                    return Ok((store_url, entry.catalog, entry.verified_key));
                }
            }
            *catalog_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            Err(store_error(
                "store_catalog_expired",
                "Store returned 304 Not Modified without a valid trusted cached catalog",
            ))
        }
        FetchOutcome::Fresh {
            etag,
            catalog_bytes,
            sig_text,
        } => {
            let (catalog, verified_key) =
                match verify_signed_catalog(&catalog_bytes, &sig_text, &trusted, now_ms) {
                    Ok(verified) => verified,
                    Err(err) => {
                        let mut slot = catalog_cache()
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if slot.as_ref().is_some_and(|e| {
                            e.store_url == store_url && !cached_key_is_trusted(e, &trusted)
                        }) {
                            *slot = None;
                        }
                        return Err(err);
                    }
                };
            *catalog_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(CachedCatalog {
                store_url: store_url.clone(),
                etag,
                fetched_at: Instant::now(),
                catalog: catalog.clone(),
                verified_key: verified_key.clone(),
            });
            Ok((store_url, catalog, verified_key))
        }
    }
}

#[derive(Clone)]
struct InstalledAppInfo {
    installation_id: String,
    publisher_id: String,
    version: String,
    generation: u64,
    package_digest: String,
    pending_update: bool,
}

fn collect_release_installations(
    installations: Vec<chariox_app_runtime::installation::Installation>,
    out: &mut BTreeMap<String, InstalledAppInfo>,
) {
    for inst in installations {
        if inst.channel != InstallationChannel::Release {
            continue;
        }
        if let Some(active) = inst.active {
            out.insert(
                inst.app_id,
                InstalledAppInfo {
                    installation_id: inst.installation_id,
                    publisher_id: active.release.publisher_id,
                    version: active.release.version,
                    generation: inst.generation,
                    package_digest: active.release.package_digest,
                    pending_update: inst.pending_generation.is_some(),
                },
            );
        }
    }
}

async fn load_installed_map(
    runtime: &KernelRuntimeState,
    owner: &str,
) -> Result<BTreeMap<String, InstalledAppInfo>, DaemonError> {
    let store = runtime.durable_state_store().clone();
    let owner = owner.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut out = BTreeMap::new();
        let mut cursor: Option<String> = None;
        loop {
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            let page = store.list_app_installations_without_copies(&owner, cursor.as_deref(), 100);
            #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
            let page = store.list_app_installations(&owner, cursor.as_deref(), 100);
            let page = page.map_err(|error| {
                store_error(
                    "storage_unavailable",
                    format!("failed to read installed Apps: {error:?}"),
                )
            })?;
            collect_release_installations(page.installations, &mut out);
            match page.next_cursor {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(out)
    })
    .await
    .map_err(|_| store_error("storage_unavailable", "installed Apps read task failed"))?
}

fn matches_store_install_replay(
    prior: &InstallOperation,
    expected_package_digest: &str,
    target_session: &str,
) -> bool {
    prior.package_digest == expected_package_digest
        && prior.input.as_ref().is_some_and(|input| {
            input.source == AcquisitionSource::Library
                && input.session_id == target_session
                && input.deployment.is_none()
        })
}

fn store_upload_request_id(request_id: &str, package_digest: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(request_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(package_digest.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("store-upload-{}", &digest[..32])
}

fn auto_update_request_id(installation_id: &str, generation: u64, package_digest: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(installation_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(generation.to_string().as_bytes());
    hasher.update(b"\0");
    hasher.update(package_digest.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("store-contract-update-{}", &digest[..32])
}

async fn resolve_verified_catalog(
    config: &DaemonConfig,
) -> Result<Option<(String, SignedCatalogV1, TrustedPublisher)>, DaemonError> {
    let store_config = &config.user_config.store;
    if let Some(LinkedCloudStore { registry, assumed }) = linked_cloud_store(config)? {
        match fetch_verified_catalog(registry).await {
            // This Cloud has no Store of its own.
            Err(DaemonError::LocalTransport { message, .. })
                if assumed && message == CATALOG_NOT_FOUND_MESSAGE => {}
            fetched => return Ok(Some(fetched?)),
        }
    }
    let Some(registry) = resolve_store(store_config)? else {
        return Ok(None);
    };
    Ok(Some(fetch_verified_catalog(registry).await?))
}

/// Automatically updates any installed Release-channel App whose active release
/// targets an older App contract (`IncompatibleContract`) when a newer compatible
/// release is published in the configured Store. Makes zero network requests when
/// every installed App is already compatible.
pub async fn auto_update_incompatible_apps(
    config: &DaemonConfig,
    runtime: &KernelRuntimeState,
    owner: &str,
) {
    let Ok(installed) = load_installed_map(runtime, owner).await else {
        return;
    };
    if installed.is_empty() {
        return;
    }
    let check_store = runtime.durable_state_store().clone();
    let check_owner = owner.to_owned();
    let incompatible: Vec<(String, InstalledAppInfo)> = tokio::task::spawn_blocking(move || {
        installed
            .into_iter()
            .filter(|(_, info)| {
                !info.pending_update
                    && check_store.active_app_needs_update(&check_owner, &info.installation_id)
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    if incompatible.is_empty() {
        return;
    }
    let (store_url, catalog, verified_key) = match resolve_verified_catalog(config).await {
        Ok(Some(fetched)) => fetched,
        Ok(None) => return,
        Err(error) => {
            crate::logging::warn_with_fields(
                "app.store.auto_update",
                "Skipping automatic Store update check for incompatible Apps",
                serde_json::json!({ "owner": owner, "error": error.to_string() }),
            );
            return;
        }
    };
    for (app_id, info) in incompatible {
        let Some(entry) = catalog.apps.iter().find(|entry| {
            entry.app_id == app_id
                && entry.version != info.version
                && entry.package_sha256 != info.package_digest
                && entry.min_kernel_protocol <= crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
        }) else {
            continue;
        };
        let request_id = auto_update_request_id(
            &info.installation_id,
            info.generation,
            &entry.package_sha256,
        );
        let lookup_store = runtime.durable_state_store().clone();
        let lookup_owner = owner.to_owned();
        let lookup_req_id = request_id.clone();
        let already_started = tokio::task::spawn_blocking(move || {
            lookup_store
                .first_app_install_status(&lookup_owner, &lookup_req_id)
                .is_ok()
        })
        .await
        .unwrap_or(false);
        if already_started {
            continue;
        }
        let package_url = match resolve_package_url(&store_url, &entry.package_url) {
            Ok(url) => url,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "app.store.auto_update",
                    "Skipping incompatible App auto-update due to invalid package URL",
                    serde_json::json!({ "owner": owner, "app_id": app_id, "error": error.to_string() }),
                );
                continue;
            }
        };
        let install = StoreInstall {
            owner: owner.to_owned(),
            package_url,
            package_sha256: entry.package_sha256.clone(),
            package_bytes: entry.package_bytes,
            verified_key: verified_key.clone(),
            existing: Some(info),
            request_id: request_id.clone(),
            target_session: String::new(),
            owner_turn_consent: None,
            enroll_publisher: true,
            automatic: true,
            auto_update_gate: None,
        };
        let run = runtime.app_control().store_installs().begin(
            owner,
            &app_id,
            &entry.version,
            &request_id,
        );
        match install.run(runtime, &run).await {
            Ok(_) => run.handed_over(),
            Err(DaemonError::LocalTransport { operation, message })
                if operation == auto_update::AUTO_UPDATE_REQUIRES_CONSENT_CODE =>
            {
                run.discard();
                crate::logging::warn_with_fields(
                    "app.store.auto_update",
                    "Holding back automatic Store update for incompatible App until manual approval",
                    serde_json::json!({
                        "owner": owner,
                        "app_id": app_id,
                        "version": entry.version,
                        "reason": message,
                    }),
                );
            }
            Err(DaemonError::LocalTransport { operation, message }) => {
                run.failed(operation);
                crate::logging::warn_with_fields(
                    "app.store.auto_update",
                    "Automatic Store update failed for incompatible App",
                    serde_json::json!({
                        "owner": owner,
                        "app_id": app_id,
                        "code": operation,
                        "error": message,
                    }),
                );
            }
            Err(error) => {
                run.failed("store_install_failed");
                crate::logging::warn_with_fields(
                    "app.store.auto_update",
                    "Automatic Store update failed for incompatible App",
                    serde_json::json!({
                        "owner": owner,
                        "app_id": app_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }
}

fn join_status(
    entry: &SignedCatalogEntry,
    installed: &BTreeMap<String, InstalledAppInfo>,
) -> (
    StoreAppInstallStatus,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    if let Some(inst) = installed.get(&entry.app_id) {
        let status = if inst.version == entry.version {
            StoreAppInstallStatus::Installed
        } else {
            StoreAppInstallStatus::UpdateAvailable
        };
        (
            status,
            Some(inst.installation_id.clone()),
            Some(inst.version.clone()),
            Some(inst.generation.to_string()),
        )
    } else {
        (StoreAppInstallStatus::NotInstalled, None, None, None)
    }
}

fn to_publisher_summary(p: &SignedCatalogPublisher) -> StorePublisherSummary {
    StorePublisherSummary {
        id: p.id.clone(),
        name: p.name.clone(),
        key_id: p.key_id.clone(),
        verified: true,
    }
}

fn to_app_summary(
    entry: &SignedCatalogEntry,
    installed: &BTreeMap<String, InstalledAppInfo>,
) -> StoreAppSummary {
    let (status, installation_id, installed_version, generation) = join_status(entry, installed);
    StoreAppSummary {
        app_id: entry.app_id.clone(),
        display_name: entry.display_name.clone(),
        summary: entry.summary.clone(),
        category: entry.category.clone(),
        version: entry.version.clone(),
        publisher: to_publisher_summary(&entry.publisher),
        runtime_engine: entry.runtime_engine.clone(),
        icon_data_url: entry.icon_data_url.clone(),
        status,
        installation_id,
        installed_version,
        generation,
    }
}

fn to_app_detail(
    entry: &SignedCatalogEntry,
    installed: &BTreeMap<String, InstalledAppInfo>,
) -> StoreAppDetail {
    let (status, installation_id, installed_version, generation) = join_status(entry, installed);
    StoreAppDetail {
        app_id: entry.app_id.clone(),
        display_name: entry.display_name.clone(),
        summary: entry.summary.clone(),
        description: entry.description.clone(),
        category: entry.category.clone(),
        version: entry.version.clone(),
        publisher: to_publisher_summary(&entry.publisher),
        min_kernel_protocol: entry.min_kernel_protocol,
        required_features: entry.required_features.clone(),
        runtime_engine: entry.runtime_engine.clone(),
        package_bytes: entry.package_bytes,
        icon_data_url: entry.icon_data_url.clone(),
        access_summary: entry.access_summary.clone(),
        status,
        installation_id,
        installed_version,
        generation,
    }
}

fn resolve_package_url(store_url: &str, package_url: &str) -> Result<String, DaemonError> {
    let relative = package_url.strip_prefix('/').ok_or_else(|| {
        store_error(
            "store_catalog_invalid",
            "Store package URL must be an absolute path on the Store origin",
        )
    })?;
    let segments: Vec<&str> = relative.split('/').collect();
    let valid = segments.len() == 5
        && segments[0] == "v1"
        && segments[1] == "packages"
        && segments[2..5]
            .iter()
            .all(|seg| !seg.is_empty() && *seg != "." && *seg != ".." && !seg.contains('\\'))
        && segments[4].ends_with(".chariox-app");
    if !valid {
        return Err(store_error(
            "store_catalog_invalid",
            "Store package URL must point to a safe package archive path",
        ));
    }
    Ok(format!("{store_url}{package_url}"))
}

pub async fn execute(
    config: &DaemonConfig,
    runtime: &KernelRuntimeState,
    command: &KernelCommand,
    request: &StoreRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let consent = runtime.owner_agent_install_consent(command);
    execute_with_consent(config, runtime, command, request, consent).await
}

async fn execute_with_consent(
    config: &DaemonConfig,
    runtime: &KernelRuntimeState,
    command: &KernelCommand,
    request: &StoreRequest,
    owner_turn_consent: Option<crate::durable_state::app_installation_operations::OwnerTurnConsent>,
) -> Result<LocalDaemonResponse, DaemonError> {
    let owner = crate::runtime::app_control::owner(command).map_err(|code| {
        store_error(
            "unauthorized",
            format!("Store request unauthorized: {code:?}"),
        )
    })?;
    if matches!(request, StoreRequest::Progress) {
        let store = runtime.durable_state_store().clone();
        let installs = runtime.app_control().store_installs().clone();
        let installs = tokio::task::spawn_blocking(move || installs.read(&store, &owner))
            .await
            .map_err(|_| store_error("storage_unavailable", "install progress read failed"))?;
        return Ok(LocalDaemonResponse::Store {
            result: StoreResponse::Progress { installs },
        });
    }
    let Some((store_url, catalog, verified_key)) = resolve_verified_catalog(config).await? else {
        return Ok(LocalDaemonResponse::Store {
            result: StoreResponse::NotConfigured {
                message: STORE_NOT_CONFIGURED_MESSAGE.into(),
            },
        });
    };
    let installed = load_installed_map(runtime, &owner).await?;

    match request {
        StoreRequest::Progress => unreachable!("answered before the catalog is read"),
        StoreRequest::List { query, category } => {
            let query_lc = query
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_ascii_lowercase);
            let category_lc = category
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_ascii_lowercase);

            let apps = catalog
                .apps
                .iter()
                .filter(|entry| {
                    if let Some(ref cat) = category_lc {
                        if entry.category.to_ascii_lowercase() != *cat {
                            return false;
                        }
                    }
                    if let Some(ref q) = query_lc {
                        let hay = format!(
                            "{} {} {} {} {}",
                            entry.app_id,
                            entry.display_name,
                            entry.summary,
                            entry.description,
                            entry.category
                        )
                        .to_ascii_lowercase();
                        return q.split_whitespace().all(|word| hay.contains(word));
                    }
                    true
                })
                .map(|entry| to_app_summary(entry, &installed))
                .collect();

            Ok(LocalDaemonResponse::Store {
                result: StoreResponse::Listed {
                    store_url,
                    generated_at_ms: catalog.generated_at_ms,
                    expires_at_ms: catalog.expires_at_ms,
                    publisher: to_publisher_summary(&catalog.publisher),
                    apps,
                },
            })
        }
        StoreRequest::Get { app_id } => {
            let Some(entry) = catalog.apps.iter().find(|entry| entry.app_id == *app_id) else {
                return Err(store_error(
                    "store_app_not_found",
                    format!("App {app_id} was not found in the Store catalog"),
                ));
            };
            Ok(LocalDaemonResponse::Store {
                result: StoreResponse::App {
                    store_url,
                    app: Box::new(to_app_detail(entry, &installed)),
                },
            })
        }
        StoreRequest::Install {
            app_id,
            version,
            request_id,
            session_id,
        } => {
            let Some(entry) = catalog.apps.iter().find(|entry| {
                entry.app_id == *app_id
                    && version
                        .as_deref()
                        .is_none_or(|wanted| wanted.trim().is_empty() || entry.version == wanted)
            }) else {
                return Err(store_error(
                    "store_app_not_found",
                    format!("App {app_id} was not found in the Store catalog"),
                ));
            };
            if request_id.trim().is_empty()
                || request_id.len() > 128
                || request_id.chars().any(char::is_control)
            {
                return Err(store_error("invalid_request", "invalid request_id"));
            }

            let target_session = session_id.clone().unwrap_or_default();

            // Preserve idempotency before creating another upload: if this request_id
            // already reserved a matching Store install operation, replay it directly
            // (including after completion, preserving its original install/update target).
            let lookup_store = runtime.durable_state_store().clone();
            let lookup_owner = owner.clone();
            let lookup_request_id = request_id.clone();
            let existing_op = tokio::task::spawn_blocking(move || {
                lookup_store.first_app_install_status(&lookup_owner, &lookup_request_id)
            })
            .await
            .map_err(|_| store_error("storage_unavailable", "install lookup task failed"))?;
            match existing_op {
                Ok(prior) => {
                    if !matches_store_install_replay(&prior, &entry.package_sha256, &target_session)
                    {
                        return Err(store_error(
                            "store_install_conflict",
                            "request_id already belongs to a different App install operation",
                        ));
                    }
                    let replay_req =
                        LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
                            request_id: request_id.clone(),
                        });
                    let mut replay_cmd = KernelCommand::from_local_request(
                        "store-install-replay",
                        None,
                        None,
                        &replay_req,
                    );
                    replay_cmd.caller.user_id = Some(owner);
                    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                    let operation = execute_install_step_with_busy_wait(
                        runtime,
                        &replay_cmd,
                        &replay_req,
                        None,
                        None,
                        STORE_BUSY_WAIT_LIMIT,
                        "App install replay rejected",
                    )
                    .await?;
                    #[cfg(not(any(
                        target_os = "macos",
                        all(target_os = "linux", target_env = "gnu")
                    )))]
                    let operation: AppInstallOperationSummary = return Err(store_error(
                        "unsupported_platform",
                        "App installs are not supported on this platform",
                    ));
                    return Ok(LocalDaemonResponse::Store {
                        result: StoreResponse::InstallStarted {
                            operation: Box::new(operation),
                        },
                    });
                }
                Err(InstallOperationError::NotFound) => {}
                Err(err) => {
                    return Err(store_error(
                        "storage_unavailable",
                        format!("failed to check existing App install operation: {err:?}"),
                    ));
                }
            }

            if let Some(existing) = installed.get(app_id) {
                runtime
                    .app_control()
                    .deferred_store_updates()
                    .clear_app(&owner, &existing.installation_id);
            }

            // The install outlives this request: closing the page that asked for it (a reload) drops the
            // request, never the running install.
            let install = StoreInstall {
                owner: owner.clone(),
                package_url: resolve_package_url(&store_url, &entry.package_url)?,
                package_sha256: entry.package_sha256.clone(),
                package_bytes: entry.package_bytes,
                verified_key,
                existing: installed.get(app_id).cloned(),
                request_id: request_id.clone(),
                target_session,
                owner_turn_consent,
                enroll_publisher: true,
                automatic: false,
                auto_update_gate: None,
            };
            let run = runtime.app_control().store_installs().begin(
                &owner,
                app_id,
                &entry.version,
                request_id,
            );
            let app_id_for_log = app_id.clone();
            let version_for_log = entry.version.clone();
            let runtime = runtime.clone();
            tokio::spawn(async move {
                let result = install.run(&runtime, &run).await;
                match &result {
                    Ok(_) => run.handed_over(),
                    Err(DaemonError::LocalTransport { operation, message }) => {
                        crate::logging::warn_with_fields(
                            "app.store",
                            "Store App install refused",
                            serde_json::json!({
                                "app_id": app_id_for_log,
                                "version": version_for_log,
                                "code": operation,
                                "reason": message,
                            }),
                        );
                        run.failed(operation);
                    }
                    Err(err) => {
                        crate::logging::warn_with_fields(
                            "app.store",
                            "Store App install refused",
                            serde_json::json!({
                                "app_id": app_id_for_log,
                                "version": version_for_log,
                                "code": "store_install_failed",
                                "reason": err.to_string(),
                            }),
                        );
                        run.failed("store_install_failed");
                    }
                }
                result
            })
            .await
            .map_err(|_| store_error("store_install_failed", "the App install task failed"))?
        }
    }
}

/// One Store install after its catalog checks: download, verify, hand over to the App install service.
struct StoreInstall {
    owner: String,
    package_url: String,
    package_sha256: String,
    package_bytes: u64,
    verified_key: TrustedPublisher,
    existing: Option<InstalledAppInfo>,
    request_id: String,
    target_session: String,
    owner_turn_consent: Option<crate::durable_state::app_installation_operations::OwnerTurnConsent>,
    enroll_publisher: bool,
    automatic: bool,
    auto_update_gate: Option<auto_update::AutoUpdateBeginGate>,
}

impl StoreInstall {
    async fn run(
        self,
        runtime: &KernelRuntimeState,
        run: &StoreInstallRun,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let Self {
            owner,
            package_url,
            package_sha256,
            package_bytes,
            verified_key,
            existing,
            request_id,
            target_session,
            owner_turn_consent,
            enroll_publisher,
            automatic,
            auto_update_gate,
        } = self;
        let max_bytes = usize::try_from(MAX_UPLOAD_ARCHIVE_BYTES).unwrap_or(64 * 1024 * 1024);
        let on_received = run.meter(package_bytes);
        let archive_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, DaemonError> {
            download_package(
                &package_url,
                package_bytes,
                max_bytes,
                STORE_PACKAGE_DOWNLOAD,
                &on_received,
            )
        })
        .await
        .map_err(|_| store_error("store_unavailable", "Store package download task failed"))??;
        run.checking();
        let actual_sha = format!("sha256:{:x}", Sha256::digest(&archive_bytes));
        if actual_sha != package_sha256 {
            return Err(store_error(
                "store_digest_mismatch",
                format!(
                    "downloaded package digest {actual_sha} does not match signed catalog digest {}",
                    package_sha256
                ),
            ));
        }

        if automatic {
            if let Some(existing) = existing.as_ref() {
                auto_update::ensure_auto_update_rights_within_installed(
                    runtime,
                    &existing.package_digest,
                    &archive_bytes,
                )
                .await?;
            }
        }

        // Manual Store installs enroll the verified Store publisher pin unless revoked; automatic
        // updates require the publisher key to already be trusted on this machine.
        let enroll_store = runtime.durable_state_store().clone();
        let enroll_owner = owner.clone();
        let enroll_key = verified_key.clone();
        tokio::task::spawn_blocking(move || {
            if enroll_publisher {
                ensure_trusted_publisher_enrolled(&enroll_store, &enroll_owner, &enroll_key)
            } else {
                enroll_store
                    .trusted_app_publisher(
                        &enroll_owner,
                        &enroll_key.publisher_id,
                        &enroll_key.key_id,
                    )
                    .map(|_| ())
            }
        })
        .await
        .map_err(|_| store_error("storage_unavailable", "publisher trust check failed"))?
        .map_err(|err| match err {
            AppPublisherError::Trust(PublisherTrustError::Revoked) => store_error(
                "publisher_revoked",
                "This publisher was revoked on this machine; re-enroll it in Settings before installing.",
            ),
            AppPublisherError::Trust(PublisherTrustError::NotFound) => store_error(
                "store_publisher_untrusted",
                "This publisher is not trusted on this machine.",
            ),
            other => store_error(
                "storage_unavailable",
                format!("publisher trust enrollment failed: {other:?}"),
            ),
        })?;

        // Feed the verified archive bytes through the single existing chunked upload -> install pipeline.
        // Derive upload request_id deterministically from (request_id, actual_sha) so even concurrent
        // identical retries reuse the same upload handle instead of allocating redundant uploads.
        let upload_req_id = store_upload_request_id(&request_id, &actual_sha);
        let begin_upload =
            LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
                request_id: upload_req_id,
                expected_size: archive_bytes.len() as u64,
                sha256: actual_sha.clone(),
            });
        let mut upload_cmd =
            KernelCommand::from_local_request("store-upload", None, None, &begin_upload);
        upload_cmd.caller.user_id = Some(owner.clone());
        let upload = execute_upload_step_with_busy_wait(
            runtime.app_control(),
            &upload_cmd,
            &begin_upload,
            STORE_BUSY_WAIT_LIMIT,
            "failed to initialize App package upload",
        )
        .await?;

        if upload.phase == AppPackageUploadPhase::Receiving {
            const CHUNK_SIZE: usize = 512 * 1024;
            let mut offset = upload.accepted_bytes;
            let start = usize::try_from(offset).unwrap_or(archive_bytes.len());
            if start < archive_bytes.len() {
                for chunk in archive_bytes[start..].chunks(CHUNK_SIZE) {
                    let chunk_sha = format!("sha256:{:x}", Sha256::digest(chunk));
                    let put_req = LocalDaemonRequest::PutAppPackageUploadChunk(
                        PutAppPackageUploadChunkRequest {
                            handle: upload.handle.clone(),
                            offset,
                            data_base64: base64::engine::general_purpose::STANDARD.encode(chunk),
                            chunk_sha256: chunk_sha,
                        },
                    );
                    let mut put_cmd = KernelCommand::from_local_request(
                        "store-upload-chunk",
                        None,
                        None,
                        &put_req,
                    );
                    put_cmd.caller.user_id = Some(owner.clone());
                    execute_upload_step_with_busy_wait(
                        runtime.app_control(),
                        &put_cmd,
                        &put_req,
                        STORE_BUSY_WAIT_LIMIT,
                        "failed while uploading App package chunk",
                    )
                    .await?;
                    offset += chunk.len() as u64;
                }
            }
        }

        let install_req = if let Some(existing) = existing {
            LocalDaemonRequest::BeginAppUpdate(BeginAppUpdateRequest {
                request_id: request_id.clone(),
                session_id: target_session,
                installation_id: existing.installation_id.clone(),
                expected_generation: existing.generation.to_string(),
                upload_handle: upload.handle,
                expected_package_digest: actual_sha,
                source: AcquisitionSource::Library,
            })
        } else {
            LocalDaemonRequest::BeginAppInstall(BeginAppInstallRequest {
                request_id: request_id.clone(),
                session_id: target_session,
                upload_handle: upload.handle,
                expected_package_digest: actual_sha,
                source: AcquisitionSource::Library,
            })
        };
        let mut install_cmd =
            KernelCommand::from_local_request("store-install", None, None, &install_req);
        install_cmd.caller.user_id = Some(owner);

        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let operation = execute_install_step_with_busy_wait(
            runtime,
            &install_cmd,
            &install_req,
            owner_turn_consent,
            auto_update_gate.as_ref(),
            STORE_BUSY_WAIT_LIMIT,
            "App install rejected",
        )
        .await?;

        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        let operation: AppInstallOperationSummary = return Err(store_error(
            "unsupported_platform",
            "App installs are not supported on this platform",
        ));

        Ok(LocalDaemonResponse::Store {
            result: StoreResponse::InstallStarted {
                operation: Box::new(operation),
            },
        })
    }
}

/// Waits for transient `Busy` responses from `AppPackageUploadControl` (for example while
/// startup maintenance, built-in App bootstrap, or a restarting kernel holds the upload store
/// lock or admission permits) so a Store install/update right after kernel start succeeds
/// without requiring a second press.
async fn execute_upload_step_with_busy_wait(
    control: &AppControlService,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
    wait_limit: Duration,
    failure_message: &str,
) -> Result<AppPackageUploadSummary, DaemonError> {
    let deadline = Instant::now() + wait_limit;
    let mut backoff = STORE_BUSY_INITIAL_BACKOFF;
    loop {
        match control.execute(command, request).await {
            None => {
                return Err(store_error(
                    "storage_unavailable",
                    "App upload service unavailable",
                ));
            }
            Some(LocalDaemonResponse::AppPackageUploadStatus { upload }) => return Ok(upload),
            Some(LocalDaemonResponse::AppRequestFailed {
                code: AppRequestErrorCode::Busy,
            }) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(store_error(
                        "store_upload_failed",
                        format!("{failure_message} (App storage busy)"),
                    ));
                }
                tokio::time::sleep(backoff.min(remaining)).await;
                backoff = backoff.saturating_mul(2).min(STORE_BUSY_MAX_BACKOFF);
            }
            Some(LocalDaemonResponse::AppRequestFailed { code }) => {
                return Err(store_error(
                    "store_upload_failed",
                    format!("{failure_message} ({code:?})"),
                ));
            }
            Some(_) => {
                return Err(store_error("store_upload_failed", failure_message));
            }
        }
    }
}

/// Waits for transient `Busy` responses from `AppInstallControl` (for example while startup
/// built-in App installs momentarily saturate App admission permits).
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
async fn execute_install_step_with_busy_wait(
    runtime: &KernelRuntimeState,
    command: &KernelCommand,
    request: &LocalDaemonRequest,
    owner_turn_consent: Option<crate::durable_state::app_installation_operations::OwnerTurnConsent>,
    auto_update_gate: Option<&auto_update::AutoUpdateBeginGate>,
    wait_limit: Duration,
    rejected_prefix: &str,
) -> Result<AppInstallOperationSummary, DaemonError> {
    let deadline = Instant::now() + wait_limit;
    let mut backoff = STORE_BUSY_INITIAL_BACKOFF;
    loop {
        if let Some(gate) = auto_update_gate {
            gate.check(runtime).await?;
        }
        match runtime
            .app_control()
            .installs()
            .execute_with_consent(runtime, command, request, owner_turn_consent.clone())
            .await
        {
            None => {
                return Err(store_error(
                    "storage_unavailable",
                    "App install service unavailable",
                ));
            }
            Some(LocalDaemonResponse::AppInstallOperationStatus { operation }) => {
                return Ok(operation);
            }
            Some(LocalDaemonResponse::AppRequestFailed {
                code: AppRequestErrorCode::Busy,
            }) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(store_error(
                        "store_install_failed",
                        format!("{rejected_prefix} (Busy)"),
                    ));
                }
                tokio::time::sleep(backoff.min(remaining)).await;
                backoff = backoff.saturating_mul(2).min(STORE_BUSY_MAX_BACKOFF);
            }
            Some(LocalDaemonResponse::AppRequestFailed { code }) => {
                return Err(store_error(
                    "store_install_failed",
                    format!("{rejected_prefix} ({code:?})"),
                ));
            }
            Some(_) => {
                return Err(store_error(
                    "store_install_failed",
                    "unexpected response from App install controller",
                ));
            }
        }
    }
}

/// Deferred MCP tool specs for Store browsing and installation.
/// Not in `agent_upfront_tools.json` — agents load on demand via `chariox.tools.find`.
/// Notice: NO `chariox.store.uninstall`; uninstall stays outside the Store.
pub fn store_tool_specs() -> Vec<RuntimeToolSpec> {
    vec![
        RuntimeToolSpec {
            name: "chariox.store.list".into(),
            description: "List signed Store Apps and their install status on this machine.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional search query." },
                    "category": { "type": "string", "description": "Optional category filter." }
                },
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: "chariox.store.get".into(),
            description:
                "Get verified details, access summary, and install status for one Store App.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "app_id": { "type": "string", "description": "Store App id (e.g. com.chariox.todo)." }
                },
                "required": ["app_id"],
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: "chariox.store.install".into(),
            description: "Install or update a signed Store App on this machine.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "app_id": { "type": "string", "description": "Store App id to install or update." },
                    "version": { "type": "string", "description": "Optional exact version." },
                    "request_id": { "type": "string", "description": "Optional idempotency key." }
                },
                "required": ["app_id"],
                "additionalProperties": false
            }),
        },
        RuntimeToolSpec {
            name: "chariox.store.progress".into(),
            description: "Read running Store App installs/updates and any retained auto-update failures on this machine.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
    ]
}

const STORE_INSTALL_PREPARE_WAIT: Duration = Duration::from_secs(15);
const STORE_INSTALL_PREPARE_POLL: Duration = Duration::from_millis(25);

fn app_install_failure_code(code: &str) -> &'static str {
    match code {
        "app_install_node_runtime_unavailable" => "app_install_node_runtime_unavailable",
        "app_install_node_configured_unusable" => "app_install_node_configured_unusable",
        "app_wasm_runtime" => "app_wasm_runtime",
        "app_wasm_containment" => "app_wasm_containment",
        "app_install_node_package_requires_rebuild" => "app_install_node_package_requires_rebuild",
        "app_install_package_incompatible_protocol" => "app_install_package_incompatible_protocol",
        "app_install_package_incompatible_sdk" => "app_install_package_incompatible_sdk",
        "app_install_package_incompatible_contract" => "app_install_package_incompatible_contract",
        "app_install_package_incompatible_contract_app_older" => {
            "app_install_package_incompatible_contract_app_older"
        }
        "app_install_package_incompatible_contract_app_newer" => {
            "app_install_package_incompatible_contract_app_newer"
        }
        "app_install_package_unsupported_feature" => "app_install_package_unsupported_feature",
        "app_aot_incompatible" => "app_aot_incompatible",
        "app_install_package_import_not_allowed" => "app_install_package_import_not_allowed",
        "app_install_package_incompatible_resource_policy" => {
            "app_install_package_incompatible_resource_policy"
        }
        "app_install_agents_right_reserved" => "app_install_agents_right_reserved",
        "app_install_chariox_key_unknown" => "app_install_chariox_key_unknown",
        "app_install_package_invalid_signature" => "app_install_package_invalid_signature",
        "app_install_package_invalid_developer_key" => "app_install_package_invalid_developer_key",
        "app_install_publisher_not_enrolled" => "app_install_publisher_not_enrolled",
        "app_install_package_untrusted_publisher" => "app_install_package_untrusted_publisher",
        "app_install_publisher_revoked" | "publisher_revoked" => "app_install_publisher_revoked",
        "app_register_publisher_conflict" => "app_register_publisher_conflict",
        "app_register_new_version_required" => "app_register_new_version_required",
        "app_update_schema_downgrade" => "app_update_schema_downgrade",
        "app_install_insufficient_storage" => "app_install_insufficient_storage",
        "app_install_cancelled" => "app_install_cancelled",
        "app_install_session_unavailable" => "app_install_session_unavailable",
        "app_install_busy" => "app_install_busy",
        "app_install_limit" => "app_install_limit",
        c if c.starts_with("app_update_migration_failed") => "app_update_migration_failed",
        c if c.starts_with("app_lifecycle_deadline") => "app_lifecycle_deadline",
        _ => "app_install_failed",
    }
}

/// Plain-language failure reason with the next step, matching the Store and approval UI.
pub(super) fn app_install_failure_reason(code: &str) -> &'static str {
    if code.starts_with("app_lifecycle_deadline_") {
        return "The App took too long to start. Try again when the machine is less busy.";
    }
    if code.starts_with("app_update_migration_failed_") {
        return "The update couldn't convert your saved data. Contact the App publisher before updating.";
    }
    match code {
        "app_install_node_runtime_unavailable" => {
            "This machine has no Node.js that Chariox can use. Install Node.js 22 or newer with this machine's package manager, then try again."
        }
        "app_install_node_configured_unusable" => {
            "Chariox is set to use a Node.js that is gone from this machine or not accepted. Install Node.js 22 or newer with this machine's package manager, then reinstall Chariox."
        }
        "app_wasm_runtime" => {
            "The App runtime on this machine isn't installed correctly. Reinstall Chariox."
        }
        "app_wasm_containment" => {
            "This machine can't isolate the App safely. Install it on another machine."
        }
        "app_install_node_package_requires_rebuild" => {
            "This App was built for an older runtime. Ask the publisher for a newer version."
        }
        "app_install_package_incompatible_contract_app_older" => {
            "This App needs an update before it works with this version of Chariox."
        }
        "app_install_package_incompatible_contract_app_newer" => {
            "This App needs a newer version of Chariox. Update Chariox before installing it."
        }
        "app_install_package_incompatible_protocol"
        | "app_install_package_incompatible_sdk"
        | "app_install_package_incompatible_contract"
        | "app_install_package_unsupported_feature"
        | "app_aot_incompatible" => {
            "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version."
        }
        "app_install_package_import_not_allowed"
        | "app_install_package_incompatible_resource_policy" => {
            "This App needs features this machine doesn't allow. Ask the publisher for a compatible version."
        }
        "app_install_agents_right_reserved" => {
            "Only Apps from Chariox can send messages to your agents. Ask the publisher for a version without this."
        }
        "app_install_chariox_key_unknown" => {
            "This copy of the App doesn't carry Chariox's current signature. Update Chariox, then install the App again from the Store."
        }
        "app_install_package_invalid_signature" | "app_install_package_invalid_developer_key" => {
            "Chariox couldn't verify the App's signature. Ask the publisher for a signed copy."
        }
        "app_install_publisher_not_enrolled" | "app_install_package_untrusted_publisher" => {
            "This machine doesn't trust the App's publisher. Ask the machine owner to verify the publisher."
        }
        "app_install_publisher_revoked" | "publisher_revoked" => {
            "This publisher is no longer trusted. Choose an App from a trusted publisher."
        }
        "app_register_publisher_conflict" => {
            "This update is from a different publisher. Get the update from the original publisher."
        }
        "app_register_new_version_required" => {
            "This version has already been published with different contents. Ask the publisher for a newer version."
        }
        "app_update_schema_downgrade" => {
            "This App version is too old for your saved data. Choose a newer version."
        }
        "app_update_migration_failed" => {
            "The update couldn't convert your saved data. Contact the App publisher before updating."
        }
        "app_install_upload_digest_mismatch"
        | "app_install_release_archive_mismatch"
        | "app_install_package_integrity_mismatch"
        | "app_aot_integrity" => {
            "The App files don't match the published package. Get a new copy from the publisher."
        }
        "app_install_package_archive_limit"
        | "app_install_release_limit"
        | "app_aot_limit" => {
            "This App exceeds the machine's installation limits. Ask the publisher for a smaller package."
        }
        "app_install_package_invalid_manifest"
        | "app_install_package_invalid_schema"
        | "app_install_package_invalid_arguments"
        | "app_install_package_invalid_archive"
        | "app_install_package_invalid_path"
        | "app_install_package_duplicate_path"
        | "app_install_package_invalid_component"
        | "app_install_package_missing_entry"
        | "app_install_package_unexpected_entry"
        | "app_install_release_unsafe"
        | "app_aot_compile" => {
            "The App package is invalid. Ask the publisher for a corrected copy."
        }
        "app_install_insufficient_storage" => {
            "There isn't enough disk space for this App. Free up space on this machine."
        }
        "app_install_package_io"
        | "app_view_handoff_storage_unavailable"
        | "app_install_storage"
        | "app_lifecycle_storage"
        | "app_aot_store" => {
            "Chariox couldn't access the App files. Check disk space and file permissions on this machine."
        }
        "app_install_upload_aborted"
        | "app_install_upload_incomplete"
        | "app_install_upload_missing_or_expired" => {
            "The App upload didn't finish or has expired. Try installing the App again."
        }
        "app_dev_unlock_kernel_vault" => {
            "The Vault is locked. Unlock it on this machine to install the App."
        }
        "app_lifecycle_live_limit" => {
            "This machine is running as many Apps as it can. Stop an unused App to make room."
        }
        "app_install_limit" => {
            "An installation limit was reached. Finish any pending installs, then try again."
        }
        "app_install_busy"
        | "app_lifecycle_busy"
        | "app_aot_busy"
        | "app_lifecycle_restart_deferred" => {
            "This machine is busy. Wait a moment and try again."
        }
        "app_lifecycle_deadline" | "app_lifecycle_registration_deadline" => {
            "The App took too long to start. Try again when the machine is less busy."
        }
        "app_view_handoff_timeout" | "app_view_handoff_conflict" => {
            "Chariox couldn't switch to the new version. Save your work and close the App before updating."
        }
        "app_install_commit_unknown" => {
            "Chariox couldn't confirm the installation. Check your installed Apps before installing again."
        }
        "app_install_session_unavailable" => {
            "The Room that requested the installation is unavailable. Start the installation from an active Room."
        }
        "app_install_cancelled"
        | "app_install_stopped"
        | "app_install_approval_expired"
        | "app_install_cancelled_or_expired"
        | "app_lifecycle_registration_cancelled"
        | "app_lifecycle_stopped" => {
            "The installation was cancelled or expired. Start a new installation if you still want the App."
        }
        "app_install_stale"
        | "app_install_authority_changed"
        | "app_lifecycle_authority"
        | "app_install_conflict" => {
            "The installation changed while it was being prepared. Check the current version before installing again."
        }
        "store_install_conflict" => {
            "An install is already in progress. Wait a moment and try again."
        }
        "store_publisher_untrusted" => {
            "This machine doesn't have a trusted publisher pin for this Store. Restore its built-in publisher pin, then try again."
        }
        "store_digest_mismatch"
        | "store_catalog_invalid"
        | "store_catalog_expired"
        | "store_catalog_untrusted"
        | "store_signature_invalid" => {
            "The Store couldn't be verified right now. Try again later."
        }
        "store_download_timeout" => {
            "The App download stalled. Check your connection and try again."
        }
        "store_unavailable" => {
            "The Store isn't reachable right now. Try again in a moment."
        }
        "storage_unavailable" => {
            "This machine couldn't save the App. Try again in a moment."
        }
        _ => "The App couldn't be installed right now. Check the App version and this machine, then try again.",
    }
}

fn plain_store_install_error(err: DaemonError) -> DaemonError {
    match err {
        DaemonError::LocalTransport { operation, message }
            if matches!(
                operation,
                "store_install_conflict"
                    | "store_publisher_untrusted"
                    | "store_digest_mismatch"
                    | "store_catalog_invalid"
                    | "store_catalog_expired"
                    | "store_catalog_untrusted"
                    | "store_signature_invalid"
                    | "store_download_timeout"
                    | "store_unavailable"
                    | "store_install_failed"
                    | "store_upload_failed"
                    | "publisher_revoked"
                    | "storage_unavailable"
            ) || operation.starts_with("app_") =>
        {
            let _ = message;
            store_error(operation, app_install_failure_reason(operation))
        }
        other => other,
    }
}

/// Wait for package verification (`Preparing`) to settle so `chariox.store.install` reports
/// pre-approval failures (such as an incompatible contract) directly to the agent in plain words
/// instead of returning `ok: true` with `phase: "preparing"` when no approval card will appear.
async fn await_store_install_preparation(
    runtime: &KernelRuntimeState,
    owner: &str,
    mut operation: crate::local::AppInstallOperationSummary,
) -> Result<crate::local::AppInstallOperationSummary, DaemonError> {
    let deadline = Instant::now() + STORE_INSTALL_PREPARE_WAIT;
    while (operation.phase == crate::local::AppInstallOperationPhase::Preparing
        || (operation.phase == crate::local::AppInstallOperationPhase::AwaitingApproval
            && operation.interaction_id.is_none()))
        && Instant::now() < deadline
    {
        runtime.app_control().installs().pump(runtime).await;
        let status_req = LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
            request_id: operation.request_id.clone(),
        });
        let mut status_cmd =
            KernelCommand::from_local_request("store-install-status", None, None, &status_req);
        status_cmd.caller.user_id = Some(owner.to_owned());
        if let Some(LocalDaemonResponse::AppInstallOperationStatus { operation: next }) = runtime
            .app_control()
            .installs()
            .execute(runtime, &status_cmd, &status_req)
            .await
        {
            operation = next;
            if operation.phase != crate::local::AppInstallOperationPhase::Preparing
                && !(operation.phase == crate::local::AppInstallOperationPhase::AwaitingApproval
                    && operation.interaction_id.is_none())
            {
                break;
            }
        }
        tokio::time::sleep(STORE_INSTALL_PREPARE_POLL).await;
    }
    match operation.phase {
        crate::local::AppInstallOperationPhase::Failed => {
            let code = operation.failure.as_deref().unwrap_or("app_install_failed");
            Err(store_error(
                app_install_failure_code(code),
                app_install_failure_reason(code),
            ))
        }
        crate::local::AppInstallOperationPhase::Cancelled => Err(store_error(
            "app_install_cancelled",
            app_install_failure_reason("app_install_cancelled"),
        )),
        _ => Ok(operation),
    }
}

pub async fn dispatch_store_tool(
    runtime: &KernelRuntimeState,
    auth_token: &str,
    tool_name: &str,
    arguments: serde_json::Value,
) -> Result<RuntimeToolResult, DaemonError> {
    let (session_id, owner, agent_id) = runtime.store_tool_caller_agent(auth_token)?;

    match tool_name {
        "chariox.store.list" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                query: Option<String>,
                category: Option<String>,
            }
            let args: Args = serde_json::from_value(arguments).map_err(|_| {
                store_error(
                    "invalid_request",
                    "invalid arguments for chariox.store.list",
                )
            })?;
            let req = LocalDaemonRequest::Store(StoreRequest::List {
                query: args.query,
                category: args.category,
            });
            let mut cmd =
                KernelCommand::from_local_request("mcp-store-list", Some(session_id), None, &req);
            cmd.caller.user_id = Some(owner);
            let config = runtime.config_snapshot().await;
            let response = execute(
                &config,
                runtime,
                &cmd,
                match &req {
                    LocalDaemonRequest::Store(inner) => inner,
                    _ => unreachable!(),
                },
            )
            .await?;
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(response).unwrap_or_default(),
            })
        }
        "chariox.store.get" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                app_id: String,
            }
            let args: Args = serde_json::from_value(arguments)
                .map_err(|_| store_error("invalid_request", "app_id is required"))?;
            let req = LocalDaemonRequest::Store(StoreRequest::Get {
                app_id: args.app_id,
            });
            let mut cmd =
                KernelCommand::from_local_request("mcp-store-get", Some(session_id), None, &req);
            cmd.caller.user_id = Some(owner);
            let config = runtime.config_snapshot().await;
            let response = execute(
                &config,
                runtime,
                &cmd,
                match &req {
                    LocalDaemonRequest::Store(inner) => inner,
                    _ => unreachable!(),
                },
            )
            .await?;
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(response).unwrap_or_default(),
            })
        }
        "chariox.store.progress" => {
            let req = LocalDaemonRequest::Store(StoreRequest::Progress);
            let mut cmd = KernelCommand::from_local_request(
                "mcp-store-progress",
                Some(session_id),
                None,
                &req,
            );
            cmd.caller.user_id = Some(owner);
            let config = runtime.config_snapshot().await;
            let response = execute(
                &config,
                runtime,
                &cmd,
                match &req {
                    LocalDaemonRequest::Store(inner) => inner,
                    _ => unreachable!(),
                },
            )
            .await?;
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(response).unwrap_or_default(),
            })
        }
        "chariox.store.install" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                app_id: String,
                version: Option<String>,
                request_id: Option<String>,
            }
            let args: Args = serde_json::from_value(arguments)
                .map_err(|_| store_error("invalid_request", "app_id is required"))?;
            let request_id = args
                .request_id
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| format!("store-{:032x}", rand::random::<u128>()));
            let req = LocalDaemonRequest::Store(StoreRequest::Install {
                app_id: args.app_id,
                version: args.version,
                request_id,
                session_id: Some(session_id.clone()),
            });
            let owner_turn_consent = agent_id
                .as_deref()
                .and_then(|agent| runtime.owner_agent_install_consent_for_run(&session_id, agent));
            let mut cmd = KernelCommand::from_local_request(
                "mcp-store-install",
                Some(session_id),
                None,
                &req,
            );
            cmd.caller.user_id = Some(owner.clone());
            let config = runtime.config_snapshot().await;
            let response = execute_with_consent(
                &config,
                runtime,
                &cmd,
                match &req {
                    LocalDaemonRequest::Store(inner) => inner,
                    _ => unreachable!(),
                },
                owner_turn_consent,
            )
            .await
            .map_err(plain_store_install_error)?;
            let response = match response {
                LocalDaemonResponse::Store {
                    result: StoreResponse::InstallStarted { operation },
                } => {
                    let settled =
                        await_store_install_preparation(runtime, &owner, *operation).await?;
                    LocalDaemonResponse::Store {
                        result: StoreResponse::InstallStarted {
                            operation: Box::new(settled),
                        },
                    }
                }
                other => other,
            };
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::to_value(response).unwrap_or_default(),
            })
        }
        _ => Err(store_error("invalid_request", "Unknown store tool")),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub fn runtime_for(config: &DaemonConfig) -> KernelRuntimeState {
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let cfg_store = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            cfg_store,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        )
    }

    /// Serves one package of `len` bytes over loopback HTTP at `bytes_per_sec`, the way a slow phone
    /// link delivers it. With `stall_after`, it stops sending after that many bytes and holds the
    /// connection open.
    fn serve_paced(
        len: usize,
        bytes_per_sec: u64,
        stall_after: Option<usize>,
        content_length: usize,
    ) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            let started = Instant::now();
            let chunk = vec![7u8; 16 * 1024];
            let mut sent = 0usize;
            while sent < len {
                if stall_after.is_some_and(|limit| sent >= limit) {
                    std::thread::sleep(Duration::from_secs(30));
                    return;
                }
                let n = chunk.len().min(len - sent);
                if stream.write_all(&chunk[..n]).is_err() {
                    return;
                }
                sent += n;
                let due = Duration::from_secs_f64(sent as f64 / bytes_per_sec as f64);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
        });
        format!("http://{addr}/v1/packages/com.chariox.univer/1.0.0/pkg.chariox-app")
    }

    /// Sheets (Univer) is 13,252,608 bytes. Over a 6 Mbit/s phone link it needs about 18 s; the
    /// Store's former flat 15 s request timeout cut it off ("timed out reading response").
    #[test]
    fn a_13_mb_package_downloads_over_a_6_mbit_link() {
        let len = 13_252_608;
        let url = serve_paced(len, 6_000_000 / 8, None, len);
        let started = Instant::now();
        let bytes = download_package(&url, len as u64, 64 << 20, STORE_PACKAGE_DOWNLOAD, &|_| {})
            .expect("a steadily moving 13 MB download completes");
        assert_eq!(bytes.len(), len);
        assert!(
            started.elapsed() > STORE_HTTP_TIMEOUT,
            "the link was really slower than 15 s"
        );
    }

    #[test]
    fn a_stalled_package_download_ends_at_the_stall_limit() {
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(1),
            min_bytes_per_sec: 1024,
        };
        let len = 1_000_000;
        let url = serve_paced(len, 10_000_000, Some(200_000), len);
        let started = Instant::now();
        let error = download_package(&url, len as u64, 64 << 20, limits, &|_| {}).unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "store_download_timeout",
                    ..
                }
            ),
            "mid-body stall must report store_download_timeout, got: {error:?}"
        );
        assert!(error.to_string().contains("stalled for 1 s"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_package_download_past_its_size_based_cap_ends() {
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(1),
            stall: Duration::from_secs(5),
            min_bytes_per_sec: 1_000_000,
        };
        let len = 1_000_000;
        // 250 kB/s moves steadily but would need 4 s; the cap for 1 MB at 1 MB/s is 1 s + 1 s.
        let url = serve_paced(len, 250_000, None, len);
        let error = download_package(&url, len as u64, 64 << 20, limits, &|_| {}).unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "store_download_timeout",
                    ..
                }
            ),
            "size-based cap timeout must report store_download_timeout, got: {error:?}"
        );
        assert!(
            error.to_string().contains("took longer than 2 s"),
            "{error}"
        );
    }

    /// Review P2: a response head trickled a byte at a time never returns a body read, so only an
    /// overall deadline can end it. Before, it ran for as long as the trickle lasted.
    #[test]
    fn a_trickled_response_head_ends_at_the_deadline() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let head = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 1000\r\nX-Slow: ..................................................\r\n\r\n";
            for byte in head {
                if stream.write_all(&[*byte]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(30),
            min_bytes_per_sec: 1_000_000,
        };
        let started = Instant::now();
        let error = download_package(
            &format!("http://{addr}/v1/packages/com.chariox.todo/2.0.0/pkg.chariox-app"),
            1000,
            64 << 20,
            limits,
            &|_| {},
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "store_unavailable",
                    ..
                }
            ),
            "unanswered headers must report store_unavailable, got: {error:?}"
        );
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(
            started.elapsed() < limits.cap(1000) + Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    /// Writes to the socket a byte at a time once `slow` is set, so the TLS record that carries the
    /// body arrives over minutes and rustls never returns from one read in between.
    struct TricklingSocket {
        inner: std::net::TcpStream,
        slow: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl std::io::Read for TricklingSocket {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::io::Read::read(&mut self.inner, buf)
        }
    }

    impl std::io::Write for TricklingSocket {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.is_empty() || !self.slow.load(std::sync::atomic::Ordering::SeqCst) {
                return std::io::Write::write(&mut self.inner, buf);
            }
            std::thread::sleep(Duration::from_millis(100));
            std::io::Write::write(&mut self.inner, &buf[..1])
        }
        fn flush(&mut self) -> std::io::Result<()> {
            std::io::Write::flush(&mut self.inner)
        }
    }

    /// Review P2: over HTTPS a trickled body record blocks inside one read; the overall deadline still
    /// ends the download, worker thread, and socket at the cap. Before, the worker and socket outlived
    /// the cap for the whole record (minutes or hours at this rate).
    #[test]
    fn a_trickled_https_body_record_ends_at_the_cap() {
        use std::io::{BufRead, BufReader, Write};
        let dir = crate::test_support::TestTempDir::new("store-https-trickle");
        let (server_cfg, client_cfg) =
            crate::test_support::localhost_tls::generate_localhost_tls(dir.path());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (server_done_tx, server_done_rx) = std::sync::mpsc::channel();
        let server_thread = std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let slow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let socket = TricklingSocket {
                inner: tcp,
                slow: slow.clone(),
            };
            let connection = rustls::ServerConnection::new(server_cfg).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, socket);
            let mut line = String::new();
            {
                let mut request = BufReader::new(&mut tls);
                while request.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
            }
            let len = 64 * 1024;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            if tls
                .write_all(head.as_bytes())
                .and_then(|()| tls.flush())
                .is_ok()
            {
                slow.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = tls.write_all(&vec![7u8; len]).and_then(|()| tls.flush());
            }
            let _ = server_done_tx.send(());
        });
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(30),
            min_bytes_per_sec: 1_000_000,
        };
        let started = Instant::now();
        let (result, worker) = download_package_run(
            ureq::AgentBuilder::new(),
            client_cfg,
            &format!("https://localhost:{port}/v1/packages/com.chariox.todo/2.0.0/pkg.chariox-app"),
            64 * 1024,
            64 << 20,
            limits,
            &|_| {},
        );
        let error = result.unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "store_download_timeout",
                    ..
                }
            ),
            "HTTPS body trickle cap must report store_download_timeout, got: {error:?}"
        );
        assert!(
            error.to_string().contains("took longer than 3 s"),
            "{error}"
        );
        let cap = limits.cap(64 * 1024);
        assert!(
            started.elapsed() < cap + Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        let worker = worker.expect("download worker was spawned");
        let cleanup_deadline = started + cap + Duration::from_secs(2);
        while !worker.is_finished() {
            assert!(
                Instant::now() < cleanup_deadline,
                "HTTPS download worker still alive {:?} after start (cap {:?})",
                started.elapsed(),
                cap
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        worker.join().expect("download worker exited cleanly");
        server_done_rx
            .recv_timeout(cleanup_deadline.saturating_duration_since(Instant::now()))
            .expect("server must observe the client socket closing by cap + slack");
        server_thread.join().expect("server thread exited cleanly");
    }

    /// Review P2: a trickled TLS handshake must end both the caller and the download worker/socket
    /// at the first-byte deadline rather than lingering inside rustls::complete_io.
    #[test]
    fn a_trickled_tls_handshake_ends_worker_and_socket_at_first_byte_limit() {
        let dir = crate::test_support::TestTempDir::new("store-tls-handshake-trickle");
        let (server_cfg, client_cfg) =
            crate::test_support::localhost_tls::generate_localhost_tls(dir.path());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (server_done_tx, server_done_rx) = std::sync::mpsc::channel();
        let server_thread = std::thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let slow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let socket = TricklingSocket { inner: tcp, slow };
            let connection = rustls::ServerConnection::new(server_cfg).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, socket);
            let mut buf = [0u8; 64];
            let _ = tls.read(&mut buf);
            let _ = server_done_tx.send(());
        });
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(2),
            stall: Duration::from_secs(30),
            min_bytes_per_sec: 1_000_000,
        };
        let started = Instant::now();
        let (result, worker) = download_package_run(
            ureq::AgentBuilder::new(),
            client_cfg,
            &format!("https://localhost:{port}/v1/packages/com.chariox.todo/2.0.0/pkg.chariox-app"),
            64 * 1024,
            64 << 20,
            limits,
            &|_| {},
        );
        let error = result.unwrap_err();
        assert!(
            matches!(
                error,
                DaemonError::LocalTransport {
                    operation: "store_unavailable",
                    ..
                }
            ),
            "TLS handshake timeout before first byte must report store_unavailable, got: {error:?}"
        );
        assert!(
            error.to_string().contains("did not answer")
                && error
                    .to_string()
                    .contains("check the Store URL and connection, then try again"),
            "{error}"
        );
        assert!(
            started.elapsed() < limits.first_byte + Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        let worker = worker.expect("download worker was spawned");
        let cleanup_deadline = started + limits.first_byte + Duration::from_secs(2);
        while !worker.is_finished() {
            assert!(
                Instant::now() < cleanup_deadline,
                "TLS handshake worker still alive {:?} after start",
                started.elapsed()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        worker.join().expect("download worker exited cleanly");
        server_done_rx
            .recv_timeout(cleanup_deadline.saturating_duration_since(Instant::now()))
            .expect("server must observe the TLS handshake socket closing by first_byte + slack");
        server_thread.join().expect("server thread exited cleanly");
    }

    #[test]
    fn a_package_larger_than_its_signed_size_is_refused() {
        let url = serve_paced(300_000, 50_000_000, None, 300_000);
        let error =
            download_package(&url, 200_000, 64 << 20, STORE_PACKAGE_DOWNLOAD, &|_| {}).unwrap_err();
        assert!(
            error.to_string().contains("larger than its signed size"),
            "{error}"
        );
        let error = download_package(
            "http://127.0.0.1:9/never",
            70 << 20,
            64 << 20,
            STORE_PACKAGE_DOWNLOAD,
            &|_| {},
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("exceeds maximum size"),
            "{error}"
        );
    }

    #[test]
    fn row_1377_package_download_allows_30s_stall_streams_past_first_byte_and_distinguishes_http_errors(
    ) {
        use std::io::{BufRead, BufReader, Write};

        assert_eq!(STORE_HTTP_TIMEOUT, Duration::from_secs(15));
        assert_eq!(STORE_PACKAGE_DOWNLOAD.first_byte, Duration::from_secs(15));
        assert_eq!(STORE_PACKAGE_DOWNLOAD.stall, Duration::from_secs(30));
        // 9.17 MB Excalidraw package over slow Wi-Fi gets > 2.5 min overall cap.
        assert!(STORE_PACKAGE_DOWNLOAD.cap(9_620_000) >= Duration::from_secs(150));

        // Steadily streaming past first_byte (1 s) succeeds within cap (6 s).
        let limits = PackageDownloadLimits {
            first_byte: Duration::from_secs(1),
            stall: Duration::from_secs(2),
            min_bytes_per_sec: 16 * 1024,
        };
        let len = 96 * 1024;
        let url = serve_paced(len, 48 * 1024, None, len);
        let started = Instant::now();
        let bytes = download_package(&url, len as u64, 64 << 20, limits, &|_| {})
            .expect("steadily streaming package must succeed past first_byte timeout");
        assert_eq!(bytes.len(), len);
        assert!(started.elapsed() > limits.first_byte);

        // HTTP 503 from Store still maps to store_unavailable (not store_download_timeout).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let err = download_package(
            &format!("http://{addr}/v1/packages/com.chariox.excalidraw/1.0.0/pkg.chariox-app"),
            1024,
            64 << 20,
            limits,
            &|_| {},
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                DaemonError::LocalTransport {
                    operation: "store_unavailable",
                    ..
                }
            ),
            "HTTP 503 must remain store_unavailable, got: {err:?}"
        );
    }

    #[test]
    fn verify_signed_catalog_accepts_valid_and_rejects_tampered_expired_untrusted() {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let verifying = signing.verifying_key();
        let trusted = vec![TrustedPublisher {
            publisher_id: "com.chariox".into(),
            key_id: "test-key".into(),
            public_key: verifying,
        }];
        let now_ms = 1_800_000_000_000u64;
        let payload = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 60_000,
            "publisher": { "id": "com.chariox", "name": "Chariox", "key_id": "test-key" },
            "apps": []
        });
        let bytes = serde_json::to_vec(&payload).unwrap();
        let sig = base64::engine::general_purpose::STANDARD.encode(signing.sign(&bytes).to_bytes());

        let (catalog, key) = verify_signed_catalog(&bytes, &sig, &trusted, now_ms + 1_000).unwrap();
        assert_eq!(catalog.publisher.id, "com.chariox");
        assert_eq!(key.key_id, "test-key");

        // Tampered bytes fail closed
        let mut tampered = bytes.clone();
        tampered[1] = b' ';
        assert!(verify_signed_catalog(&tampered, &sig, &trusted, now_ms + 1_000).is_err());

        // Expired catalog fails closed
        assert!(verify_signed_catalog(&bytes, &sig, &trusted, now_ms + 120_000).is_err());

        // Untrusted publisher fails closed
        assert!(verify_signed_catalog(&bytes, &sig, &[], now_ms + 1_000).is_err());
    }

    #[test]
    fn collect_release_installations_ignores_dev_channel_copies() {
        use chariox_app_runtime::installation::{
            ActiveGeneration, CapabilityApproval, Installation, ReleaseMetadata,
        };
        let make_inst = |id: &str, channel: InstallationChannel, version: &str| Installation {
            installation_id: id.into(),
            app_id: "com.chariox.todo".into(),
            owner_id: "owner-1".into(),
            channel,
            dev_room_id: (channel == InstallationChannel::Dev).then(|| "room-1".into()),
            generation: 2,
            active: Some(ActiveGeneration {
                generation: 2,
                release: ReleaseMetadata {
                    app_id: "com.chariox.todo".into(),
                    version: version.into(),
                    publisher_id: "com.chariox".into(),
                    package_digest: "sha256:abc".into(),
                    schema_version: 1,
                    capabilities_digest: "sha256:cap".into(),
                    catalog_digest: "sha256:cat".into(),
                    view_digest: "sha256:view".into(),
                    has_view: true,
                    display_name: Some("Todo".into()),
                    icon: None,
                    window_mode: None,
                    links: vec![],
                },
                approval: CapabilityApproval {
                    decision_id: "dec-1".into(),
                    authority_ref: "owner-1".into(),
                },
            }),
            pending_generation: None,
            admission_paused: false,
            retained: None,
        };

        // DEV-only installation must not shadow the release channel.
        let mut dev_only = BTreeMap::new();
        collect_release_installations(
            vec![make_inst("app_dev", InstallationChannel::Dev, "9.9.9-dev")],
            &mut dev_only,
        );
        assert!(dev_only.is_empty());

        // When DEV and Release coexist, only Release is selected regardless of ordering.
        let mut mixed = BTreeMap::new();
        collect_release_installations(
            vec![
                make_inst("app_rel", InstallationChannel::Release, "2.0.0"),
                make_inst("app_dev", InstallationChannel::Dev, "9.9.9-dev"),
            ],
            &mut mixed,
        );
        let selected = mixed.get("com.chariox.todo").unwrap();
        assert_eq!(selected.installation_id, "app_rel");
        assert_eq!(selected.version, "2.0.0");
    }

    #[test]
    fn store_install_replay_matches_same_request_and_rejects_mismatches() {
        use crate::durable_state::app_installation_operations::{
            DeploymentInstall, InstallInput, InstallPhase,
        };
        use chariox_app_runtime::installation::StageToken;

        let make_op =
            |phase: InstallPhase,
             digest: &str,
             session_id: &str,
             source: AcquisitionSource,
             deployment: Option<DeploymentInstall>| InstallOperation {
                input: Some(InstallInput {
                    source,
                    expected_upload_digest: None,
                    session_id: session_id.into(),
                    upload_handle: "upload-1".into(),
                    update: None,
                    deployment,
                    owner_turn_consent: None,
                }),
                review: None,
                interaction_id: None,
                request_id: "req-1".into(),
                token: StageToken {
                    installation_id: "app_1".into(),
                    base_generation: 0,
                    generation: 1,
                },
                package_digest: digest.into(),
                phase,
                attempt: None,
                failure: None,
                cleanup_pending: false,
                approved: false,
            };

        // Same Library install replays across AwaitingApproval and Committed.
        let pending = make_op(
            InstallPhase::AwaitingApproval,
            "sha256:pkg1",
            "",
            AcquisitionSource::Library,
            None,
        );
        let committed = make_op(
            InstallPhase::Committed,
            "sha256:pkg1",
            "",
            AcquisitionSource::Library,
            None,
        );
        assert!(matches_store_install_replay(&pending, "sha256:pkg1", ""));
        assert!(matches_store_install_replay(&committed, "sha256:pkg1", ""));

        // Different package digest, session, source, or deployment copy must reject.
        assert!(!matches_store_install_replay(&pending, "sha256:pkg2", ""));
        assert!(!matches_store_install_replay(
            &pending,
            "sha256:pkg1",
            "room-1"
        ));
        let local_file = make_op(
            InstallPhase::AwaitingApproval,
            "sha256:pkg1",
            "",
            AcquisitionSource::LocalFile,
            None,
        );
        assert!(!matches_store_install_replay(
            &local_file,
            "sha256:pkg1",
            ""
        ));
        let dep = make_op(
            InstallPhase::AwaitingApproval,
            "sha256:pkg1",
            "",
            AcquisitionSource::Library,
            Some(DeploymentInstall {
                consent: "c1".into(),
                deployment_id: "d1".into(),
            }),
        );
        assert!(!matches_store_install_replay(&dep, "sha256:pkg1", ""));

        // Deterministic upload id matches across identical retries and differs across inputs.
        assert_eq!(
            store_upload_request_id("req-1", "sha256:pkg1"),
            store_upload_request_id("req-1", "sha256:pkg1")
        );
        assert_ne!(
            store_upload_request_id("req-1", "sha256:pkg1"),
            store_upload_request_id("req-2", "sha256:pkg1")
        );
    }

    #[test]
    fn public_store_uses_release_pins_and_preserves_url_and_pin_overrides() {
        let _guard = crate::env_lock::lock();
        let dir = crate::test_support::TestTempDir::new("store-release-pins");
        // SAFETY: serialized and restored by env_lock.
        unsafe {
            std::env::set_var("CHARIOX_BUILTIN_APPS_DIR", dir.path());
            for key in [
                "CHARIOX_STORE_URL",
                "CHARIOX_STORE_PUBLISHER_ID",
                "CHARIOX_STORE_KEY_ID",
                "CHARIOX_STORE_PUBLIC_KEY_BASE64",
            ] {
                std::env::remove_var(key);
            }
        }
        let mut config = UserStoreConfig::default();
        assert!(resolve_store(&config).unwrap().is_none());
        let release = SigningKey::from_bytes(&[13; 32]).verifying_key();
        let custom = SigningKey::from_bytes(&[14; 32]).verifying_key();
        config.publisher_id = Some("com.example".into());
        config.key_id = Some("custom".into());
        config.public_key_base64 =
            Some(base64::engine::general_purpose::STANDARD.encode(custom.as_bytes()));
        // A custom pin alone is never a trust root for the public registry.
        assert!(resolve_store(&config).unwrap().is_none());
        std::fs::write(dir.path().join("mail.publisher.json"), serde_json::json!({
            "publisher_id": "com.chariox",
            "key_id": "release",
            "public_key_base64": base64::engine::general_purpose::STANDARD.encode(release.as_bytes()),
        }).to_string()).unwrap();
        let public = resolve_store(&UserStoreConfig::default()).unwrap().unwrap();
        assert_eq!(public.url, UserStoreConfig::public_url().unwrap());
        assert!(public.url.ends_with("/store"));
        assert_eq!(public.trusted.len(), 1);
        assert_eq!(public.trusted[0].public_key, release);
        assert_eq!(resolve_store(&config).unwrap().unwrap().trusted.len(), 1);
        config.url = Some("https://registry.example/custom/".into());
        let configured = resolve_store(&config).unwrap().unwrap();
        assert_eq!(configured.url, "https://registry.example/custom");
        assert_eq!(configured.trusted.len(), 2);
        assert_eq!(configured.trusted[1].public_key, custom);
        // SAFETY: serialized and restored by env_lock.
        unsafe { std::env::set_var("CHARIOX_STORE_URL", "http://127.0.0.1:8123/test/") };
        assert_eq!(
            resolve_store(&config).unwrap().unwrap().url,
            "http://127.0.0.1:8123/test"
        );
        // SAFETY: serialized and restored by env_lock.
        unsafe { std::env::set_var("CHARIOX_STORE_URL", "http://not-loopback.example") };
        assert!(resolve_store(&config).is_err());
    }

    #[tokio::test]
    async fn unconfigured_store_returns_plain_not_configured_without_error_text() {
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        // SAFETY: serialized by crate::env_lock::lock() across tests.
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig::default();

        assert_eq!(config.user_config.store.configured_url().unwrap(), None);

        let runtime = runtime_for(&config);
        let req = LocalDaemonRequest::Store(StoreRequest::List {
            query: None,
            category: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-unconfigured", None, None, &req);
        cmd.caller.user_id = Some("alice".into());

        let result = execute(
            &config,
            &runtime,
            &cmd,
            match &req {
                LocalDaemonRequest::Store(inner) => inner,
                _ => unreachable!(),
            },
        )
        .await;

        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }

        match result.expect("unconfigured Store must return a plain non-error response") {
            LocalDaemonResponse::Store {
                result: StoreResponse::NotConfigured { message },
            } => {
                assert_eq!(message, STORE_NOT_CONFIGURED_MESSAGE);
                let lower = message.to_ascii_lowercase();
                assert!(!lower.contains("error"), "no error wording: {message}");
                assert!(
                    !lower.contains("config.toml") && !lower.contains("chariox_store_url"),
                    "plain product wording only: {message}"
                );
            }
            other => panic!("expected StoreResponse::NotConfigured, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn revoked_custom_publisher_pin_is_never_reused_via_304_etag_cache() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let _guard = crate::env_lock::lock();
        let saved_env: Vec<(&str, Option<std::ffi::OsString>)> = [
            "CHARIOX_STORE_URL",
            "CHARIOX_STORE_PUBLISHER_ID",
            "CHARIOX_STORE_KEY_ID",
            "CHARIOX_STORE_PUBLIC_KEY_BASE64",
        ]
        .into_iter()
        .map(|key| {
            let prev = std::env::var_os(key);
            // SAFETY: serialized by crate::env_lock::lock() across tests.
            unsafe { std::env::remove_var(key) };
            (key, prev)
        })
        .collect();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[19u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let now_ms = crate::session::unix_epoch_ms();
        let payload = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 300_000,
            "publisher": {
                "id": "com.custom.revoked",
                "name": "Custom Revoked",
                "key_id": "revoked-key-1"
            },
            "apps": []
        });
        let catalog_bytes = serde_json::to_vec(&payload).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let saw_if_none_match = Arc::new(AtomicBool::new(false));
        let saw_flag = Arc::clone(&saw_if_none_match);
        let serve_catalog = catalog_bytes.clone();
        let serve_sig = sig_text.clone();
        let server_thread = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut has_inm = false;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if line.to_ascii_lowercase().starts_with("if-none-match:") {
                        has_inm = true;
                        saw_flag.store(true, Ordering::SeqCst);
                    }
                }
                if request_line.starts_with("GET /v1/catalog.json ") {
                    if has_inm {
                        let _ = stream.write_all(
                            b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            serve_catalog.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&serve_catalog);
                    }
                } else if request_line.starts_with("GET /v1/catalog.sig ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        serve_sig.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(serve_sig.as_bytes());
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let store_url = format!("http://{addr}");
        let mut store_cfg = UserStoreConfig {
            url: Some(store_url.clone()),
            publisher_id: Some("com.custom.revoked".into()),
            key_id: Some("revoked-key-1".into()),
            public_key_base64: Some(pub_b64),
        };

        // 1. With custom pin configured, catalog verifies and populates ETag cache.
        let (_, catalog, verified_key) =
            fetch_verified_catalog(resolve_store(&store_cfg).unwrap().unwrap())
                .await
                .expect("catalog should verify while custom pin is configured");
        assert_eq!(catalog.publisher.id, "com.custom.revoked");
        assert_eq!(verified_key.key_id, "revoked-key-1");

        // 2. Unsetting the first pin field immediately revokes trust and must not reuse
        //    the cached ETag / 304 Not Modified response.
        store_cfg.publisher_id = None;
        let err = fetch_verified_catalog(resolve_store(&store_cfg).unwrap().unwrap())
            .await
            .expect_err("revoking first custom pin field must reject cached catalog");
        assert!(
            err.to_string().contains("not a trusted publisher pin"),
            "expected untrusted publisher error, got: {err}"
        );
        assert!(
            !saw_if_none_match.load(Ordering::SeqCst),
            "must not send If-None-Match for an untrusted cached catalog"
        );
        assert!(
            catalog_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none(),
            "stale untrusted catalog cache entry must be cleared"
        );

        let _ = server_thread.join();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        for (key, prev) in saved_env {
            match prev {
                Some(val) => unsafe { std::env::set_var(key, val) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }

    #[test]
    fn row_1541_store_address_asking_for_sign_in_reports_store_auth_required() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let _env_guard = crate::env_lock::lock();
        let saved = std::env::var("CHARIOX_STORE_URL").ok();
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let html_body = "<!DOCTYPE html><html><head><title>Sign in</title></head><body>Cloudflare Access</body></html>";
        let html_response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html_body}",
            html_body.len()
        );
        let cases: Vec<(&str, String)> = vec![
            (
                "cloudflare_access_302",
                "HTTP/1.1 302 Found\r\nLocation: https://team.cloudflareaccess.com/cdn-cgi/access/login/store.example.test?kid=abc\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            ),
            (
                "http_401",
                "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            ),
            ("html_sign_in_page", html_response),
        ];

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for (label, response) in cases {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                let server_thread = std::thread::spawn(move || {
                    if let Ok((mut stream, _)) = listener.accept() {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                                break;
                            }
                        }
                        let _ = stream.write_all(response.as_bytes());
                    }
                });
                let store_url = format!("http://{addr}");
                let store_cfg = UserStoreConfig {
                    url: Some(store_url.clone()),
                    publisher_id: None,
                    key_id: None,
                    public_key_base64: None,
                };
                let err = fetch_verified_catalog(resolve_store(&store_cfg).unwrap().unwrap())
                    .await
                    .expect_err("sign-in gated Store must fail");
                let _ = server_thread.join();
                assert!(
                    matches!(
                        err,
                        DaemonError::LocalTransport {
                            operation: "store_auth_required",
                            ref message,
                        } if message.contains(&store_url) && message.contains("asks for a sign-in")
                    ),
                    "{label}: expected store_auth_required naming {store_url}, got: {err:?}"
                );
            }
        });

        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match saved {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
    }

    #[tokio::test]
    async fn row_1471_cloud_linked_kernel_uses_cloud_store_without_hand_configured_store_url() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        // SAFETY: serialized by crate::env_lock::lock() across tests.
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[23u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let now_ms = crate::session::unix_epoch_ms();
        let payload = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 3_600_000,
            "publisher": { "id": "com.chariox.test", "name": "Chariox Test", "key_id": "cloud-key-1" },
            "apps": [{
                "app_id": "com.chariox.todo",
                "display_name": "Todo",
                "summary": "Tasks",
                "description": "Task manager",
                "category": "Productivity",
                "version": "2.0.0",
                "publisher": { "id": "com.chariox.test", "name": "Chariox Test", "key_id": "cloud-key-1" },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "node",
                "package_url": "/v1/packages/com.chariox.todo/2.0.0/0000000000000000000000000000000000000000000000000000000000000000.chariox-app",
                "package_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "package_bytes": 1024
            }]
        });
        let catalog_bytes = serde_json::to_vec(&payload).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener
            .set_nonblocking(false)
            .expect("blocking listener for test");
        let serve_catalog = catalog_bytes.clone();
        let serve_sig = sig_text.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    break;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                }
                if request_line.starts_with("GET /store/v1/catalog.json ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        serve_catalog.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&serve_catalog);
                } else if request_line.starts_with("GET /store/v1/catalog.sig ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        serve_sig.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(serve_sig.as_bytes());
                    break;
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: None,
            publisher_id: Some("com.chariox.test".into()),
            key_id: Some("cloud-key-1".into()),
            public_key_base64: Some(pub_b64),
        };
        config.relay_url = Some("wss://relay.example.test".into());
        config.relay_token = Some("synthetic-cloud-relay-token".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: format!("http://{addr}"),
            email: "alice@example.test".into(),
            account_id: "acct-1".into(),
            user_id: "alice".into(),
            account_slug: "alice".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.example.test".into(),
            issuer_id: "issuer-1".into(),
            ..crate::config::PersistedCloudRelayProfile::default()
        });

        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let cfg_store = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        let runtime = KernelRuntimeState::new_with_owned_state(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            cfg_store,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        );
        let req = LocalDaemonRequest::Store(StoreRequest::List {
            query: None,
            category: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-cloud-linked", None, None, &req);
        cmd.caller.user_id = Some("alice".into());

        let result = execute(
            &config,
            &runtime,
            &cmd,
            match &req {
                LocalDaemonRequest::Store(inner) => inner,
                _ => unreachable!(),
            },
        )
        .await;

        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }

        match result.expect("Cloud-linked kernel must list apps from its linked Cloud Store") {
            LocalDaemonResponse::Store {
                result:
                    StoreResponse::Listed {
                        store_url, apps, ..
                    },
            } => {
                assert_eq!(store_url, format!("http://{addr}/store"));
                assert_eq!(apps.len(), 1);
                assert_eq!(apps[0].app_id, "com.chariox.todo");
            }
            other => {
                panic!("expected StoreResponse::Listed from linked Cloud Store, got {other:?}")
            }
        }
        let _ = server.join();
    }

    fn build_store_test_runtime(config: &DaemonConfig) -> KernelRuntimeState {
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let cfg_store = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            cfg_store,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        )
    }

    fn spawn_signed_store_server(
        path_prefix: &'static str,
        app_id: &str,
        signing: &SigningKey,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let now_ms = crate::session::unix_epoch_ms();
        let payload = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 3_600_000,
            "publisher": { "id": "com.chariox.test", "name": "Chariox Test", "key_id": "cloud-key-1" },
            "apps": [{
                "app_id": app_id,
                "display_name": app_id,
                "summary": "Test app",
                "description": "Test app",
                "category": "Productivity",
                "version": "1.0.0",
                "publisher": { "id": "com.chariox.test", "name": "Chariox Test", "key_id": "cloud-key-1" },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "node",
                "package_url": format!("/v1/packages/{app_id}/1.0.0/0000000000000000000000000000000000000000000000000000000000000000.chariox-app"),
                "package_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "package_bytes": 1024
            }]
        });
        let catalog_bytes = serde_json::to_vec(&payload).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let cat_prefix = format!("GET {path_prefix}/v1/catalog.json ");
            let sig_prefix = format!("GET {path_prefix}/v1/catalog.sig ");
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    break;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                }
                if request_line.starts_with(&cat_prefix) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if request_line.starts_with(&sig_prefix) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                    break;
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn row_1471_explicit_store_url_overrides_linked_cloud_and_advertised_store_url() {
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        // SAFETY: serialized by crate::env_lock::lock() across tests.
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[29u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let (advertised_url, advertised_srv) =
            spawn_signed_store_server("", "com.chariox.advertised", &signing);
        let (override_url, override_srv) =
            spawn_signed_store_server("", "com.chariox.override", &signing);

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: None,
            publisher_id: Some("com.chariox.test".into()),
            key_id: Some("cloud-key-1".into()),
            public_key_base64: Some(pub_b64),
        };
        config.relay_url = Some("wss://relay.example.test".into());
        config.relay_token = Some("synthetic-cloud-relay-token".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://unused-cloud.example.invalid".into(),
            email: "alice@example.test".into(),
            account_id: "acct-1".into(),
            user_id: "alice".into(),
            account_slug: "alice".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.example.test".into(),
            issuer_id: "issuer-1".into(),
            ..crate::config::PersistedCloudRelayProfile::default()
        });
        config.cloud_store_url = Some(advertised_url.clone());

        let runtime = build_store_test_runtime(&config);
        let req = LocalDaemonRequest::Store(StoreRequest::List {
            query: None,
            category: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-advertised", None, None, &req);
        cmd.caller.user_id = Some("alice".into());
        let inner = match &req {
            LocalDaemonRequest::Store(inner) => inner,
            _ => unreachable!(),
        };

        // 1. Cloud-advertised Store URL wins over `{api_url}/store` derivation.
        match execute(&config, &runtime, &cmd, inner).await.unwrap() {
            LocalDaemonResponse::Store {
                result:
                    StoreResponse::Listed {
                        store_url, apps, ..
                    },
            } => {
                assert_eq!(store_url, advertised_url);
                assert_eq!(apps[0].app_id, "com.chariox.advertised");
            }
            other => panic!("expected Listed from advertised Store URL, got {other:?}"),
        }

        // 2. Explicit `[store] url` overrides both Cloud-advertised and Cloud-derived URLs.
        config.user_config.store.url = Some(override_url.clone());
        match execute(&config, &runtime, &cmd, inner).await.unwrap() {
            LocalDaemonResponse::Store {
                result:
                    StoreResponse::Listed {
                        store_url, apps, ..
                    },
            } => {
                assert_eq!(store_url, override_url);
                assert_eq!(apps[0].app_id, "com.chariox.override");
            }
            other => panic!("expected Listed from explicit [store] url override, got {other:?}"),
        }

        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
        let _ = advertised_srv.join();
        let _ = override_srv.join();
    }

    #[tokio::test]
    async fn row_1471_cloud_derived_404_returns_not_configured_while_explicit_404_errors() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        // SAFETY: serialized by crate::env_lock::lock() across tests.
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok() {
                    if line.trim().is_empty() {
                        break;
                    }
                    line.clear();
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".into());
        config.relay_token = Some("synthetic-cloud-relay-token".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: format!("http://{addr}"),
            email: "alice@example.test".into(),
            account_id: "acct-1".into(),
            user_id: "alice".into(),
            account_slug: "alice".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.example.test".into(),
            issuer_id: "issuer-1".into(),
            ..crate::config::PersistedCloudRelayProfile::default()
        });
        let runtime = build_store_test_runtime(&config);
        let req = LocalDaemonRequest::Store(StoreRequest::List {
            query: None,
            category: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-cloud-404", None, None, &req);
        cmd.caller.user_id = Some("alice".into());
        let inner = match &req {
            LocalDaemonRequest::Store(inner) => inner,
            _ => unreachable!(),
        };

        // A Cloud without a Store answers 404: the public Store is next, which this build without
        // release pins does not have.
        match execute(&config, &runtime, &cmd, inner).await.unwrap() {
            LocalDaemonResponse::Store {
                result: StoreResponse::NotConfigured { message },
            } => assert_eq!(message, STORE_NOT_CONFIGURED_MESSAGE),
            other => panic!("expected NotConfigured for Cloud without Store, got {other:?}"),
        }

        // Explicit `[store] url` answering 404 must still return an error.
        config.user_config.store.url = Some(format!("http://{addr}/store"));
        let err = execute(&config, &runtime, &cmd, inner)
            .await
            .expect_err("explicit broken [store] url must fail with store_unavailable");
        assert!(err.to_string().contains("HTTP 404"), "unexpected: {err}");

        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
        let _ = server.join();
    }

    #[test]
    fn row_1471_unlinked_and_private_relay_kernels_resolve_no_cloud_store() {
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        // SAFETY: serialized by crate::env_lock::lock() across tests.
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };

        // Unlinked profile must not resolve Cloud Store.
        let mut unlinked = DaemonConfig::for_tests();
        unlinked.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            kernel_unlinked: true,
            ..Default::default()
        });
        unlinked.cloud_store_url = Some("https://store.example.test".into());
        assert!(linked_cloud_store(&unlinked).unwrap().is_none());

        // Private relay override suppresses Cloud profile and Cloud Store.
        let mut private = DaemonConfig::for_tests();
        private.relay_url = Some("wss://private-relay.example.test".into());
        private.relay_token = Some("synthetic-private-token".into());
        private.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://cloud-relay.example.test".into(),
            ..Default::default()
        });
        private.cloud_store_url = Some("https://store.example.test".into());
        assert!(linked_cloud_store(&private).unwrap().is_none());

        // Active Cloud profile without cloud_store_url derives `{api_url}/store`.
        let mut linked = DaemonConfig::for_tests();
        linked.relay_url = Some("wss://cloud-relay.example.test".into());
        linked.relay_token = Some("synthetic-cloud-token".into());
        linked.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test/".into(),
            relay_url: "wss://cloud-relay.example.test".into(),
            ..Default::default()
        });
        let store = linked_cloud_store(&linked).unwrap().unwrap();
        assert_eq!(store.registry.url, "https://cloud.example.test/store");
        assert!(store.assumed);

        // The public Store keeps its own trust rule, also when the linked Cloud names it.
        linked.cloud_store_url = Some(UserStoreConfig::public_url().unwrap());
        assert!(linked_cloud_store(&linked).unwrap().is_none());

        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
    }

    #[tokio::test]
    async fn row_2350_auto_update_incompatible_apps_updates_old_contract_from_store_and_skips_compatible(
    ) {
        use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
        use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
        use chariox_app_package::v2::{
            ActionDoes, AgentActionGroup, Build, ManifestV2, RequiredFeature, RuntimeV2,
        };
        use chariox_app_package::{
            verify_app, Capabilities, Limits, Publisher, Ui, VerificationPolicy,
        };
        use chariox_app_runtime::installation::{
            CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
        };
        use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};
        use std::collections::BTreeMap;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[97u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.row2350store".into(),
            key_id: "store-k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pack_app = |version: &str, contract_version: u32| -> Vec<u8> {
            let manifest = ManifestV2 {
                schema: "chariox.app.v2".into(),
                app_id: "com.example.row2350store.board".into(),
                version: version.into(),
                display_name: Some("Store Board".into()),
                icon: None,
                publisher: Publisher {
                    id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    name: "Row 2350 Store Publisher".into(),
                },
                app_contract_version: contract_version,
                resource_policy: "chariox.app.resources.v1".into(),
                world: None,
                broker_contract: Some("1.1.0".into()),
                required_features: vec![RequiredFeature::NodeV8],
                runtime: RuntimeV2::Node {
                    entry: "runtime/index.mjs".into(),
                },
                build: Build {
                    language: "javascript".into(),
                    toolchain: "node-lts@24".into(),
                    sdk_version: "0.1.0".into(),
                },
                ui: Some(Ui {
                    entry: "ui/index.html".into(),
                    agent_panel: None,
                    links: Default::default(),
                    window_mode: Default::default(),
                }),
                tools: Some("schemas/tools.json".into()),
                events: None,
                actions: None,
                ui_actions: None,
                agent_actions: vec![AgentActionGroup {
                    id: "all".into(),
                    name: "Use Board".into(),
                    does: ActionDoes::Read,
                    labels: Default::default(),
                    per: Vec::new(),
                    actions: vec!["ping".into()],
                }],
                capabilities: Capabilities::default(),
                migrations: None,
                idempotent_tools: vec!["ping".into()],
            };
            let tools = serde_json::json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
                }]
            });
            let files = BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export default { register(r) { r.tool('ping'); }, async callTool() { return '{\"ok\":true}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
                ),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><main>Store Board</main>".to_vec(),
                ),
                (
                    "schemas/tools.json".into(),
                    serde_json::to_vec(&tools).unwrap(),
                ),
            ]);
            chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &Limits::default())
                .expect("pack store fixture")
        };

        let v3_initial = pack_app("1.0.0", chariox_app_package::v2::APP_CONTRACT_VERSION_V2);
        let v2_old = pack_app("1.0.0", 2);
        let v3_update = pack_app("1.1.0", chariox_app_package::v2::APP_CONTRACT_VERSION_V2);
        let v3_update_sha = format!("sha256:{:x}", Sha256::digest(&v3_update));

        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Row 2350 Store Publisher",
                "key_id": publisher.key_id
            },
            "apps": [{
                "app_id": "com.example.row2350store.board",
                "display_name": "Store Board",
                "summary": "Updated board",
                "description": "Updated board",
                "category": "Productivity",
                "version": "1.1.0",
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Row 2350 Store Publisher",
                    "key_id": publisher.key_id
                },
                "min_kernel_protocol": 1000,
                "required_features": ["node_v8"],
                "runtime_engine": "node",
                "package_url": "/v1/packages/com.example.row2350store.board/1.1.0/board.chariox-app",
                "package_sha256": v3_update_sha,
                "package_bytes": v3_update.len() as u64
            }]
        });
        let catalog_bytes = serde_json::to_vec(&catalog).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let pkg_bytes = v3_update.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                server_hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with(
                    "GET /v1/packages/com.example.row2350store.board/1.1.0/board.chariox-app",
                ) {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pkg_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&pkg_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let store = runtime.durable_state_store().clone();

        // Install a compatible contract-3 release at generation 1.
        let verified_initial = verify_app(
            &v3_initial,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_initial,
                &v3_initial,
                StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Enroll {
                    publisher: publisher.clone(),
                    expected_revision: 0,
                    decision: TrustDecision {
                        decision_id: "enroll-store-2350".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: 1,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified_initial, &trust).unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: "store-board".into(),
                    candidate,
                    now_ms: 2,
                },
            )
            .unwrap()
        else {
            panic!("expected staged first install");
        };
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: "approve-store-v1".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 3,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 4,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 5,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 6,
                },
            )
            .unwrap();

        // 1. Compatible installed App: auto-update makes ZERO Store HTTP calls.
        auto_update_incompatible_apps(&config, &runtime, "alice").await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "compatible Apps must not query the Store on startup"
        );

        // 2. Replace stored archive with signed contract-2 package (post-upgrade state).
        let v2_hex = format!("{:x}", Sha256::digest(&v2_old));
        let v2_digest = format!("sha256:{v2_hex}");
        let db_path = store.path().to_path_buf();
        let releases_dir = db_path.parent().unwrap().join(format!(
            "app-releases-{:x}",
            Sha256::digest(db_path.file_name().unwrap().as_encoded_bytes())
        ));
        let entry_dir = releases_dir.join(&v2_hex);
        std::fs::create_dir_all(&entry_dir).unwrap();
        let archive_path = entry_dir.join("envelope.cxapp");
        std::fs::write(&archive_path, &v2_old).unwrap();
        std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o400)).unwrap();
        std::fs::set_permissions(&entry_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let active_json: String = conn
                .query_row(
                    "SELECT active_json FROM app_installations WHERE installation_id = 'store-board'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut active_val: serde_json::Value = serde_json::from_str(&active_json).unwrap();
            active_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
            conn.execute(
                "UPDATE app_installations SET active_json = ?1 WHERE installation_id = 'store-board'",
                [serde_json::to_string(&active_val).unwrap()],
            )
            .unwrap();
            conn.execute(
                "UPDATE app_installation_stage_trust SET package_digest = ?1 WHERE installation_id = 'store-board' AND generation = 1",
                [&v2_digest],
            )
            .unwrap();
            let update_json: String = conn
                .query_row(
                    "SELECT record_json FROM app_installation_updates WHERE installation_id = 'store-board' AND generation = 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut update_val: serde_json::Value = serde_json::from_str(&update_json).unwrap();
            update_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
            conn.execute(
                "UPDATE app_installation_updates SET record_json = ?1 WHERE installation_id = 'store-board' AND generation = 1",
                [serde_json::to_string(&update_val).unwrap()],
            )
            .unwrap();
        }
        assert!(store.active_app_needs_update("alice", "store-board"));

        // 3. auto_update_incompatible_apps fetches catalog + v1.1.0 package and starts BeginAppUpdate.
        auto_update_incompatible_apps(&config, &runtime, "alice").await;
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        let req_id = auto_update_request_id("store-board", 1, &v3_update_sha);
        let op = store.first_app_install_status("alice", &req_id).unwrap();
        assert_eq!(op.package_digest, v3_update_sha);
        assert_eq!(op.token.installation_id, "store-board");
        assert_eq!(op.token.base_generation, 1);

        // 4. Re-running auto_update_incompatible_apps is idempotent (does not re-download).
        auto_update_incompatible_apps(&config, &runtime, "alice").await;
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        let _ = std::fs::set_permissions(&entry_dir, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o600));
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row_2350_compatible_store_app_auto_updates_when_idle() {
        use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
        use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
        use chariox_app_package::v2::{
            ActionDoes, AgentActionGroup, Build, ManifestV2, RequiredFeature, RuntimeV2,
        };
        use chariox_app_package::VerifiedApp as _;
        use chariox_app_package::{Capabilities, Limits, Publisher, TrustedPublisher, Ui};
        use std::collections::BTreeMap;
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[98u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.row2350auto".into(),
            key_id: "store-k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pack_app = |version: &str| -> Vec<u8> {
            let manifest = ManifestV2 {
                schema: "chariox.app.v2".into(),
                app_id: "com.example.row2350auto.notes".into(),
                version: version.into(),
                display_name: Some("Auto Notes".into()),
                icon: None,
                publisher: Publisher {
                    id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    name: "Row 2350 Auto Publisher".into(),
                },
                app_contract_version: chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
                resource_policy: "chariox.app.resources.v1".into(),
                world: None,
                broker_contract: Some("1.1.0".into()),
                required_features: vec![RequiredFeature::NodeV8],
                runtime: RuntimeV2::Node {
                    entry: "runtime/index.mjs".into(),
                },
                build: Build {
                    language: "javascript".into(),
                    toolchain: "node-lts@24".into(),
                    sdk_version: "0.1.0".into(),
                },
                ui: Some(Ui {
                    entry: "ui/index.html".into(),
                    agent_panel: None,
                    links: Default::default(),
                    window_mode: Default::default(),
                }),
                tools: Some("schemas/tools.json".into()),
                events: None,
                actions: None,
                ui_actions: None,
                agent_actions: vec![AgentActionGroup {
                    id: "all".into(),
                    name: "Use Notes".into(),
                    does: ActionDoes::Read,
                    labels: Default::default(),
                    per: Vec::new(),
                    actions: vec!["ping".into()],
                }],
                capabilities: Capabilities::default(),
                migrations: None,
                idempotent_tools: vec!["ping".into()],
            };
            let tools = serde_json::json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
                }]
            });
            let files = BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export default { register(r) { r.tool('ping'); }, async callTool() { return '{\"ok\":true}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
                ),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><main>Auto Notes</main>".to_vec(),
                ),
                (
                    "schemas/tools.json".into(),
                    serde_json::to_vec(&tools).unwrap(),
                ),
            ]);
            chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &Limits::default())
                .expect("pack auto-update fixture")
        };

        let v1_pkg = pack_app("1.0.0");
        let v2_pkg = pack_app("1.1.0");
        let v2_sha = format!("sha256:{:x}", Sha256::digest(&v2_pkg));
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Row 2350 Auto Publisher",
                "key_id": publisher.key_id
            },
            "apps": [{
                "app_id": "com.example.row2350auto.notes",
                "display_name": "Auto Notes",
                "summary": "Updated notes",
                "description": "Updated notes",
                "category": "Productivity",
                "version": "1.1.0",
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Row 2350 Auto Publisher",
                    "key_id": publisher.key_id
                },
                "min_kernel_protocol": 1000,
                "required_features": ["node_v8"],
                "runtime_engine": "node",
                "package_url": "/v1/packages/com.example.row2350auto.notes/1.1.0/notes.chariox-app",
                "package_sha256": v2_sha,
                "package_bytes": v2_pkg.len() as u64
            }]
        });
        let catalog_bytes = serde_json::to_vec(&catalog).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let pkg_bytes = v2_pkg.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                server_hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with(
                    "GET /v1/packages/com.example.row2350auto.notes/1.1.0/notes.chariox-app",
                ) {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pkg_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&pkg_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let store = runtime.durable_state_store().clone();
        let verified_v1 = chariox_app_package::verify_app(
            &v1_pkg,
            &chariox_app_package::VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_v1,
                &v1_pkg,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        store
            .mutate_app_publisher(
                "alice",
                crate::durable_state::app_publishers::AppPublisherMutation::Enroll {
                    publisher: publisher.clone(),
                    expected_revision: 0,
                    decision: chariox_app_runtime::publisher_trust::TrustDecision {
                        decision_id: "enroll-auto-2350".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: 1,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = chariox_app_runtime::installation::VerifiedInstallCandidate::from_verified(
            &verified_v1,
            &trust,
        )
        .unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: "auto-notes".into(),
                    candidate,
                    now_ms: 2,
                },
            )
            .unwrap()
        else {
            panic!("expected staged first install");
        };
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                        approval: chariox_app_runtime::installation::CapabilityApproval {
                            decision_id: "approve-auto-v1".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 3,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 4,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 5,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 6,
                },
            )
            .unwrap();
        // Record that v1.0.0 came from the Store (`AcquisitionSource::Library`).
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let input_json = serde_json::to_string(
                &crate::durable_state::app_installation_operations::InstallInput {
                    source: AcquisitionSource::Library,
                    expected_upload_digest: None,
                    session_id: "store-session".into(),
                    upload_handle: "u-v1".into(),
                    update: None,
                    deployment: None,
                    owner_turn_consent: None,
                },
            )
            .unwrap();
            conn.execute(
                "INSERT INTO app_installation_operations
                 (owner_id, request_id, installation_id, package_digest, phase, created_ms, updated_ms, base_generation, generation, input_json)
                 VALUES ('alice', 'store-v1-init', 'auto-notes', ?1, 'committed', 1, 6, 0, 1, ?2)",
                rusqlite::params![verified_v1.package_digest(), input_json],
            )
            .unwrap();
        }

        auto_update_store_apps(&config, &runtime, "alice", true).await;
        let fetched_hits = hits.load(Ordering::SeqCst);
        for _ in fetched_hits..3 {
            let _ = std::net::TcpStream::connect(addr);
        }
        let _ = server.join();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
        assert_eq!(
            fetched_hits, 3,
            "compatible Store App v1.0.0 with newer v1.1.0 must auto-update when idle"
        );
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    fn row2350_install_release(
        store: &DurableKernelStateStore,
        owner: &str,
        installation_id: &str,
        pkg: &[u8],
        publisher: &TrustedPublisher,
        source: Option<AcquisitionSource>,
        request_id: &str,
    ) {
        use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
        use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
        use chariox_app_package::VerifiedApp as _;
        let verified = chariox_app_package::verify_app(
            pkg,
            &chariox_app_package::VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified,
                pkg,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 4 * 1024 * 1024,
                    reserved_bytes: 4 * 1024 * 1024,
                    host_reserve_bytes: 4 * 1024 * 1024,
                },
            )
            .unwrap();
        if store
            .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
            .is_err()
        {
            for rev in 0..=8u64 {
                if store
                    .mutate_app_publisher(
                        owner,
                        crate::durable_state::app_publishers::AppPublisherMutation::Enroll {
                            publisher: publisher.clone(),
                            expected_revision: rev,
                            decision: chariox_app_runtime::publisher_trust::TrustDecision {
                                decision_id: format!("enroll-{installation_id}-{rev}"),
                                authority_ref: "kernel-test".into(),
                            },
                            now_ms: 1,
                        },
                    )
                    .is_ok()
                {
                    break;
                }
            }
        }
        let trust = store
            .trusted_app_publisher(owner, &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = chariox_app_runtime::installation::VerifiedInstallCandidate::from_verified(
            &verified, &trust,
        )
        .unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                owner,
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: installation_id.into(),
                    candidate,
                    now_ms: 2,
                },
            )
            .unwrap()
        else {
            panic!("expected staged first install");
        };
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                        approval: chariox_app_runtime::installation::CapabilityApproval {
                            decision_id: format!("approve-{installation_id}"),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 3,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 4,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                owner,
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 5,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                owner,
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 6,
                },
            )
            .unwrap();
        if let Some(src) = source {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let input_json = serde_json::to_string(
                &crate::durable_state::app_installation_operations::InstallInput {
                    source: src,
                    expected_upload_digest: None,
                    session_id: "test-session".into(),
                    upload_handle: format!("u-{installation_id}"),
                    update: None,
                    deployment: None,
                    owner_turn_consent: None,
                },
            )
            .unwrap();
            conn.execute(
                "INSERT INTO app_installation_operations
                 (owner_id, request_id, installation_id, package_digest, phase, created_ms, updated_ms, base_generation, generation, input_json)
                 VALUES (?1, ?2, ?3, ?4, 'committed', 1, 6, 0, 1, ?5)",
                rusqlite::params![
                    owner,
                    request_id,
                    installation_id,
                    verified.package_digest(),
                    input_json
                ],
            )
            .unwrap();
        }
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_auto_update_defers_while_in_use_and_updates_on_last_close_or_ceiling() {
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[101u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.inuse".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "InUse Publisher"
        });
        let v1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            101,
            "com.example.inuse.app",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let v2_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            101,
            "com.example.inuse.app",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let v3_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            101,
            "com.example.inuse.app",
            "1.2.0",
            pub_json,
            serde_json::json!({}),
        );
        let v2_sha = format!("sha256:{:x}", Sha256::digest(&v2_pkg));
        let v3_sha = format!("sha256:{:x}", Sha256::digest(&v3_pkg));
        let pkg_downloads = Arc::new(AtomicUsize::new(0));
        let pkg_downloads_srv = Arc::clone(&pkg_downloads);
        let now_ms = crate::session::unix_epoch_ms();
        let make_catalog = |version: &str, sha: &str, len: usize| {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schema": STORE_CATALOG_SCHEMA,
                "generated_at_ms": now_ms.saturating_sub(1_000),
                "expires_at_ms": now_ms.saturating_add(3_600_000),
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "InUse Publisher",
                    "key_id": publisher.key_id
                },
                "apps": [{
                    "app_id": "com.example.inuse.app",
                    "display_name": "InUse App",
                    "summary": format!("v{version}"),
                    "description": format!("v{version}"),
                    "category": "Productivity",
                    "version": version,
                    "publisher": {
                        "id": publisher.publisher_id,
                        "name": "InUse Publisher",
                        "key_id": publisher.key_id
                    },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": format!("/v1/packages/com.example.inuse.app/{version}/app.chariox-app"),
                    "package_sha256": sha,
                    "package_bytes": len as u64
                }]
            }))
            .unwrap();
            let sig =
                base64::engine::general_purpose::STANDARD.encode(signing.sign(&bytes).to_bytes());
            (bytes, sig)
        };
        let (v2_catalog, v2_sig) = make_catalog("1.1.0", &v2_sha, v2_pkg.len());
        let (v3_catalog, v3_sig) = make_catalog("1.2.0", &v3_sha, v3_pkg.len());
        let serve_v3 = Arc::new(AtomicBool::new(false));
        let serve_v3_srv = Arc::clone(&serve_v3);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let v2_bytes = v2_pkg.clone();
        let v3_bytes = v3_pkg.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                let use_v3 = serve_v3_srv.load(Ordering::Acquire);
                if line.starts_with("GET /v1/catalog.json") {
                    let body = if use_v3 { &v3_catalog } else { &v2_catalog };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let sig = if use_v3 { &v3_sig } else { &v2_sig };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    pkg_downloads_srv.fetch_add(1, Ordering::SeqCst);
                    let body = if line.contains("/1.2.0/") {
                        &v3_bytes
                    } else {
                        &v2_bytes
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        row2350_install_release(
            runtime.durable_state_store(),
            &owner,
            "inuse-app",
            &v1_pkg,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-inuse-init",
        );

        // 1. Open views on TWO clients (e.g. desktop + phone): auto-update MUST defer.
        let (desk_view, _) = runtime
            .open_user_app_view(&owner, "inuse-app", None)
            .await
            .unwrap()
            .unwrap();
        let (phone_view, _) = runtime
            .open_user_app_view(&owner, "inuse-app", None)
            .await
            .unwrap()
            .unwrap();
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            0,
            "in-use App with open views must defer package download"
        );
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "inuse-app"));

        // 2. Closing only the desktop view leaves phone view open -> still deferred.
        runtime.close_user_app_view(&owner, &desk_view.view_id);
        apply_deferred_store_updates(&runtime, &owner, Some("inuse-app")).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            0,
            "App still open on second client must remain deferred"
        );

        // 3. Always-in-use ceiling: backdate past 24h while a due scheduled event is waiting ->
        //    actively busy App STILL defers even past ceiling!
        let scheduled = runtime
            .app_control()
            .init_scheduled_events_with_limits(
                chariox_app_runtime::scheduled_events::ScheduleLimits {
                    min_interval_ms: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        scheduled
            .upsert_schedule(
                chariox_app_runtime::scheduled_events::UpsertScheduleRequest {
                    owner_id: owner.clone(),
                    installation_id: "inuse-app".into(),
                    schedule_id: "due-job".into(),
                    event_name: "app.tick".into(),
                    spec: chariox_app_runtime::scheduled_events::ScheduleSpec::Interval {
                        interval_ms: 1,
                    },
                    enabled: true,
                    attestation_ref: None,
                },
                1,
            )
            .unwrap();
        runtime
            .app_control()
            .deferred_store_updates()
            .set_max_defer_for_test(Duration::ZERO);
        apply_deferred_store_updates(&runtime, &owner, Some("inuse-app")).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            0,
            "App with due waiting schedule must stay deferred even past always-in-use ceiling"
        );

        // 4. Remove waiting schedule while phone view stays open and past always-in-use ceiling:
        //    wait for any background warm-up start from open_user_app_view to finish, then verify
        //    always-in-use ceiling triggers handoff once quiescent.
        let warmup_deadline = Instant::now() + Duration::from_secs(10);
        while runtime
            .app_control()
            .lifecycle()
            .has_in_flight_operation(&owner, "inuse-app")
            && Instant::now() < warmup_deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        scheduled
            .remove_schedule(&owner, "inuse-app", "due-job")
            .unwrap();
        apply_deferred_store_updates(&runtime, &owner, Some("inuse-app")).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            1,
            "quiescent App past always-in-use ceiling must trigger draft-preserving handoff update"
        );

        // 5. Fresh check for v1.2.0 while phone view is still open (< 24h) defers again, then
        //    closing the last view wakes the pump and applies the deferred update automatically.
        serve_v3.store(true, Ordering::Release);
        runtime
            .app_control()
            .deferred_store_updates()
            .set_max_defer_for_test(Duration::from_secs(24 * 60 * 60));
        clear_catalog_cache_for_test();
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            1,
            "fresh check while view is open (< 24h) must defer"
        );
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "inuse-app"));
        runtime.close_user_app_view(&owner, &phone_view.view_id);
        let deadline = Instant::now() + Duration::from_secs(10);
        while pkg_downloads.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            2,
            "closing the last open view must trigger the deferred Store update"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_auto_update_skips_file_installed_dev_wrong_publisher_revoked_and_downgrade() {
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[102u8; 32]);
        let other_signing = SigningKey::from_bytes(&[103u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.guard".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let other_publisher = TrustedPublisher {
            publisher_id: "com.example.other".into(),
            key_id: "k2".into(),
            public_key: other_signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = |p: &TrustedPublisher| serde_json::json!({ "id": p.publisher_id, "keyId": p.key_id, "name": "Pub" });

        let file_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.fileapp",
            "1.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let file_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.fileapp",
            "2.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let downgrade_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.downgrade",
            "2.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let downgrade_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.downgrade",
            "1.9.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let wrong_pub_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            103,
            "com.example.guard.wrongpub",
            "1.0.0",
            pub_json(&other_publisher),
            serde_json::json!({}),
        );
        let wrong_pub_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.wrongpub",
            "2.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let revoked_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.revokedapp",
            "1.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );
        let revoked_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            102,
            "com.example.guard.revokedapp",
            "2.0.0",
            pub_json(&publisher),
            serde_json::json!({}),
        );

        let pkg_downloads = Arc::new(AtomicUsize::new(0));
        let pkg_downloads_srv = Arc::clone(&pkg_downloads);
        let now_ms = crate::session::unix_epoch_ms();
        let entry_json = |app_id: &str, version: &str, pkg: &[u8]| {
            serde_json::json!({
                "app_id": app_id,
                "display_name": app_id,
                "summary": version,
                "description": version,
                "category": "Productivity",
                "version": version,
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Pub",
                    "key_id": publisher.key_id
                },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "wasm",
                "package_url": format!("/v1/packages/{app_id}/{version}/app.chariox-app"),
                "package_sha256": format!("sha256:{:x}", Sha256::digest(pkg)),
                "package_bytes": pkg.len() as u64
            })
        };
        let catalog_bytes = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Pub",
                "key_id": publisher.key_id
            },
            "apps": [
                entry_json("com.example.guard.fileapp", "2.0.0", &file_v2),
                entry_json("com.example.guard.downgrade", "1.9.0", &downgrade_v1),
                entry_json("com.example.guard.wrongpub", "2.0.0", &wrong_pub_v2),
                entry_json("com.example.guard.revokedapp", "2.0.0", &revoked_v2),
            ]
        }))
        .unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    pkg_downloads_srv.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let store = runtime.durable_state_store();

        // File-installed (`LocalFile`) — even with a caller-chosen `builtin-` request_id — plus
        // downgrade target and different-publisher Store App must all be skipped.
        row2350_install_release(
            store,
            "alice",
            "file-app",
            &file_v1,
            &publisher,
            Some(AcquisitionSource::LocalFile),
            "builtin-local-file-init",
        );
        assert_eq!(
            store.latest_committed_app_install_source("alice", "file-app"),
            Some(AcquisitionSource::LocalFile),
            "a caller-chosen builtin- request_id must never override an explicit LocalFile source"
        );
        row2350_install_release(
            store,
            "alice",
            "downgrade-app",
            &downgrade_v2,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-downgrade-init",
        );
        row2350_install_release(
            store,
            "alice",
            "wrongpub-app",
            &wrong_pub_v1,
            &other_publisher,
            Some(AcquisitionSource::Library),
            "store-wrongpub-init",
        );

        auto_update_store_apps(&config, &runtime, "alice", true).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            0,
            "file-installed, downgrade, and wrong-publisher Apps must never download updates"
        );

        // Now install a valid Library App whose publisher key is then REVOKED -> must also skip.
        row2350_install_release(
            store,
            "alice",
            "revoked-app",
            &revoked_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-revoked-init",
        );
        for rev in 0..=8u64 {
            if store
                .mutate_app_publisher(
                    "alice",
                    crate::durable_state::app_publishers::AppPublisherMutation::Revoke {
                        publisher_id: publisher.publisher_id.clone(),
                        key_id: publisher.key_id.clone(),
                        expected_revision: rev,
                        decision: chariox_app_runtime::publisher_trust::TrustDecision {
                            decision_id: format!("revoke-{rev}"),
                            authority_ref: "kernel-test".into(),
                        },
                        now_ms: 10,
                    },
                )
                .is_ok()
            {
                break;
            }
        }
        auto_update_store_apps(&config, &runtime, "alice", true).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            0,
            "App whose publisher key was revoked must never download updates"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_auto_update_is_quiet_sequential_and_backs_off_after_failure() {
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[104u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.seq".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Seq Publisher"
        });
        let alpha_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            104,
            "com.example.seq.alpha",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let beta_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            104,
            "com.example.seq.beta",
            "1.0.0",
            pub_json,
            serde_json::json!({}),
        );
        let bad_sha = format!("sha256:{}", "a".repeat(64));

        let catalog_hits = Arc::new(AtomicUsize::new(0));
        let pkg_hits = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));

        let now_ms = crate::session::unix_epoch_ms();
        let catalog_bytes = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Seq Publisher",
                "key_id": publisher.key_id
            },
            "apps": [
                {
                    "app_id": "com.example.seq.alpha",
                    "display_name": "Alpha",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Seq Publisher", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.seq.alpha/1.1.0/alpha.chariox-app",
                    "package_sha256": bad_sha,
                    "package_bytes": 16
                },
                {
                    "app_id": "com.example.seq.beta",
                    "display_name": "Beta",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Seq Publisher", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.seq.beta/1.1.0/beta.chariox-app",
                    "package_sha256": bad_sha,
                    "package_bytes": 16
                }
            ]
        }))
        .unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let cat_srv = Arc::clone(&catalog_hits);
        let pkg_srv = Arc::clone(&pkg_hits);
        let inf_srv = Arc::clone(&in_flight);
        let max_srv = Arc::clone(&max_in_flight);
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    cat_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    let cur = inf_srv.fetch_add(1, Ordering::SeqCst) + 1;
                    max_srv.fetch_max(cur, Ordering::SeqCst);
                    pkg_srv.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(25));
                    let body = b"corrupted-16byte";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                    inf_srv.fetch_sub(1, Ordering::SeqCst);
                }
            }
        });

        let tmp = crate::test_support::TestTempDir::new("chariox-r2350-seq");
        let mut config = DaemonConfig::for_tests().with_session_history_root(tmp.path().join("h"));
        config.user_config.state.path =
            Some(tmp.path().join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(tmp.path().join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(tmp.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path = Some(
            tmp.path()
                .join("artifact-index.sqlite")
                .display()
                .to_string(),
        );
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let mut session = crate::session::RuntimeSession::new(
            "r2350-seq-session",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.add_member("alice", None, crate::session::CollaborationLevel::Full);
        let session_id = session.id().to_owned();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-r2350-seq",
            session_id,
            Some("agent-r2350-seq".into()),
            "opencode".to_string(),
        );
        run.set_runtime_mcp_auth_token(Some("tok-r2350-seq".into()));
        let runtime = build_store_tool_test_runtime(&config, session, run);
        let (_, owner) = runtime
            .store_tool_caller("tok-r2350-seq")
            .expect("store tool caller resolves owner");
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "alpha",
            &alpha_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-alpha-init",
        );
        row2350_install_release(
            store,
            &owner,
            "beta",
            &beta_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-beta-init",
        );

        // 1. First automatic check downloads both Apps strictly sequentially (max_in_flight == 1).
        auto_update_store_apps(&config, &runtime, &owner, false).await;
        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(pkg_hits.load(Ordering::SeqCst), 2);
        assert_eq!(catalog_hits.load(Ordering::SeqCst), 1);

        // 2. Immediate second non-forced check is quiet (1h cooldown -> 0 extra catalog/package hits),
        //    and deferred pass does NOT retry failed Apps.
        auto_update_store_apps(&config, &runtime, &owner, false).await;
        apply_deferred_store_updates(&runtime, &owner, None).await;
        assert_eq!(catalog_hits.load(Ordering::SeqCst), 1);
        assert_eq!(pkg_hits.load(Ordering::SeqCst), 2);

        // 3. Condition 6: agent can read active v1.0.0 via `chariox.store.get` and retained
        //    failure via `chariox.store.progress`.
        let get_res = dispatch_store_tool(
            &runtime,
            "tok-r2350-seq",
            "chariox.store.get",
            serde_json::json!({ "app_id": "com.example.seq.alpha" }),
        )
        .await
        .unwrap();
        assert_eq!(
            get_res.payload["Store"]["result"]["app"]["installed_version"],
            serde_json::json!("1.0.0")
        );
        let prog_res = dispatch_store_tool(
            &runtime,
            "tok-r2350-seq",
            "chariox.store.progress",
            serde_json::json!({}),
        )
        .await
        .unwrap();
        let installs = prog_res.payload["Store"]["result"]["installs"]
            .as_array()
            .expect("installs array");
        let alpha_failed = installs
            .iter()
            .find(|item| item["app_id"] == "com.example.seq.alpha")
            .expect("retained failed alpha auto-update");
        assert_eq!(alpha_failed["step"], "failed");
        assert_eq!(alpha_failed["failure"], "store_digest_mismatch");

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[test]
    fn row_2350_rights_new_spends_lands_on_ask_and_agents_remain_ungranted() {
        use crate::durable_state::app_agent_rules::{AgentRuleCommand, AgentSwitch};
        use chariox_app_package::v2::{ActionDoes, ActionLabel, AgentActionGroup};
        use std::collections::BTreeSet;

        let tmp = crate::test_support::TestTempDir::new("chariox-r2350-rights");
        let store = DurableKernelStateStore::open_owned(tmp.path().join("kernel.sqlite")).unwrap();
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.execute_batch(
                "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
                 VALUES('rights-app','com.example.rights','alice',1,1,'{}')",
            )
            .unwrap();
        }
        let v1_groups = vec![
            AgentActionGroup {
                id: "all".into(),
                name: "Use App".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::new(),
                per: Vec::new(),
                actions: vec!["do_work".into()],
            },
            AgentActionGroup {
                id: "pay".into(),
                name: "Pay".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_invoice".into()],
            },
            AgentActionGroup {
                id: "pay_unchanged".into(),
                name: "Pay unchanged".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_bill".into()],
            },
            AgentActionGroup {
                id: "pay_off".into(),
                name: "Pay off".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_other".into()],
            },
            AgentActionGroup {
                id: "mail".into(),
                name: "Send mail".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::ReachesPeople]),
                per: Vec::new(),
                actions: vec!["send_mail".into()],
            },
        ];
        let before = store
            .app_agent_rules("alice", "rights-app", &v1_groups)
            .unwrap();
        assert_eq!(before.switch(&v1_groups[0]), AgentSwitch::Allow);
        assert_eq!(before.switch(&v1_groups[1]), AgentSwitch::Ask);
        for (group, value) in [
            ("all", AgentSwitch::Allow),
            ("pay", AgentSwitch::Allow),
            ("pay_unchanged", AgentSwitch::Allow),
            ("pay_off", AgentSwitch::Off),
            ("mail", AgentSwitch::Ask),
        ] {
            store
                .app_agent_rule_command(
                    "alice",
                    "rights-app",
                    AgentRuleCommand::SetSwitch {
                        group: group.into(),
                        value,
                    },
                )
                .unwrap();
        }
        store
            .app_agent_rule_command(
                "alice",
                "rights-app",
                AgentRuleCommand::AddException(
                    crate::durable_state::app_agent_rules::AgentException {
                        id: "ex-mail".into(),
                        group: "mail".into(),
                        agent_id: "agent-1".into(),
                        scope: Default::default(),
                        created_at_ms: 1,
                        uses: 0,
                        last_used_ms: None,
                    },
                ),
            )
            .unwrap();

        // Update:
        // 1. adds `ActionLabel::Spends` to existing Allow group `"all"`,
        // 2. adds a distinct payment action `"charge_card"` to explicitly Allowed Spends group `"pay"`,
        // 3. adds a new action to Ask non-payment group `"mail"` (must keep Ask & drop its exception),
        // 4. introduces a brand-new payment group `"wire"` with `ActionLabel::Spends`.
        let v2_groups = vec![
            AgentActionGroup {
                id: "all".into(),
                name: "Use App".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["do_work".into()],
            },
            AgentActionGroup {
                id: "pay".into(),
                name: "Pay".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_invoice".into(), "charge_card".into()],
            },
            AgentActionGroup {
                id: "pay_unchanged".into(),
                name: "Pay unchanged".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_bill".into()],
            },
            AgentActionGroup {
                id: "pay_off".into(),
                name: "Pay off".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["pay_other".into(), "charge_other".into()],
            },
            AgentActionGroup {
                id: "mail".into(),
                name: "Send mail".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::ReachesPeople]),
                per: Vec::new(),
                actions: vec!["send_mail".into(), "broadcast_mail".into()],
            },
            AgentActionGroup {
                id: "wire".into(),
                name: "Wire".into(),
                does: ActionDoes::Change,
                labels: BTreeSet::from([ActionLabel::Spends]),
                per: Vec::new(),
                actions: vec!["wire_funds".into()],
            },
        ];
        let after = store
            .app_agent_rules("alice", "rights-app", &v2_groups)
            .unwrap();
        assert_eq!(
            after.switch(&v2_groups[0]),
            AgentSwitch::Ask,
            "existing Allow group gaining Spends must tighten to Ask on update"
        );
        assert_eq!(
            after.switch(&v2_groups[1]),
            AgentSwitch::Ask,
            "explicitly Allowed Spends group gaining a distinct payment action must tighten back to Ask"
        );
        assert_eq!(
            after.switch(&v2_groups[2]),
            AgentSwitch::Allow,
            "explicitly Allowed Spends group without any new action must stay Allow"
        );
        assert_eq!(
            after.switch(&v2_groups[3]),
            AgentSwitch::Off,
            "Off Spends group gaining a new payment action must stay Off"
        );
        assert_eq!(
            after.switch(&v2_groups[4]),
            AgentSwitch::Ask,
            "non-payment Ask group gaining a new action must stay Ask"
        );
        assert!(
            after.exceptions.is_empty(),
            "exception on grown non-payment group must be dropped on update"
        );
        assert_eq!(
            after.switch(&v2_groups[5]),
            AgentSwitch::Ask,
            "new Spends group must start on Ask on update"
        );
        assert!(
            store
                .app_agent_permissions("alice", "rights-app")
                .unwrap()
                .is_empty(),
            "update must never auto-grant any agent permission"
        );
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_deferred_candidate_revalidates_generation_and_source_and_discards_stale() {
        use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
        use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[106u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.reval".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({ "id": publisher.publisher_id, "keyId": publisher.key_id, "name": "Pub" });

        let v1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            106,
            "com.example.reval.app",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let local_v1_1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            106,
            "com.example.reval.app",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let store_v1_2_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            106,
            "com.example.reval.app",
            "1.2.0",
            pub_json,
            serde_json::json!({}),
        );
        let v1_2_sha = format!("sha256:{:x}", Sha256::digest(&store_v1_2_pkg));
        let now_ms = crate::session::unix_epoch_ms();
        let catalog_bytes = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
            "apps": [{
                "app_id": "com.example.reval.app",
                "display_name": "Reval App",
                "summary": "revalidation test",
                "description": "revalidation test",
                "category": "Productivity",
                "version": "1.2.0",
                "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "wasm",
                "package_url": "/v1/packages/com.example.reval.app/1.2.0/app.chariox-app",
                "package_sha256": v1_2_sha,
                "package_bytes": store_v1_2_pkg.len() as u64
            }]
        }))
        .unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pkg_downloads = Arc::new(AtomicUsize::new(0));
        let pkg_downloads_srv = Arc::clone(&pkg_downloads);
        let pkg_bytes = store_v1_2_pkg.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    pkg_downloads_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pkg_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&pkg_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "reval-app",
            &v1_pkg,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-reval-init",
        );

        // Open view -> v1.2.0 candidate is deferred while remembering generation 1.
        let (view, _) = runtime
            .open_user_app_view(&owner, "reval-app", None)
            .await
            .unwrap()
            .unwrap();
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "reval-app"));

        // While deferred, the owner replaces the same installation from a local file (generation 2,
        // same publisher, still lower version 1.1.0 < 1.2.0).
        let verified_local = chariox_app_package::verify_app(
            &local_v1_1_pkg,
            &chariox_app_package::VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        chariox_app_runtime::release_store::ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_local,
                &local_v1_1_pkg,
                chariox_app_runtime::release_store::StageBudget {
                    max_stage_bytes: 4 * 1024 * 1024,
                    reserved_bytes: 4 * 1024 * 1024,
                    host_reserve_bytes: 4 * 1024 * 1024,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher(&owner, &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = chariox_app_runtime::installation::VerifiedInstallCandidate::from_verified(
            &verified_local,
            &trust,
        )
        .unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                &owner,
                AppVerifiedInstallationMutation::Stage {
                    installation_id: "reval-app".into(),
                    expected_generation: 1,
                    candidate,
                    now_ms: 20,
                },
            )
            .unwrap()
        else {
            panic!("expected staged local-file update");
        };
        store
            .mutate_app_installation(
                &owner,
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: chariox_app_runtime::installation::CapabilityDecision::Approved {
                        approval: chariox_app_runtime::installation::CapabilityApproval {
                            decision_id: "approve-local-file-v1-1".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 21,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                &owner,
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 22,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                &owner,
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 23,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                &owner,
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 24,
                },
            )
            .unwrap();
        {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            let input_json = serde_json::to_string(
                &crate::durable_state::app_installation_operations::InstallInput {
                    source: AcquisitionSource::LocalFile,
                    expected_upload_digest: None,
                    session_id: "test-session".into(),
                    upload_handle: "u-local-v1-1".into(),
                    update: None,
                    deployment: None,
                    owner_turn_consent: None,
                },
            )
            .unwrap();
            conn.execute(
                "INSERT INTO app_installation_operations
                 (owner_id, request_id, installation_id, package_digest, phase, created_ms, updated_ms, base_generation, generation, input_json)
                 VALUES (?1, ?2, ?3, ?4, 'committed', 20, 24, 1, 2, ?5)",
                rusqlite::params![
                    &owner,
                    "local-file-v1-1",
                    "reval-app",
                    format!("sha256:{:x}", Sha256::digest(&local_v1_1_pkg)),
                    input_json,
                ],
            )
            .unwrap();
        }

        // Closing the view runs apply_deferred_store_updates: stale generation + LocalFile source
        // must discard the deferred candidate without downloading or overwriting v1.1.0.
        runtime.close_user_app_view(&owner, &view.view_id);
        apply_deferred_store_updates(&runtime, &owner, Some("reval-app")).await;
        assert!(
            !runtime
                .app_control()
                .deferred_store_updates()
                .has_pending(&owner, "reval-app"),
            "stale deferred candidate must be discarded"
        );
        assert_eq!(pkg_downloads.load(Ordering::SeqCst), 0);
        let inst = store.get_app_installation(&owner, "reval-app").unwrap();
        assert_eq!(inst.generation, 2);
        assert_eq!(inst.active.unwrap().release.version, "1.1.0");

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_held_download_defers_when_person_opens_app_before_begin_update() {
        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[107u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.held".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({ "id": publisher.publisher_id, "keyId": publisher.key_id, "name": "Pub" });

        let v1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.held.app",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let v2_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.held.app",
            "1.1.0",
            pub_json,
            serde_json::json!({}),
        );
        let v2_sha = format!("sha256:{:x}", Sha256::digest(&v2_pkg));
        let now_ms = crate::session::unix_epoch_ms();
        let catalog_bytes = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
            "apps": [{
                "app_id": "com.example.held.app",
                "display_name": "Held App",
                "summary": "held download test",
                "description": "held download test",
                "category": "Productivity",
                "version": "1.1.0",
                "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "wasm",
                "package_url": "/v1/packages/com.example.held.app/1.1.0/app.chariox-app",
                "package_sha256": v2_sha,
                "package_bytes": v2_pkg.len() as u64
            }]
        }))
        .unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());

        let (dl_started_tx, dl_started_rx) = std::sync::mpsc::channel::<()>();
        let (dl_release_tx, dl_release_rx) = std::sync::mpsc::channel::<()>();
        let dl_started_tx = Arc::new(Mutex::new(Some(dl_started_tx)));
        let dl_release_rx = Arc::new(Mutex::new(Some(dl_release_rx)));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pkg_downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pkg_downloads_srv = Arc::clone(&pkg_downloads);
        let pkg_bytes = v2_pkg.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    pkg_downloads_srv.fetch_add(1, Ordering::SeqCst);
                    if let Some(tx) = dl_started_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = dl_release_rx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(Duration::from_secs(10));
                    }
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pkg_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&pkg_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "held-app",
            &v1_pkg,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-held-init",
        );

        let task_cfg = config.clone();
        let task_rt = runtime.clone();
        let task_owner = owner.clone();
        let handle = tokio::spawn(async move {
            auto_update_store_apps(&task_cfg, &task_rt, &task_owner, true).await;
        });

        // Wait until download has begun (while App was idle), then open the App before BeginAppUpdate!
        dl_started_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("package download must start");
        let (view, _) = runtime
            .open_user_app_view(&owner, "held-app", None)
            .await
            .unwrap()
            .unwrap();
        let _ = dl_release_tx.send(());
        handle.await.unwrap();

        // Update must have deferred right before BeginAppUpdate without failing, starting an
        // install operation, or touching v1.0.0.
        let count_auto_ops = || -> i64 {
            let conn = rusqlite::Connection::open(store.path()).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM app_installation_operations
                 WHERE owner_id = ?1 AND installation_id = 'held-app' AND request_id LIKE 'store-auto-update-%'",
                rusqlite::params![&owner],
                |r| r.get(0),
            )
            .unwrap()
        };
        let inst = store.get_app_installation(&owner, "held-app").unwrap();
        assert_eq!(inst.generation, 1);
        assert_eq!(inst.active.unwrap().release.version, "1.0.0");
        assert_eq!(pkg_downloads.load(Ordering::SeqCst), 1);
        assert_eq!(
            count_auto_ops(),
            0,
            "AutoUpdateBeginGate must block BeginAppUpdate when the person opens the App during download"
        );
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "held-app"));
        let installs = runtime.app_control().store_installs().read(store, &owner);
        assert!(
            installs.is_empty(),
            "mid-flight deferral must discard transient progress without recording a failure: {installs:?}"
        );

        // Once the person closes the view, the deferred update proceeds through BeginAppUpdate.
        runtime.close_user_app_view(&owner, &view.view_id);
        apply_deferred_store_updates(&runtime, &owner, Some("held-app")).await;
        assert_eq!(pkg_downloads.load(Ordering::SeqCst), 2);
        assert_eq!(
            count_auto_ops(),
            1,
            "closing the view must let the deferred update execute BeginAppUpdate"
        );
        assert!(!runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "held-app"));

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_nonterminal_operation_stays_retained_and_gates_subsequent_updates() {
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[108u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.nonterm".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({ "id": publisher.publisher_id, "keyId": publisher.key_id, "name": "Pub" });

        let v1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            108,
            "com.example.nonterm.app",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let v2_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            108,
            "com.example.nonterm.app",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let v3_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            108,
            "com.example.nonterm.app",
            "1.2.0",
            pub_json,
            serde_json::json!({}),
        );
        let v2_sha = format!("sha256:{:x}", Sha256::digest(&v2_pkg));
        let v3_sha = format!("sha256:{:x}", Sha256::digest(&v3_pkg));
        let now_ms = crate::session::unix_epoch_ms();
        let make_catalog = |version: &str, sha: &str, len: usize| {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schema": STORE_CATALOG_SCHEMA,
                "generated_at_ms": now_ms.saturating_sub(1_000),
                "expires_at_ms": now_ms.saturating_add(3_600_000),
                "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
                "apps": [{
                    "app_id": "com.example.nonterm.app",
                    "display_name": "NonTerm App",
                    "summary": format!("v{version}"),
                    "description": format!("v{version}"),
                    "category": "Productivity",
                    "version": version,
                    "publisher": { "id": publisher.publisher_id, "name": "Pub", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": format!("/v1/packages/com.example.nonterm.app/{version}/app.chariox-app"),
                    "package_sha256": sha,
                    "package_bytes": len as u64
                }]
            }))
            .unwrap();
            let sig =
                base64::engine::general_purpose::STANDARD.encode(signing.sign(&bytes).to_bytes());
            (bytes, sig)
        };
        let (v2_catalog, v2_sig) = make_catalog("1.1.0", &v2_sha, v2_pkg.len());
        let (v3_catalog, v3_sig) = make_catalog("1.2.0", &v3_sha, v3_pkg.len());
        let serve_v3 = Arc::new(AtomicBool::new(false));
        let serve_v3_srv = Arc::clone(&serve_v3);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pkg_downloads = Arc::new(AtomicUsize::new(0));
        let pkg_downloads_srv = Arc::clone(&pkg_downloads);
        let v2_bytes = v2_pkg.clone();
        let v3_bytes = v3_pkg.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                let use_v3 = serve_v3_srv.load(Ordering::Acquire);
                if line.starts_with("GET /v1/catalog.json") {
                    let body = if use_v3 { &v3_catalog } else { &v2_catalog };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let sig = if use_v3 { &v3_sig } else { &v2_sig };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    pkg_downloads_srv.fetch_add(1, Ordering::SeqCst);
                    let body = if line.contains("/1.2.0/") {
                        &v3_bytes
                    } else {
                        &v2_bytes
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "nonterm-app",
            &v1_pkg,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-nonterm-init",
        );

        // Force await_update_terminal to time out immediately before pumping so the operation is
        // genuinely non-terminal (`Preparing`).
        runtime
            .app_control()
            .deferred_store_updates()
            .set_settle_limit_for_test(Duration::ZERO);
        auto_update_store_apps(&config, &runtime, &owner, true).await;

        let req_id = runtime
            .app_control()
            .deferred_store_updates()
            .in_flight_request_id_for_test(&owner, "nonterm-app")
            .expect("non-terminal operation must be retained in_flight");
        assert_eq!(pkg_downloads.load(Ordering::SeqCst), 1);
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "nonterm-app"));
        let progress = runtime.app_control().store_installs().read(store, &owner);
        assert!(
            progress
                .iter()
                .all(|item| item.step != crate::local::StoreInstallStep::Failed),
            "non-terminal timeout must never be classified as Failed: {progress:?}"
        );

        // Even when the catalog advertises 1.2.0 while the 1.1.0 operation is still non-terminal,
        // a forced auto-update check must stay gated and start zero new downloads.
        serve_v3.store(true, Ordering::Release);
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            1,
            "retained non-terminal op must gate subsequent auto-updates"
        );
        assert_eq!(
            runtime
                .app_control()
                .deferred_store_updates()
                .in_flight_request_id_for_test(&owner, "nonterm-app")
                .as_deref(),
            Some(req_id.as_str())
        );

        // Pump via apply_deferred_store_updates until the real operation reaches a terminal phase
        // and releases the in-flight gate cleanly without starting a duplicate download.
        let settle_deadline = Instant::now() + Duration::from_secs(10);
        while runtime
            .app_control()
            .deferred_store_updates()
            .in_flight_request_id_for_test(&owner, "nonterm-app")
            .is_some()
        {
            assert!(
                Instant::now() < settle_deadline,
                "timed out waiting for non-terminal operation to settle"
            );
            apply_deferred_store_updates(&runtime, &owner, Some("nonterm-app")).await;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let settled = store
            .first_app_install_status(&owner, &req_id)
            .expect("operation row must exist");
        assert!(
            matches!(
                settled.phase,
                crate::durable_state::app_installation_operations::InstallPhase::Committed
                    | crate::durable_state::app_installation_operations::InstallPhase::Failed
                    | crate::durable_state::app_installation_operations::InstallPhase::Cancelled
            ),
            "in-flight gate must only clear on a terminal operation phase, got {:?}",
            settled.phase
        );
        assert_eq!(
            pkg_downloads.load(Ordering::SeqCst),
            1,
            "settling the retained operation must never trigger a duplicate download"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    fn spawn_installable_signed_store(
        app_id: &str,
        package_bytes: Vec<u8>,
        on_package_request: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> UserStoreConfig {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let signing = SigningKey::from_bytes(&[53u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pkg_sha256 = format!("sha256:{:x}", Sha256::digest(&package_bytes));
        let now_ms = crate::session::unix_epoch_ms();
        let publisher = serde_json::json!({
            "id": "com.example.row2420",
            "name": "Row 2420 Store",
            "key_id": "row2420-key",
        });
        let catalog = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 300_000,
            "publisher": publisher,
            "apps": [{
                "app_id": app_id,
                "display_name": "Row 2420 Demo",
                "summary": "Startup busy-wait regression test package",
                "description": "Tests Store install waiting for busy App upload storage.",
                "category": "Productivity",
                "version": "1.0.0",
                "publisher": publisher,
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "node",
                "package_url": format!("/v1/packages/{app_id}/1.0.0/demo.chariox-app"),
                "package_sha256": pkg_sha256,
                "package_bytes": package_bytes.len(),
            }],
        }))
        .unwrap();
        let signature =
            base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let pkg = Arc::new(package_bytes);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (catalog, signature, pkg, hook) = (
                    catalog.clone(),
                    signature.clone(),
                    Arc::clone(&pkg),
                    on_package_request.clone(),
                );
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut target = String::new();
                    let _ = reader.read_line(&mut target);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                        line.clear();
                    }
                    let (content_type, body): (&str, &[u8]) = if target.contains("/v1/catalog.json")
                    {
                        ("application/json", &catalog)
                    } else if target.contains("/v1/catalog.sig") {
                        ("text/plain", signature.as_bytes())
                    } else {
                        if let Some(hook) = hook {
                            hook();
                        }
                        ("application/octet-stream", &pkg)
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                });
            }
        });
        UserStoreConfig {
            url: Some(url),
            publisher_id: Some("com.example.row2420".into()),
            key_id: Some("row2420-key".into()),
            public_key_base64: Some(pub_b64),
        }
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2420_store_install_waits_for_busy_upload_storage_lock_on_first_try() {
        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        // Release the upload-store OS directory lock 150 ms after the Store serves the archive.
        let (served_tx, served_rx) = std::sync::mpsc::channel::<()>();
        let served_tx = Arc::new(Mutex::new(Some(served_tx)));
        let hook = Arc::new(move || {
            if let Some(tx) = served_tx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = tx.send(());
            }
        });

        let mut config = DaemonConfig::for_tests();
        // >512 KiB exercises both BeginAppPackageUpload and multi-chunk PutAppPackageUploadChunk.
        config.user_config.store = spawn_installable_signed_store(
            "com.example.row2420.lock",
            vec![0x5a; 600 * 1024],
            Some(hook),
        );
        let runtime = build_store_test_runtime(&config);

        // Hold the exact OS directory lock that startup upload maintenance / restarting kernel takes.
        let holder = chariox_app_runtime::package_upload::PackageUploadStore::open_or_create(
            runtime.durable_state_store().path(),
            chariox_app_runtime::package_upload::UploadLimits::default(),
            crate::session::unix_epoch_ms(),
        )
        .expect("acquire upload store directory lock");
        let releaser = std::thread::spawn(move || {
            let _ = served_rx.recv_timeout(Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(150));
            drop(holder);
        });

        let req = LocalDaemonRequest::Store(StoreRequest::Install {
            app_id: "com.example.row2420.lock".into(),
            version: Some("1.0.0".into()),
            request_id: "row2420-upload-lock-first-try".into(),
            session_id: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-row2420-lock", None, None, &req);
        cmd.caller.user_id = Some("alice".into());
        let LocalDaemonRequest::Store(inner) = &req else {
            unreachable!()
        };

        let response = execute(&config, &runtime, &cmd, inner).await.expect(
            "Store install must wait for busy upload storage instead of failing on first try",
        );
        match response {
            LocalDaemonResponse::Store {
                result: StoreResponse::InstallStarted { operation },
            } => assert_eq!(operation.request_id, "row2420-upload-lock-first-try"),
            other => panic!("expected InstallStarted, got {other:?}"),
        }
        releaser.join().unwrap();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2420_store_install_waits_for_busy_admission_permits_on_first_try() {
        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = spawn_installable_signed_store(
            "com.example.row2420.permits",
            vec![0x3c; 64 * 1024],
            None,
        );
        let runtime = build_store_test_runtime(&config);

        // Saturate all 8 App admission permits (simulating startup built-in App bootstrap).
        let mut held = Vec::new();
        while let Ok(permit) = runtime.app_control().try_admit() {
            held.push(permit);
        }
        assert!(!held.is_empty(), "expected admission permits to saturate");
        let releaser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            drop(held);
        });

        let req = LocalDaemonRequest::Store(StoreRequest::Install {
            app_id: "com.example.row2420.permits".into(),
            version: Some("1.0.0".into()),
            request_id: "row2420-permits-first-try".into(),
            session_id: None,
        });
        let mut cmd = KernelCommand::from_local_request("store-row2420-permits", None, None, &req);
        cmd.caller.user_id = Some("alice".into());
        let LocalDaemonRequest::Store(inner) = &req else {
            unreachable!()
        };

        let response = execute(&config, &runtime, &cmd, inner)
            .await
            .expect("Store install must wait for saturated startup admission permits");
        match response {
            LocalDaemonResponse::Store {
                result: StoreResponse::InstallStarted { operation },
            } => assert_eq!(operation.request_id, "row2420-permits-first-try"),
            other => panic!("expected InstallStarted, got {other:?}"),
        }
        releaser.await.unwrap();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn row_2420_busy_wait_bounds_timeout_and_does_not_sleep_on_non_busy_error() {
        let _guard = crate::env_lock::lock();
        let config = DaemonConfig::for_tests();
        let runtime = build_store_test_runtime(&config);

        // 1. Persistent Busy fails cleanly once wait_limit elapses (never hangs).
        let mut held = Vec::new();
        while let Ok(permit) = runtime.app_control().try_admit() {
            held.push(permit);
        }
        let payload = b"row2420-bound";
        let begin_req = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
            request_id: "row2420-bound".into(),
            expected_size: payload.len() as u64,
            sha256: format!("sha256:{:x}", Sha256::digest(payload)),
        });
        let mut begin_cmd =
            KernelCommand::from_local_request("row2420-bound", None, None, &begin_req);
        begin_cmd.caller.user_id = Some("alice".into());

        let started = Instant::now();
        let upload_err = execute_upload_step_with_busy_wait(
            runtime.app_control(),
            &begin_cmd,
            &begin_req,
            Duration::from_millis(80),
            "failed to initialize App package upload",
        )
        .await
        .expect_err("persistent Busy must time out");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            upload_err.to_string().contains("App storage busy"),
            "unexpected upload timeout error: {upload_err}"
        );

        let replay_req = LocalDaemonRequest::GetAppInstallOperation(AppInstallOperationRequest {
            request_id: "row2420-bound-install".into(),
        });
        let mut replay_cmd =
            KernelCommand::from_local_request("row2420-bound-install", None, None, &replay_req);
        replay_cmd.caller.user_id = Some("alice".into());
        let install_err = execute_install_step_with_busy_wait(
            &runtime,
            &replay_cmd,
            &replay_req,
            None,
            None,
            Duration::from_millis(80),
            "App install rejected",
        )
        .await
        .expect_err("persistent Busy on install controller must time out");
        assert!(
            install_err.to_string().contains("(Busy)"),
            "unexpected install timeout error: {install_err}"
        );
        drop(held);

        // 2. Non-Busy failure (InvalidRequest: expected_size = 0) returns immediately without sleeping.
        let bad_req = LocalDaemonRequest::BeginAppPackageUpload(BeginAppPackageUploadRequest {
            request_id: "row2420-invalid".into(),
            expected_size: 0,
            sha256: format!("sha256:{:x}", Sha256::digest(payload)),
        });
        let mut bad_cmd = KernelCommand::from_local_request("row2420-bad", None, None, &bad_req);
        bad_cmd.caller.user_id = Some("alice".into());
        let started = Instant::now();
        let invalid_err = execute_upload_step_with_busy_wait(
            runtime.app_control(),
            &bad_cmd,
            &bad_req,
            Duration::from_secs(5),
            "failed to initialize App package upload",
        )
        .await
        .expect_err("InvalidRequest must fail immediately");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "non-Busy error must not wait for busy timeout: {:?}",
            started.elapsed()
        );
        assert!(
            invalid_err.to_string().contains("InvalidRequest"),
            "unexpected invalid error: {invalid_err}"
        );
    }

    fn spawn_signed_store_server_with_package(
        app_id: &str,
        signing: &SigningKey,
        package_bytes: Vec<u8>,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let now_ms = crate::session::unix_epoch_ms();
        let pkg_sha = format!("{:x}", Sha256::digest(&package_bytes));
        let pkg_path = format!("/v1/packages/{app_id}/1.0.0/{pkg_sha}.chariox-app");
        let payload = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms,
            "expires_at_ms": now_ms + 3_600_000,
            "publisher": { "id": "com.example", "name": "Developer", "key_id": "state-key" },
            "apps": [{
                "app_id": app_id,
                "display_name": "Sheets",
                "summary": "Test app",
                "description": "Test app",
                "category": "Productivity",
                "version": "1.0.0",
                "publisher": { "id": "com.example", "name": "Developer", "key_id": "state-key" },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "node",
                "package_url": pkg_path,
                "package_sha256": format!("sha256:{pkg_sha}"),
                "package_bytes": package_bytes.len()
            }]
        });
        let catalog_bytes = serde_json::to_vec(&payload).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let pkg_req = format!("GET {pkg_path} ");
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    break;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                }
                if request_line.starts_with("GET /v1/catalog.json ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if request_line.starts_with("GET /v1/catalog.sig ") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if request_line.starts_with(&pkg_req) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        package_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&package_bytes);
                    break;
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });
        (format!("http://{addr}"), handle)
    }

    fn build_store_tool_test_runtime(
        config: &DaemonConfig,
        session: crate::session::RuntimeSession,
        run: crate::provider::RuntimeProviderRun,
    ) -> KernelRuntimeState {
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        app.sessions_mut().restore_session(session);
        app.providers_mut().insert_run_for_test(run);
        let cfg_store = app.config_projection_store();
        let sessions = app.session_state_store();
        let agents = app.agents().clone();
        let attachments = app.attachments().clone();
        let providers = app.providers().clone();
        let tracking = app.provider_process_tracking_store();
        let slices = app.slices();
        let projection = app.session_state_projection_store();
        let runs = app.provider_run_projection_store();
        let history = app.operational_history_store();
        let durable = app.durable_state_store();
        let prompts = app.prompt_state_owner();
        let turns = app.active_turn_store();
        let activity = app.prompt_activity_store();
        let claims = app.prompt_workspace_claim_store();
        let outputs = app.structured_output_record_store();
        let terminal = app.terminal_stream_store();
        let workflow = app.workflow_design_event_store();
        let meta = app.metaagent_event_store();
        let workspace = app.workspace_coordinator();
        KernelRuntimeState::new_with_owned_state(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            cfg_store,
            sessions,
            agents,
            attachments,
            providers,
            tracking,
            slices,
            projection,
            runs,
            history,
            durable,
            prompts,
            turns,
            activity,
            claims,
            outputs,
            terminal,
            workflow,
            meta,
            workspace,
        )
    }

    #[tokio::test]
    async fn row_2576_store_install_tool_reports_pre_approval_failure_in_plain_words() {
        let tmp = crate::test_support::TestTempDir::new("chariox-r2576-store-fail");
        let signing = SigningKey::from_bytes(&[71; 32]);
        let mut manifest: chariox_app_package::Manifest =
            serde_json::from_value(serde_json::json!({
                "schema": "chariox.app.v1",
                "appId": "com.example.state",
                "version": "1.0.0",
                "publisher": { "id": "com.example", "keyId": "state-key", "name": "Developer" },
                "sdkVersion": chariox_app_package::SUPPORTED_SDK_VERSION,
                "appContractVersion": 1,
                "minKernelProtocol": u32::MAX,
                "resourcePolicy": "chariox.app.resources.v1",
                "runtime": { "engine": "node", "entry": "runtime/main.js" },
                "ui": { "entry": "ui/index.html" },
                "capabilities": {}
            }))
            .unwrap();
        manifest.min_kernel_protocol = u32::MAX;
        let files = std::collections::BTreeMap::from([
            (
                "runtime/main.js".into(),
                b"export default () => {};".to_vec(),
            ),
            (
                "ui/index.html".into(),
                b"<!doctype html><title>App</title>".to_vec(),
            ),
        ]);
        let bad_pkg = chariox_app_package::pack(
            &manifest,
            &files,
            &signing,
            &chariox_app_package::Limits::default(),
        )
        .unwrap();

        let (url, handle) =
            spawn_signed_store_server_with_package("com.example.state", &signing, bad_pkg);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());

        let mut config = DaemonConfig::for_tests().with_session_history_root(tmp.path().join("h"));
        config.user_config.state.path =
            Some(tmp.path().join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(tmp.path().join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(tmp.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path = Some(
            tmp.path()
                .join("artifact-index.sqlite")
                .display()
                .to_string(),
        );
        config.user_config.store.url = Some(url);
        config.user_config.store.publisher_id = Some("com.example".into());
        config.user_config.store.key_id = Some("state-key".into());
        config.user_config.store.public_key_base64 = Some(pub_b64);

        let mut session = crate::session::RuntimeSession::new(
            "r2576-session",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.add_member("alice", None, crate::session::CollaborationLevel::Full);
        let session_id = session.id().to_owned();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-r2576",
            session_id,
            Some("agent-r2576".into()),
            "opencode".to_string(),
        );
        run.set_runtime_mcp_auth_token(Some("tok-r2576".into()));
        let runtime = build_store_tool_test_runtime(&config, session, run);

        let err = dispatch_store_tool(
            &runtime,
            "tok-r2576",
            "chariox.store.install",
            serde_json::json!({
                "app_id": "com.example.state",
                "request_id": "store-r2576-incompat"
            }),
        )
        .await
        .expect_err("incompatible package must fail chariox.store.install instead of returning ok/preparing");
        let msg = crate::error::runtime_tool::message(&err);
        assert_eq!(
            msg,
            "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version."
        );

        let (_, owner) = runtime
            .store_tool_caller("tok-r2576")
            .expect("store tool caller resolves owner");
        let progress = runtime
            .app_control()
            .store_installs()
            .read(runtime.durable_state_store(), &owner);
        let failed = progress
            .iter()
            .find(|p| p.request_id == "store-r2576-incompat")
            .expect("failed install remains readable in Store progress");
        assert_eq!(failed.step, crate::local::StoreInstallStep::Failed);
        assert_eq!(
            failed.failure.as_deref(),
            Some("app_install_package_incompatible_protocol")
        );
        let _ = handle.join();
    }

    #[tokio::test]
    async fn row_2576_store_install_tool_waits_for_verified_package_without_second_approval() {
        let tmp = crate::test_support::TestTempDir::new("chariox-r2576-store-ok");
        let signing = SigningKey::from_bytes(&[71; 32]);
        let (valid_pkg, _) = crate::durable_state::app_state::fixture_event_package();

        let (url, handle) =
            spawn_signed_store_server_with_package("com.example.state", &signing, valid_pkg);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());

        let mut config = DaemonConfig::for_tests().with_session_history_root(tmp.path().join("h"));
        config.user_config.state.path =
            Some(tmp.path().join("kernel.sqlite").display().to_string());
        config.user_config.history.operational.path =
            Some(tmp.path().join("operational.sqlite").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(tmp.path().join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path = Some(
            tmp.path()
                .join("artifact-index.sqlite")
                .display()
                .to_string(),
        );
        config.user_config.store.url = Some(url);
        config.user_config.store.publisher_id = Some("com.example".into());
        config.user_config.store.key_id = Some("state-key".into());
        config.user_config.store.public_key_base64 = Some(pub_b64);

        let mut session = crate::session::RuntimeSession::new(
            "r2576-session-ok",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.add_member("alice", None, crate::session::CollaborationLevel::Full);
        let session_id = session.id().to_owned();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-r2576-ok",
            session_id,
            Some("agent-r2576-ok".into()),
            "opencode".to_string(),
        );
        run.set_runtime_mcp_auth_token(Some("tok-r2576-ok".into()));
        let runtime = build_store_tool_test_runtime(&config, session, run);

        let res = dispatch_store_tool(
            &runtime,
            "tok-r2576-ok",
            "chariox.store.install",
            serde_json::json!({
                "app_id": "com.example.state",
                "request_id": "store-r2576-valid"
            }),
        )
        .await
        .expect("valid signed Store package passes preparation");
        assert!(res.ok);
        let op = &res.payload["Store"]["result"]["operation"];
        // A signed Store install already has consent. Preparation must finish
        // before the tool returns, without creating another approval request.
        assert_eq!(op["phase"], "queued");
        assert!(op["package_digest"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(op["interaction_id"].is_null());
        let _ = handle.join();
    }

    #[tokio::test]
    async fn row_2412_store_install_tool_reports_older_and_newer_app_contract_in_plain_words() {
        use chariox_app_package::v2::{
            ActionDoes, AgentActionGroup, Build, ManifestV2, RequiredFeature, RuntimeV2,
        };
        use chariox_app_package::{Capabilities, Limits, Publisher, Ui};
        use std::collections::BTreeMap;

        let cases = [
            (
                "older",
                2u32,
                "app_install_package_incompatible_contract_app_older",
                "This App needs an update before it works with this version of Chariox.",
            ),
            (
                "newer",
                4u32,
                "app_install_package_incompatible_contract_app_newer",
                "This App needs a newer version of Chariox. Update Chariox before installing it.",
            ),
        ];

        for (label, contract_version, expected_code, expected_msg) in cases {
            let tmp =
                crate::test_support::TestTempDir::new(&format!("chariox-r2412-store-{label}"));
            let signing = SigningKey::from_bytes(&[73; 32]);
            let manifest = ManifestV2 {
                schema: "chariox.app.v2".into(),
                app_id: "com.example.state".into(),
                version: "1.0.0".into(),
                display_name: Some("Contract Test App".into()),
                icon: None,
                publisher: Publisher {
                    id: "com.example".into(),
                    key_id: "state-key".into(),
                    name: "Developer".into(),
                },
                app_contract_version: contract_version,
                resource_policy: "chariox.app.resources.v1".into(),
                world: None,
                broker_contract: Some("1.1.0".into()),
                required_features: vec![RequiredFeature::NodeV8],
                runtime: RuntimeV2::Node {
                    entry: "runtime/index.mjs".into(),
                },
                build: Build {
                    language: "javascript".into(),
                    toolchain: "node-lts@24".into(),
                    sdk_version: "0.1.0".into(),
                },
                ui: Some(Ui {
                    entry: "ui/index.html".into(),
                    agent_panel: None,
                    links: Default::default(),
                    window_mode: Default::default(),
                }),
                tools: Some("schemas/tools.json".into()),
                events: None,
                actions: None,
                ui_actions: None,
                agent_actions: vec![AgentActionGroup {
                    id: "all".into(),
                    name: "Use App".into(),
                    does: ActionDoes::Read,
                    labels: Default::default(),
                    per: Vec::new(),
                    actions: vec!["ping".into()],
                }],
                capabilities: Capabilities::default(),
                migrations: None,
                idempotent_tools: vec!["ping".into()],
            };
            let tools = serde_json::json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
                }]
            });
            let files = BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export default { register(r) { r.tool('ping'); }, async callTool() { return '{\"ok\":true}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
                ),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><main>Contract Test App</main>".to_vec(),
                ),
                (
                    "schemas/tools.json".into(),
                    serde_json::to_vec(&tools).unwrap(),
                ),
            ]);
            let pkg =
                chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &Limits::default())
                    .expect("pack directional contract fixture");

            let (url, handle) =
                spawn_signed_store_server_with_package("com.example.state", &signing, pkg);
            let pub_b64 = base64::engine::general_purpose::STANDARD
                .encode(signing.verifying_key().to_bytes());

            let mut config =
                DaemonConfig::for_tests().with_session_history_root(tmp.path().join("h"));
            config.user_config.state.path =
                Some(tmp.path().join("kernel.sqlite").display().to_string());
            config.user_config.history.operational.path =
                Some(tmp.path().join("operational.sqlite").display().to_string());
            config.user_config.artifacts.operational.root =
                Some(tmp.path().join("artifacts").display().to_string());
            config.user_config.artifacts.operational.index_path = Some(
                tmp.path()
                    .join("artifact-index.sqlite")
                    .display()
                    .to_string(),
            );
            config.user_config.store.url = Some(url);
            config.user_config.store.publisher_id = Some("com.example".into());
            config.user_config.store.key_id = Some("state-key".into());
            config.user_config.store.public_key_base64 = Some(pub_b64);

            let mut session = crate::session::RuntimeSession::new(
                format!("r2412-session-{label}"),
                crate::session::ProjectId::test(),
                None,
                "workspace",
                "worktree",
                "machine",
                "kernel",
            );
            session.add_member("alice", None, crate::session::CollaborationLevel::Full);
            let session_id = session.id().to_owned();
            let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
                format!("run-r2412-{label}"),
                session_id,
                Some(format!("agent-r2412-{label}")),
                "opencode".to_string(),
            );
            let token = format!("tok-r2412-{label}");
            run.set_runtime_mcp_auth_token(Some(token.clone()));
            let runtime = build_store_tool_test_runtime(&config, session, run);

            let request_id = format!("store-r2412-{label}");
            let err = dispatch_store_tool(
                &runtime,
                &token,
                "chariox.store.install",
                serde_json::json!({
                    "app_id": "com.example.state",
                    "request_id": request_id
                }),
            )
            .await
            .expect_err("directional contract mismatch must fail chariox.store.install");
            let msg = crate::error::runtime_tool::message(&err);
            assert_eq!(msg, expected_msg, "{label}");

            let (_, owner) = runtime
                .store_tool_caller(&token)
                .expect("store tool caller resolves owner");
            let progress = runtime
                .app_control()
                .store_installs()
                .read(runtime.durable_state_store(), &owner);
            let failed = progress
                .iter()
                .find(|p| p.request_id == request_id)
                .expect("failed install remains readable in Store progress");
            assert_eq!(failed.step, crate::local::StoreInstallStep::Failed);
            assert_eq!(failed.failure.as_deref(), Some(expected_code), "{label}");
            let _ = handle.join();
        }
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_nonterminal_first_app_gates_second_app_until_terminal() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[110u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.r2350.cross".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Pub Cross"
        });
        let a_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            110,
            "com.example.cross.alpha",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let a_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            110,
            "com.example.cross.alpha",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let b_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            110,
            "com.example.cross.beta",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let b_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            110,
            "com.example.cross.beta",
            "1.1.0",
            pub_json,
            serde_json::json!({}),
        );
        let a_v2_sha = format!("sha256:{:x}", Sha256::digest(&a_v2));
        let b_v2_sha = format!("sha256:{:x}", Sha256::digest(&b_v2));
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": { "id": publisher.publisher_id, "name": "Pub Cross", "key_id": publisher.key_id },
            "apps": [
                {
                    "app_id": "com.example.cross.alpha",
                    "display_name": "Alpha",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Pub Cross", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.cross.alpha/1.1.0/app.chariox-app",
                    "package_sha256": a_v2_sha,
                    "package_bytes": a_v2.len() as u64
                },
                {
                    "app_id": "com.example.cross.beta",
                    "display_name": "Beta",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Pub Cross", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.cross.beta/1.1.0/app.chariox-app",
                    "package_sha256": b_v2_sha,
                    "package_bytes": b_v2.len() as u64
                }
            ]
        }))
        .unwrap();
        let sig =
            base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let alpha_downloads = Arc::new(AtomicUsize::new(0));
        let beta_downloads = Arc::new(AtomicUsize::new(0));
        let alpha_dl_srv = Arc::clone(&alpha_downloads);
        let beta_dl_srv = Arc::clone(&beta_downloads);
        let a_bytes = a_v2.clone();
        let b_bytes = b_v2.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/com.example.cross.alpha/") {
                    alpha_dl_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        a_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&a_bytes);
                } else if line.starts_with("GET /v1/packages/com.example.cross.beta/") {
                    beta_dl_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&b_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "cross-alpha",
            &a_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-cross-a-init",
        );
        row2350_install_release(
            store,
            &owner,
            "cross-beta",
            &b_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-cross-b-init",
        );

        // Hold settle_limit at ZERO so Alpha returns StillPending immediately without pumping,
        // and keep stalled_cancel_after long so Alpha stays genuinely non-terminal until released.
        runtime
            .app_control()
            .deferred_store_updates()
            .set_settle_limit_for_test(Duration::ZERO);
        runtime
            .app_control()
            .deferred_store_updates()
            .set_stalled_cancel_after_for_test(Duration::from_secs(3600));

        auto_update_store_apps(&config, &runtime, &owner, true).await;

        assert_eq!(alpha_downloads.load(Ordering::SeqCst), 1);
        assert_eq!(
            beta_downloads.load(Ordering::SeqCst),
            0,
            "Beta must NOT download or start while Alpha is still non-terminal"
        );
        let alpha_req = runtime
            .app_control()
            .deferred_store_updates()
            .in_flight_request_id_for_test(&owner, "cross-alpha")
            .expect("Alpha must be retained in_flight");
        assert!(
            runtime
                .app_control()
                .deferred_store_updates()
                .has_pending(&owner, "cross-beta"),
            "Beta must be deferred cleanly while Alpha is in_flight"
        );

        // Even a targeted wake pass for Beta or another forced check must keep Beta gated while
        // Alpha is held non-terminal. Prevent pump from advancing Alpha by checking before release.
        // Force Alpha's durable phase to stay Preparing until we explicitly allow it to settle by
        // calling apply_deferred_store_updates only after verifying zero Beta downloads on the
        // first pass; then verify settling Alpha lets Beta proceed exactly once!
        runtime
            .app_control()
            .deferred_store_updates()
            .set_settle_limit_for_test(Duration::from_secs(10));
        let settle_deadline = Instant::now() + Duration::from_secs(15);
        while beta_downloads.load(Ordering::SeqCst) == 0 {
            assert!(
                Instant::now() < settle_deadline,
                "Beta never ran after Alpha settled (alpha_req={alpha_req})"
            );
            apply_deferred_store_updates(&runtime, &owner, Some("cross-beta")).await;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let alpha_final = store
            .first_app_install_status(&owner, &alpha_req)
            .expect("Alpha op row must exist");
        assert!(
            matches!(
                alpha_final.phase,
                crate::durable_state::app_installation_operations::InstallPhase::Committed
                    | crate::durable_state::app_installation_operations::InstallPhase::Failed
                    | crate::durable_state::app_installation_operations::InstallPhase::Cancelled
            ),
            "Alpha must have reached a terminal phase before Beta started, got {:?}",
            alpha_final.phase
        );
        assert_eq!(
            beta_downloads.load(Ordering::SeqCst),
            1,
            "Beta must download and run exactly once after Alpha reaches terminal status"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_stalled_auto_update_cancels_safely_and_unblocks_next_app() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[112u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.r2350.stall".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Pub Stall"
        });
        let a_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            112,
            "com.example.stall.alpha",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        // Alpha v1.1.0 adds a new clipboard capability so it genuinely stages into
        // AwaitingApproval and stalls without progress until cancelled past stalled_cancel_after.
        let a_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            112,
            "com.example.stall.alpha",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({ "clipboard": ["read"] }),
        );
        let b_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            112,
            "com.example.stall.beta",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let b_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            112,
            "com.example.stall.beta",
            "1.1.0",
            pub_json,
            serde_json::json!({}),
        );
        let a_v2_sha = format!("sha256:{:x}", Sha256::digest(&a_v2));
        let b_v2_sha = format!("sha256:{:x}", Sha256::digest(&b_v2));
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": { "id": publisher.publisher_id, "name": "Pub Stall", "key_id": publisher.key_id },
            "apps": [
                {
                    "app_id": "com.example.stall.alpha",
                    "display_name": "Stall Alpha",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Pub Stall", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.stall.alpha/1.1.0/app.chariox-app",
                    "package_sha256": a_v2_sha,
                    "package_bytes": a_v2.len() as u64
                },
                {
                    "app_id": "com.example.stall.beta",
                    "display_name": "Stall Beta",
                    "summary": "v1.1.0",
                    "description": "v1.1.0",
                    "category": "Productivity",
                    "version": "1.1.0",
                    "publisher": { "id": publisher.publisher_id, "name": "Pub Stall", "key_id": publisher.key_id },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": "/v1/packages/com.example.stall.beta/1.1.0/app.chariox-app",
                    "package_sha256": b_v2_sha,
                    "package_bytes": b_v2.len() as u64
                }
            ]
        }))
        .unwrap();
        let sig =
            base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let beta_downloads = Arc::new(AtomicUsize::new(0));
        let beta_dl_srv = Arc::clone(&beta_downloads);
        let a_bytes = a_v2.clone();
        let b_bytes = b_v2.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/com.example.stall.alpha/") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        a_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&a_bytes);
                } else if line.starts_with("GET /v1/packages/com.example.stall.beta/") {
                    beta_dl_srv.fetch_add(1, Ordering::SeqCst);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&b_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "stall-alpha",
            &a_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-stall-a-init",
        );
        row2350_install_release(
            store,
            &owner,
            "stall-beta",
            &b_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-stall-b-init",
        );

        runtime
            .app_control()
            .deferred_store_updates()
            .set_settle_limit_for_test(Duration::ZERO);
        runtime
            .app_control()
            .deferred_store_updates()
            .set_stalled_cancel_after_for_test(Duration::from_secs(3600));
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        let alpha_req = runtime
            .app_control()
            .deferred_store_updates()
            .in_flight_request_id_for_test(&owner, "stall-alpha")
            .expect("Alpha retained in_flight");
        assert_eq!(beta_downloads.load(Ordering::SeqCst), 0);

        // Pump until Alpha genuinely stages into AwaitingApproval (stalled without progress),
        // verify Beta stays gated before stalled_cancel_after, then lower stalled_cancel_after
        // to ZERO and verify Alpha cancels through AppInstallControl, projects as Failed in
        // StoreInstalls while keeping v1.0.0 active, and unblocks Beta.
        let stage_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            apply_deferred_store_updates(&runtime, &owner, Some("stall-beta")).await;
            assert_eq!(
                beta_downloads.load(Ordering::SeqCst),
                0,
                "targeted Beta wake must stay gated while Alpha is non-terminal"
            );
            let op = store
                .first_app_install_status(&owner, &alpha_req)
                .expect("Alpha op row must exist");
            if op.phase
                == crate::durable_state::app_installation_operations::InstallPhase::AwaitingApproval
            {
                break;
            }
            assert!(
                Instant::now() < stage_deadline,
                "Alpha never reached AwaitingApproval (phase={:?})",
                op.phase
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        runtime
            .app_control()
            .deferred_store_updates()
            .set_stalled_cancel_after_for_test(Duration::ZERO);
        runtime
            .app_control()
            .deferred_store_updates()
            .set_settle_limit_for_test(Duration::from_secs(10));
        apply_deferred_store_updates(&runtime, &owner, None).await;

        let alpha_op = store
            .first_app_install_status(&owner, &alpha_req)
            .expect("Alpha op row must exist");
        assert_eq!(
            alpha_op.phase,
            crate::durable_state::app_installation_operations::InstallPhase::Cancelled,
            "stalled auto-update must cancel safely past stalled_cancel_after"
        );
        let progress = runtime.app_control().store_installs().read(store, &owner);
        let alpha_prog = progress
            .iter()
            .rev()
            .find(|item| item.request_id == alpha_req)
            .expect("cancelled stalled auto-update must stay readable in StoreInstalls");
        assert_eq!(
            alpha_prog.step,
            crate::local::StoreInstallStep::Failed,
            "stalled auto-update cancelled by kernel must project as Failed"
        );
        let alpha_inst = store
            .list_app_installations(&owner, None, 100)
            .expect("Alpha installation list read")
            .installations
            .into_iter()
            .find(|inst| inst.installation_id == "stall-alpha")
            .expect("Alpha installation must remain present");
        assert_eq!(
            alpha_inst
                .active
                .as_ref()
                .map(|r| r.release.version.as_str()),
            Some("1.0.0"),
            "old version of Alpha must remain active after stalled update cancels"
        );
        assert_eq!(
            beta_downloads.load(Ordering::SeqCst),
            1,
            "Beta must proceed once stalled Alpha cancels safely"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn row_2350_wake_pump_releases_pass_while_deferred_download_is_held() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};

        let _guard = crate::env_lock::lock();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[114u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.r2350.wakepass".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Pub WakePass"
        });
        let a_v1 = crate::runtime::app_package_preparation::test_package::archive_signed(
            114,
            "com.example.wakepass.alpha",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({}),
        );
        let a_v2 = crate::runtime::app_package_preparation::test_package::archive_signed(
            114,
            "com.example.wakepass.alpha",
            "1.1.0",
            pub_json,
            serde_json::json!({}),
        );
        let a_v2_sha = format!("sha256:{:x}", Sha256::digest(&a_v2));
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::to_vec(&serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": { "id": publisher.publisher_id, "name": "Pub WakePass", "key_id": publisher.key_id },
            "apps": [{
                "app_id": "com.example.wakepass.alpha",
                "display_name": "WakePass Alpha",
                "summary": "v1.1.0",
                "description": "v1.1.0",
                "category": "Productivity",
                "version": "1.1.0",
                "publisher": { "id": publisher.publisher_id, "name": "Pub WakePass", "key_id": publisher.key_id },
                "min_kernel_protocol": 1,
                "required_features": [],
                "runtime_engine": "wasm",
                "package_url": "/v1/packages/com.example.wakepass.alpha/1.1.0/app.chariox-app",
                "package_sha256": a_v2_sha,
                "package_bytes": a_v2.len() as u64
            }]
        }))
        .unwrap();
        let sig =
            base64::engine::general_purpose::STANDARD.encode(signing.sign(&catalog).to_bytes());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let download_started = Arc::new(AtomicBool::new(false));
        let download_started_srv = Arc::clone(&download_started);
        let release_download = Arc::new(AtomicBool::new(false));
        let release_download_srv = Arc::clone(&release_download);
        let a_bytes = a_v2.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    download_started_srv.store(true, Ordering::Release);
                    let wait_limit = Instant::now() + Duration::from_secs(10);
                    while !release_download_srv.load(Ordering::Acquire)
                        && !stop_srv.load(Ordering::Acquire)
                        && Instant::now() < wait_limit
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        a_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&a_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        let store = runtime.durable_state_store();

        row2350_install_release(
            store,
            &owner,
            "wakepass-alpha",
            &a_v1,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-wp-a-init",
        );

        // Defer Alpha while its view is open, then close the view without manually invoking
        // apply_deferred_store_updates so maintenance pump triggers the held download.
        let (view, _) = runtime
            .open_user_app_view(&owner, "wakepass-alpha", None)
            .await
            .unwrap()
            .unwrap();
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert!(runtime
            .app_control()
            .deferred_store_updates()
            .has_pending(&owner, "wakepass-alpha"));
        runtime.close_user_app_view(&owner, &view.view_id);

        // Run the maintenance pump: it must trigger the deferred download in its own task and
        // release the WakePass immediately while the Store HTTP download is still held open.
        runtime.schedule_app_maintenance_pump();
        let dl_deadline = Instant::now() + Duration::from_secs(5);
        while !download_started.load(Ordering::Acquire) {
            assert!(
                Instant::now() < dl_deadline,
                "maintenance pump never triggered the deferred Store download"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // While the Store download is STILL held open, the shared WakePass must be released so
        // an incoming event for another App can immediately claim a requested delivery pass!
        assert!(!release_download.load(Ordering::Acquire));
        let pass_deadline = Instant::now() + Duration::from_secs(2);
        let mut acquired_while_held = false;
        while Instant::now() < pass_deadline {
            if let Some(pass) = runtime
                .app_control()
                .wake_pump()
                .try_begin_requested(crate::session::unix_epoch_ms())
            {
                drop(pass);
                acquired_while_held = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            acquired_while_held,
            "AppWakePump must release its WakePass promptly while a deferred Store download is held"
        );

        release_download.store(true, Ordering::Release);
        stop.store(true, Ordering::Release);
        let _ = server.join();
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    #[tokio::test]
    async fn auto_update_skips_when_new_version_requests_more_rights_and_allows_same_or_fewer() {
        use ed25519_dalek::Signer as _;
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let signing = ed25519_dalek::SigningKey::from_bytes(&[107u8; 32]);
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let publisher = TrustedPublisher {
            publisher_id: "pub-rights-test".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_json = serde_json::json!({
            "id": publisher.publisher_id,
            "keyId": publisher.key_id,
            "name": "Rights Test Publisher"
        });

        let v1_pkg = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.rights.app",
            "1.0.0",
            pub_json.clone(),
            serde_json::json!({ "clipboard": ["read"] }),
        );
        let v2_more_clip = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.rights.app",
            "1.1.0",
            pub_json.clone(),
            serde_json::json!({ "clipboard": ["read", "write"] }),
        );
        let v3_new_net = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.rights.app",
            "1.2.0",
            pub_json.clone(),
            serde_json::json!({
                "clipboard": ["read"],
                "network": [{ "origin": "https://api.example.com", "methods": ["GET"] }]
            }),
        );
        let v4_fewer = crate::runtime::app_package_preparation::test_package::archive_signed(
            107,
            "com.example.rights.app",
            "1.3.0",
            pub_json,
            serde_json::json!({}),
        );

        let now_ms = crate::session::unix_epoch_ms();
        let make_catalog = |version: &str, pkg: &[u8]| {
            let sha = format!("sha256:{:x}", Sha256::digest(pkg));
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schema": STORE_CATALOG_SCHEMA,
                "generated_at_ms": now_ms.saturating_sub(1_000),
                "expires_at_ms": now_ms.saturating_add(3_600_000),
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Rights Test Publisher",
                    "key_id": publisher.key_id
                },
                "apps": [{
                    "app_id": "com.example.rights.app",
                    "display_name": "Rights App",
                    "summary": format!("v{version}"),
                    "description": format!("v{version}"),
                    "category": "Productivity",
                    "version": version,
                    "publisher": {
                        "id": publisher.publisher_id,
                        "name": "Rights Test Publisher",
                        "key_id": publisher.key_id
                    },
                    "min_kernel_protocol": 1,
                    "required_features": [],
                    "runtime_engine": "wasm",
                    "package_url": format!("/v1/packages/com.example.rights.app/{version}/app.chariox-app"),
                    "package_sha256": sha,
                    "package_bytes": pkg.len() as u64
                }]
            }))
            .unwrap();
            let sig =
                base64::engine::general_purpose::STANDARD.encode(signing.sign(&bytes).to_bytes());
            (bytes, sig)
        };
        let (cat_v2, sig_v2) = make_catalog("1.1.0", &v2_more_clip);
        let (cat_v3, sig_v3) = make_catalog("1.2.0", &v3_new_net);
        let (cat_v4, sig_v4) = make_catalog("1.3.0", &v4_fewer);

        let stage = Arc::new(AtomicUsize::new(2));
        let stage_srv = Arc::clone(&stage);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let v2_bytes = v2_more_clip.clone();
        let v3_bytes = v3_new_net.clone();
        let v4_bytes = v4_fewer.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            while !stop_srv.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                let cur = stage_srv.load(Ordering::Acquire);
                if line.starts_with("GET /v1/catalog.json") {
                    let body = match cur {
                        2 => &cat_v2,
                        3 => &cat_v3,
                        _ => &cat_v4,
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let sig = match cur {
                        2 => &sig_v2,
                        3 => &sig_v3,
                        _ => &sig_v4,
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig.as_bytes());
                } else if line.starts_with("GET /v1/packages/") {
                    let body = if line.contains("/1.1.0/") {
                        &v2_bytes
                    } else if line.contains("/1.2.0/") {
                        &v3_bytes
                    } else {
                        &v4_bytes
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let owner = runtime.kernel_owner_user_id();
        row2350_install_release(
            runtime.durable_state_store(),
            &owner,
            "rights-app",
            &v1_pkg,
            &publisher,
            Some(AcquisitionSource::Library),
            "store-rights-init",
        );

        let v4_sha = format!("sha256:{:x}", Sha256::digest(&v4_fewer));
        let auto_update_digests = || -> Vec<String> {
            let conn = rusqlite::Connection::open(runtime.durable_state_store().path()).unwrap();
            let mut stmt = conn
                .prepare(
                    "SELECT package_digest FROM app_installation_operations
                     WHERE owner_id = ?1 AND installation_id = 'rights-app'
                       AND request_id LIKE 'store-auto-update-%'
                     ORDER BY rowid ASC",
                )
                .unwrap();
            stmt.query_map(rusqlite::params![&owner], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };

        // 1. v1.1.0 adds clipboard write -> must NOT start auto-update; v1.0.0 stays installed
        //    with no failed progress entry so the Store still offers Update.
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert!(
            auto_update_digests().is_empty(),
            "auto-update must skip a release that adds clipboard write, got ops: {:?}",
            auto_update_digests()
        );
        assert!(
            runtime
                .app_control()
                .store_installs()
                .read(runtime.durable_state_store(), &owner)
                .is_empty(),
            "skipped rights-expanding update must not leave a failed Store progress entry"
        );

        // 2. v1.2.0 adds a network destination -> must NOT start auto-update; v1.0.0 stays installed.
        stage.store(3, Ordering::Release);
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert!(
            auto_update_digests().is_empty(),
            "auto-update must skip a release that adds a network destination, got ops: {:?}",
            auto_update_digests()
        );

        // 3. v1.3.0 asks for fewer rights -> MUST begin automatic update.
        stage.store(4, Ordering::Release);
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        auto_update_store_apps(&config, &runtime, &owner, true).await;
        assert_eq!(
            auto_update_digests(),
            vec![v4_sha],
            "auto-update must proceed when the new release asks for the same or fewer rights"
        );

        stop.store(true, Ordering::Release);
        let _ = server.join();
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    #[tokio::test]
    async fn auto_update_incompatible_apps_skips_release_that_adds_rights() {
        use crate::durable_state::app_installation_staging::AppVerifiedInstallationMutation;
        use crate::durable_state::apps::{AppRegistryMutation, AppRegistryOutcome};
        use chariox_app_package::v2::{
            ActionDoes, AgentActionGroup, Build, ManifestV2, RequiredFeature, RuntimeV2,
        };
        use chariox_app_package::{
            verify_app, Capabilities, ClipboardAccess, Limits, Publisher, Ui, VerificationPolicy,
        };
        use chariox_app_runtime::installation::{
            CapabilityApproval, CapabilityDecision, VerifiedInstallCandidate,
        };
        use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};
        use std::collections::BTreeMap;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicUsize;

        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CHARIOX_STORE_URL");
        unsafe { std::env::remove_var("CHARIOX_STORE_URL") };
        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        let signing = SigningKey::from_bytes(&[99u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.incompatrights".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pub_b64 =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        let pack_app = |version: &str,
                        contract_version: u32,
                        capabilities: Capabilities|
         -> Vec<u8> {
            let manifest = ManifestV2 {
                schema: "chariox.app.v2".into(),
                app_id: "com.example.incompatrights.board".into(),
                version: version.into(),
                display_name: Some("Rights Board".into()),
                icon: None,
                publisher: Publisher {
                    id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    name: "Incompat Rights Publisher".into(),
                },
                app_contract_version: contract_version,
                resource_policy: "chariox.app.resources.v1".into(),
                world: None,
                broker_contract: Some("1.1.0".into()),
                required_features: vec![RequiredFeature::NodeV8],
                runtime: RuntimeV2::Node {
                    entry: "runtime/index.mjs".into(),
                },
                build: Build {
                    language: "javascript".into(),
                    toolchain: "node-lts@24".into(),
                    sdk_version: "0.1.0".into(),
                },
                ui: Some(Ui {
                    entry: "ui/index.html".into(),
                    agent_panel: None,
                    links: Default::default(),
                    window_mode: Default::default(),
                }),
                tools: Some("schemas/tools.json".into()),
                events: None,
                actions: None,
                ui_actions: None,
                agent_actions: vec![AgentActionGroup {
                    id: "all".into(),
                    name: "Use Board".into(),
                    does: ActionDoes::Read,
                    labels: Default::default(),
                    per: Vec::new(),
                    actions: vec!["ping".into()],
                }],
                capabilities,
                migrations: None,
                idempotent_tools: vec!["ping".into()],
            };
            let tools = serde_json::json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "outputSchema": { "type": "object", "additionalProperties": false, "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
                }]
            });
            let files = BTreeMap::from([
                    (
                        "runtime/index.mjs".into(),
                        b"export default { register(r) { r.tool('ping'); }, async callTool() { return '{\"ok\":true}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
                    ),
                    (
                        "ui/index.html".into(),
                        b"<!doctype html><main>Rights Board</main>".to_vec(),
                    ),
                    (
                        "schemas/tools.json".into(),
                        serde_json::to_vec(&tools).unwrap(),
                    ),
                ]);
            chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &Limits::default())
                .expect("pack incompat fixture")
        };

        let v3_initial = pack_app(
            "1.0.0",
            chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
            Capabilities::default(),
        );
        let v2_old = pack_app("1.0.0", 2, Capabilities::default());
        let mut expanded_caps = Capabilities::default();
        expanded_caps.clipboard.push(ClipboardAccess::Write);
        let v3_expanded = pack_app(
            "1.1.0",
            chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
            expanded_caps,
        );
        let v3_expanded_sha = format!("sha256:{:x}", Sha256::digest(&v3_expanded));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let now_ms = crate::session::unix_epoch_ms();
        let catalog = serde_json::json!({
            "schema": STORE_CATALOG_SCHEMA,
            "generated_at_ms": now_ms.saturating_sub(1_000),
            "expires_at_ms": now_ms.saturating_add(3_600_000),
            "publisher": {
                "id": publisher.publisher_id,
                "name": "Incompat Rights Publisher",
                "key_id": publisher.key_id
            },
            "apps": [{
                "app_id": "com.example.incompatrights.board",
                "display_name": "Rights Board",
                "summary": "Expanded board",
                "description": "Expanded board",
                "category": "Productivity",
                "version": "1.1.0",
                "publisher": {
                    "id": publisher.publisher_id,
                    "name": "Incompat Rights Publisher",
                    "key_id": publisher.key_id
                },
                "min_kernel_protocol": 1000,
                "required_features": ["node_v8"],
                "runtime_engine": "node",
                "package_url": "/v1/packages/board/1.1.0/board.chariox-app",
                "package_sha256": v3_expanded_sha,
                "package_bytes": v3_expanded.len() as u64
            }]
        });
        let catalog_bytes = serde_json::to_vec(&catalog).unwrap();
        let sig_text = base64::engine::general_purpose::STANDARD
            .encode(signing.sign(&catalog_bytes).to_bytes());
        let pkg_bytes = v3_expanded.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = Arc::clone(&hits);
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                server_hits.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let line = req.lines().next().unwrap_or("");
                if line.starts_with("GET /v1/catalog.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        catalog_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&catalog_bytes);
                } else if line.starts_with("GET /v1/catalog.sig") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        sig_text.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(sig_text.as_bytes());
                } else if line.starts_with("GET /v1/packages/board/1.1.0/board.chariox-app") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pkg_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&pkg_bytes);
                }
            }
        });

        let mut config = DaemonConfig::for_tests();
        config.user_config.store = UserStoreConfig {
            url: Some(format!("http://{addr}")),
            publisher_id: Some(publisher.publisher_id.clone()),
            key_id: Some(publisher.key_id.clone()),
            public_key_base64: Some(pub_b64),
        };
        let runtime = build_store_test_runtime(&config);
        let store = runtime.durable_state_store().clone();
        let verified_initial = verify_app(
            &v3_initial,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        ReleaseStore::open_or_create(store.path())
            .unwrap()
            .stage(
                &verified_initial,
                &v3_initial,
                StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        store
            .mutate_app_publisher(
                "alice",
                AppPublisherMutation::Enroll {
                    publisher: publisher.clone(),
                    expected_revision: 0,
                    decision: TrustDecision {
                        decision_id: "enroll-incompat-rights".into(),
                        authority_ref: "kernel-test".into(),
                    },
                    now_ms: 1,
                },
            )
            .unwrap();
        let trust = store
            .trusted_app_publisher("alice", &publisher.publisher_id, &publisher.key_id)
            .unwrap();
        let candidate = VerifiedInstallCandidate::from_verified(&verified_initial, &trust).unwrap();
        let AppRegistryOutcome::Update(staged) = store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::CreateAndStage {
                    installation_id: "incompat-board".into(),
                    candidate,
                    now_ms: 2,
                },
            )
            .unwrap()
        else {
            panic!("expected staged first install");
        };
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Decide {
                    token: staged.token.clone(),
                    decision: CapabilityDecision::Approved {
                        approval: CapabilityApproval {
                            decision_id: "approve-incompat-v1".into(),
                            authority_ref: "kernel-test".into(),
                        },
                    },
                    now_ms: 3,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::Quiesce {
                    token: staged.token.clone(),
                    now_ms: 4,
                },
            )
            .unwrap();
        store
            .mutate_app_installation(
                "alice",
                AppRegistryMutation::MarkPrepared {
                    token: staged.token.clone(),
                    now_ms: 5,
                },
            )
            .unwrap();
        store
            .mutate_verified_app_installation(
                "alice",
                AppVerifiedInstallationMutation::Commit {
                    token: staged.token,
                    now_ms: 6,
                },
            )
            .unwrap();

        // Replace stored archive with signed contract-2 package so active_app_needs_update is true.
        let v2_hex = format!("{:x}", Sha256::digest(&v2_old));
        let v2_digest = format!("sha256:{v2_hex}");
        let db_path = store.path().to_path_buf();
        let releases_dir = db_path.parent().unwrap().join(format!(
            "app-releases-{:x}",
            Sha256::digest(db_path.file_name().unwrap().as_encoded_bytes())
        ));
        let entry_dir = releases_dir.join(&v2_hex);
        std::fs::create_dir_all(&entry_dir).unwrap();
        let archive_path = entry_dir.join("envelope.cxapp");
        std::fs::write(&archive_path, &v2_old).unwrap();
        std::fs::set_permissions(&archive_path, std::fs::Permissions::from_mode(0o400)).unwrap();
        std::fs::set_permissions(&entry_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let active_json: String = conn
                .query_row(
                    "SELECT active_json FROM app_installations WHERE installation_id = 'incompat-board'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut active_val: serde_json::Value = serde_json::from_str(&active_json).unwrap();
            active_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
            conn.execute(
                "UPDATE app_installations SET active_json = ?1 WHERE installation_id = 'incompat-board'",
                [serde_json::to_string(&active_val).unwrap()],
            )
            .unwrap();
            conn.execute(
                "UPDATE app_installation_stage_trust SET package_digest = ?1 WHERE installation_id = 'incompat-board' AND generation = 1",
                [&v2_digest],
            )
            .unwrap();
            let update_json: String = conn
                .query_row(
                    "SELECT record_json FROM app_installation_updates WHERE installation_id = 'incompat-board' AND generation = 1",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut update_val: serde_json::Value = serde_json::from_str(&update_json).unwrap();
            update_val["release"]["package_digest"] = serde_json::Value::String(v2_digest.clone());
            conn.execute(
                "UPDATE app_installation_updates SET record_json = ?1 WHERE installation_id = 'incompat-board' AND generation = 1",
                [serde_json::to_string(&update_val).unwrap()],
            )
            .unwrap();
        }
        assert!(store.active_app_needs_update("alice", "incompat-board"));

        auto_update_incompatible_apps(&config, &runtime, "alice").await;
        let _ = server.join();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "incompatible-contract auto-update must fetch catalog, signature, and candidate package before rights check"
        );

        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let op_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM app_installation_operations WHERE owner_id = 'alice' AND request_id LIKE 'store-contract-update-%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            op_count, 0,
            "incompatible-contract auto-update must skip a candidate that adds rights"
        );
        assert!(
            runtime
                .app_control()
                .store_installs()
                .read(runtime.durable_state_store(), "alice")
                .is_empty(),
            "held-back incompatible-contract auto-update must not leave a failed progress card"
        );

        *catalog_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        match previous {
            Some(val) => unsafe { std::env::set_var("CHARIOX_STORE_URL", val) },
            None => unsafe { std::env::remove_var("CHARIOX_STORE_URL") },
        }
    }

    #[tokio::test]
    async fn auto_update_rejects_dropped_critical_validation_and_user_verification() {
        use chariox_app_package::v2::{Build, ManifestV2, RequiredFeature, RuntimeV2};
        use chariox_app_package::{
            verify_app, Capabilities, HttpMethod, Limits, NetworkDestination, Publisher, Ui,
            VerificationPolicy,
        };
        use chariox_app_runtime::release_store::{ReleaseStore, StageBudget};
        use std::collections::BTreeMap;

        let signing = SigningKey::from_bytes(&[101u8; 32]);
        let publisher = TrustedPublisher {
            publisher_id: "com.example.critval".into(),
            key_id: "k1".into(),
            public_key: signing.verifying_key(),
        };
        let pack_with_actions = |version: &str,
                                 network_origins: &[&str],
                                 actions_json: Option<serde_json::Value>|
         -> Vec<u8> {
            let capabilities = Capabilities {
                network: network_origins
                    .iter()
                    .map(|origin| NetworkDestination {
                        origin: (*origin).into(),
                        methods: vec![HttpMethod::Post],
                        credential: None,
                        routes: Vec::new(),
                    })
                    .collect(),
                ..Capabilities::default()
            };
            let manifest = ManifestV2 {
                schema: "chariox.app.v2".into(),
                app_id: "com.example.critval.pay".into(),
                version: version.into(),
                display_name: Some("Pay".into()),
                icon: None,
                publisher: Publisher {
                    id: publisher.publisher_id.clone(),
                    key_id: publisher.key_id.clone(),
                    name: "CritVal Publisher".into(),
                },
                app_contract_version: chariox_app_package::v2::APP_CONTRACT_VERSION_V2,
                resource_policy: "chariox.app.resources.v1".into(),
                world: None,
                broker_contract: Some("1.1.0".into()),
                required_features: vec![RequiredFeature::NodeV8],
                runtime: RuntimeV2::Node {
                    entry: "runtime/index.mjs".into(),
                },
                build: Build {
                    language: "javascript".into(),
                    toolchain: "node-lts@24".into(),
                    sdk_version: "0.1.0".into(),
                },
                ui: Some(Ui {
                    entry: "ui/index.html".into(),
                    agent_panel: None,
                    links: Default::default(),
                    window_mode: Default::default(),
                }),
                tools: None,
                events: None,
                actions: actions_json.as_ref().map(|_| "schemas/actions.json".into()),
                ui_actions: None,
                agent_actions: Vec::new(),
                capabilities,
                migrations: None,
                idempotent_tools: Vec::new(),
            };
            let mut files = BTreeMap::from([
                (
                    "runtime/index.mjs".into(),
                    b"export default { register() {}, async callTool() { return '{}'; }, async deliverEvent() { return 'null'; }, async lifecycle() { return null; }, async deliverWake() {} };".to_vec(),
                ),
                (
                    "ui/index.html".into(),
                    b"<!doctype html><main>Pay</main>".to_vec(),
                ),
            ]);
            if let Some(actions) = actions_json {
                files.insert(
                    "schemas/actions.json".into(),
                    serde_json::to_vec(&actions).unwrap(),
                );
            }
            chariox_app_package::v2::pack(&manifest, &files, &signing, &[], &Limits::default())
                .expect("pack critval fixture")
        };

        let protected_action = |user_verification: bool| {
            serde_json::json!({
                "actions": [{
                    "name": "transfer_money",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "criticalValidation": {
                        "reason": "Confirm payment",
                        "userVerification": user_verification
                    },
                    "effectRoutes": [{
                        "origin": "https://pay.example.com",
                        "method": "POST",
                        "path": "/v1/transfer",
                        "connection": "bank"
                    }]
                }]
            })
        };

        let installed_bytes = pack_with_actions(
            "1.0.0",
            &["https://pay.example.com"],
            Some(protected_action(true)),
        );
        let config = DaemonConfig::for_tests();
        let runtime = build_store_test_runtime(&config);
        let verified = verify_app(
            &installed_bytes,
            &VerificationPolicy::new(
                crate::local::LOCAL_DAEMON_PROTOCOL_VERSION,
                vec![publisher.clone()],
            ),
        )
        .unwrap();
        ReleaseStore::open_or_create(runtime.durable_state_store().path())
            .unwrap()
            .stage(
                &verified,
                &installed_bytes,
                StageBudget {
                    max_stage_bytes: 2 * 1024 * 1024,
                    reserved_bytes: 2 * 1024 * 1024,
                    host_reserve_bytes: 2 * 1024 * 1024,
                },
            )
            .unwrap();
        let installed_digest = format!("sha256:{:x}", Sha256::digest(&installed_bytes));

        // Same protection passes.
        let same_bytes = pack_with_actions(
            "1.0.1",
            &["https://pay.example.com"],
            Some(protected_action(true)),
        );
        assert!(
            auto_update::ensure_auto_update_rights_within_installed(
                &runtime,
                &installed_digest,
                &same_bytes,
            )
            .await
            .is_ok(),
            "unchanged criticalValidation must pass"
        );

        // Action without criticalValidation, same origin in network -> approved in the Store.
        let dropped_cv = pack_with_actions(
            "1.1.0",
            &["https://pay.example.com"],
            Some(serde_json::json!({
                "actions": [{
                    "name": "transfer_money",
                    "inputSchema": { "type": "object", "additionalProperties": false, "properties": {} },
                    "effectRoutes": [{
                        "origin": "https://pay.example.com",
                        "method": "POST",
                        "path": "/v1/transfer",
                        "connection": "bank"
                    }]
                }]
            })),
        );
        assert!(
            auto_update::ensure_auto_update_rights_within_installed(
                &runtime,
                &installed_digest,
                &dropped_cv,
            )
            .await
            .is_err(),
            "dropping criticalValidation on a protected route must require manual consent"
        );

        // No actions declaration, same origin in network -> approved in the Store.
        let dropped_actions = pack_with_actions("1.1.1", &["https://pay.example.com"], None);
        assert!(
            auto_update::ensure_auto_update_rights_within_installed(
                &runtime,
                &installed_digest,
                &dropped_actions,
            )
            .await
            .is_err(),
            "removing protected actions while keeping origin in network must require manual consent"
        );

        // userVerification false instead of true -> approved in the Store.
        let dropped_uv = pack_with_actions(
            "1.1.2",
            &["https://pay.example.com"],
            Some(protected_action(false)),
        );
        assert!(
            auto_update::ensure_auto_update_rights_within_installed(
                &runtime,
                &installed_digest,
                &dropped_uv,
            )
            .await
            .is_err(),
            "dropping criticalValidation.userVerification must require manual consent"
        );

        // Dropping the origin from network completely (fewer rights) -> passes.
        let removed_origin = pack_with_actions("1.2.0", &[], None);
        assert!(
            auto_update::ensure_auto_update_rights_within_installed(
                &runtime,
                &installed_digest,
                &removed_origin,
            )
            .await
            .is_ok(),
            "removing both protected route and its network origin asks for fewer rights"
        );
    }
}
