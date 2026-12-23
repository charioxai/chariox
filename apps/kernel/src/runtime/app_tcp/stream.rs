//! Generic full-duplex brokered TCP/TLS streams with TLS-gated Vault secret
//! placeholder substitution on outbound writes and `HttpSecretBoundary` scrubbing
//! on inbound reads.
use crate::secret::http_boundary::HttpSecretBoundary;
use base64::Engine;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

/// Generic placeholder-to-secret substitution pairs registered when an App
/// binds a Vault account to an active TLS stream (`tcp.bind_account`).
/// Allows unmodified protocol libraries (such as `imapflow` or `nodemailer`)
/// to authenticate over the brokered socket without ever seeing the real secret.
#[derive(Default)]
struct SecretSubstitutions {
    pairs: Vec<(Vec<u8>, Zeroizing<Vec<u8>>)>,
}

impl SecretSubstitutions {
    fn register(
        &mut self,
        placeholder: &str,
        secret: &str,
        username: Option<&str>,
        peer_host: &str,
        peer_port: u16,
    ) {
        self.add_pair(placeholder.as_bytes().to_vec(), secret.as_bytes().to_vec());

        // Base64 of raw secret (covers LOGIN / basic token encoding).
        let ph_b64 = base64::engine::general_purpose::STANDARD.encode(placeholder.as_bytes());
        let sec_b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        self.add_pair(ph_b64.into_bytes(), sec_b64.into_bytes());

        if let Some(user) = username.filter(|u| !u.is_empty()) {
            // RFC 4616 SASL PLAIN: base64("\0user\0secret") and base64("user\0user\0secret")
            for prefix in [
                format!("\0{user}\0"),
                format!("{user}\0{user}\0"),
                format!("{user}:"),
            ] {
                let ph_plain = base64::engine::general_purpose::STANDARD
                    .encode(format!("{prefix}{placeholder}").as_bytes());
                let sec_plain = Zeroizing::new(
                    base64::engine::general_purpose::STANDARD
                        .encode(format!("{prefix}{secret}").as_bytes()),
                );
                self.add_pair(ph_plain.into_bytes(), sec_plain.as_bytes().to_vec());
            }
            // XOAUTH2 SASL: base64("user=<user>\x01auth=Bearer <secret>\x01\x01")
            let ph_oauth = base64::engine::general_purpose::STANDARD
                .encode(format!("user={user}\x01auth=Bearer {placeholder}\x01\x01").as_bytes());
            let sec_oauth = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .encode(format!("user={user}\x01auth=Bearer {secret}\x01\x01").as_bytes()),
            );
            self.add_pair(ph_oauth.into_bytes(), sec_oauth.as_bytes().to_vec());

            // RFC 7628 OAUTHBEARER SASL:
            // base64("n,a=<escaped>,\x01host=<host>\x01port=<port>\x01auth=Bearer <secret>\x01\x01")
            let escaped = user.replace('=', "=3D").replace(',', "=2C");
            let ph_bearer = base64::engine::general_purpose::STANDARD.encode(
                format!(
                    "n,a={escaped},\x01host={peer_host}\x01port={peer_port}\x01auth=Bearer {placeholder}\x01\x01"
                )
                .as_bytes(),
            );
            let sec_bearer = Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(
                    format!(
                        "n,a={escaped},\x01host={peer_host}\x01port={peer_port}\x01auth=Bearer {secret}\x01\x01"
                    )
                    .as_bytes(),
                ),
            );
            self.add_pair(ph_bearer.into_bytes(), sec_bearer.as_bytes().to_vec());
        }
        // Longest placeholder encodings first so compound tokens match before substrings.
        self.pairs
            .sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    }

    fn add_pair(&mut self, from: Vec<u8>, to: Vec<u8>) {
        if !from.is_empty() && !self.pairs.iter().any(|(existing, _)| existing == &from) {
            self.pairs.push((from, Zeroizing::new(to)));
        }
    }

    fn apply(&self, input: &[u8]) -> Zeroizing<Vec<u8>> {
        if self.pairs.is_empty() {
            return Zeroizing::new(input.to_vec());
        }
        let mut buf = input.to_vec();
        for (needle, replacement) in &self.pairs {
            buf = replace_bytes(&buf, needle, replacement);
        }
        Zeroizing::new(buf)
    }
}

fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && &haystack[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

pub(crate) struct TlsTransport {
    conn: ClientConnection,
    io: TcpStream,
    plaintext_buf: Vec<u8>,
}

impl TlsTransport {
    pub(crate) async fn handshake(
        io: TcpStream,
        config: Arc<ClientConfig>,
        server_name: ServerName<'static>,
    ) -> io::Result<Self> {
        let conn = ClientConnection::new(config, server_name)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
        let mut transport = Self {
            conn,
            io,
            plaintext_buf: Vec::new(),
        };
        while transport.conn.is_handshaking() {
            transport.flush_tls_out().await?;
            if transport.conn.wants_read() {
                let n = transport.pump_tls_in().await?;
                if n == 0 && transport.conn.is_handshaking() {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "EOF during TLS handshake",
                    ));
                }
            }
        }
        transport.flush_tls_out().await?;
        Ok(transport)
    }

    async fn flush_tls_out(&mut self) -> io::Result<()> {
        let mut wire = Vec::new();
        while self.conn.wants_write() {
            wire.clear();
            let n = self.conn.write_tls(&mut wire)?;
            if n == 0 {
                break;
            }
            self.io.write_all(&wire).await?;
        }
        Ok(())
    }

    /// Cancel-safe single read step from the underlying TCP socket into rustls.
    async fn pump_tls_in(&mut self) -> io::Result<usize> {
        let mut raw = [0u8; 8192];
        let n = self.io.read(&mut raw).await?;
        if n == 0 {
            return Ok(0);
        }
        let mut slice = &raw[..n];
        while !slice.is_empty() {
            let consumed = self.conn.read_tls(&mut slice)?;
            if consumed == 0 {
                break;
            }
            self.conn
                .process_new_packets()
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            // rustls refuses more input while 16 KiB of plaintext wait for the reader, and one
            // socket read can hold several full-size records (a mail attachment).
            self.drain_plaintext_into_buf();
        }
        Ok(n)
    }

    fn drain_plaintext_into_buf(&mut self) {
        let mut chunk = [0u8; 8192];
        loop {
            match self.conn.reader().read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => self.plaintext_buf.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    pub(crate) async fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        // Chunk writes into 16 KiB TLS records and flush each chunk to the socket
        // so rustls's internal 64 KiB send buffer never hits `ErrorKind::WriteZero`
        // on large (> 64 KiB / multi-MiB) payloads such as mail attachments.
        for chunk in data.chunks(16 * 1024) {
            self.conn.writer().write_all(chunk)?;
            self.flush_tls_out().await?;
        }
        Ok(())
    }

    /// Cancel-safe read: returns immediately if buffered plaintext exists; otherwise
    /// awaits `io.read` so `tokio::select!` can interrupt cleanly for writes/close.
    pub(crate) async fn read_some(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        self.drain_plaintext_into_buf();
        while self.plaintext_buf.is_empty() {
            if self.conn.wants_write() {
                self.flush_tls_out().await?;
            }
            let n = self.pump_tls_in().await?;
            if n == 0 {
                return Ok(Vec::new());
            }
        }
        let take = max_bytes.min(self.plaintext_buf.len());
        Ok(self.plaintext_buf.drain(..take).collect())
    }

    pub(crate) async fn shutdown(&mut self) {
        let _ = self.io.shutdown().await;
    }
}

pub(crate) enum StreamTransport {
    Plain(TcpStream),
    Tls(Box<TlsTransport>),
    Closed,
}

impl StreamTransport {
    pub(crate) fn is_tls(&self) -> bool {
        matches!(self, Self::Tls(_))
    }

    pub(crate) async fn close(&mut self) {
        match std::mem::replace(self, Self::Closed) {
            Self::Plain(mut io) => {
                let _ = io.shutdown().await;
            }
            Self::Tls(mut tls) => {
                tls.shutdown().await;
            }
            Self::Closed => {}
        }
    }

    pub(crate) async fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Plain(io) => io.write_all(data).await,
            Self::Tls(tls) => tls.write_all(data).await,
            Self::Closed => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "TCP stream is closed",
            )),
        }
    }

    pub(crate) async fn read_some(&mut self, max_bytes: usize) -> io::Result<Vec<u8>> {
        match self {
            Self::Plain(io) => {
                let mut buf = vec![0u8; max_bytes.min(65_536)];
                let n = io.read(&mut buf).await?;
                buf.truncate(n);
                Ok(buf)
            }
            Self::Tls(tls) => tls.read_some(max_bytes.min(65_536)).await,
            Self::Closed => Ok(Vec::new()),
        }
    }
}

enum StreamCmd {
    Write {
        data: Zeroizing<Vec<u8>>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    UpgradeTls {
        config: Arc<ClientConfig>,
        server_name: ServerName<'static>,
        timeout: Duration,
        reply: oneshot::Sender<Result<(), (&'static str, String)>>,
    },
    Close {
        reply: oneshot::Sender<()>,
    },
}

enum ReadItem {
    Data(Vec<u8>),
    TlsBoundary,
    Eof,
    Error(String),
    Fenced,
}

pub(crate) struct ManagedStream {
    pub(crate) peer_host: String,
    pub(crate) peer_port: u16,
    is_tls: Arc<AtomicBool>,
    substitutions: Mutex<SecretSubstitutions>,
    scrubber: Mutex<HttpSecretBoundary>,
    abort_tx: tokio::sync::watch::Sender<bool>,
    cmd_tx: mpsc::UnboundedSender<StreamCmd>,
    read_rx: tokio::sync::Mutex<mpsc::Receiver<ReadItem>>,
    read_buffer: tokio::sync::Mutex<Vec<u8>>,
}

impl ManagedStream {
    pub(crate) fn spawn(
        runtime: &tokio::runtime::Handle,
        peer_host: String,
        peer_port: u16,
        transport: StreamTransport,
    ) -> Arc<Self> {
        let initial_tls = transport.is_tls();
        let is_tls = Arc::new(AtomicBool::new(initial_tls));
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (read_tx, read_rx) = mpsc::channel(64);
        runtime.spawn(run_stream_actor(
            transport,
            Arc::clone(&is_tls),
            cmd_rx,
            read_tx,
            abort_rx,
        ));
        Arc::new(Self {
            peer_host,
            peer_port,
            is_tls,
            substitutions: Mutex::new(SecretSubstitutions::default()),
            scrubber: Mutex::new(HttpSecretBoundary::new("")),
            abort_tx,
            cmd_tx,
            read_rx: tokio::sync::Mutex::new(read_rx),
            read_buffer: tokio::sync::Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn is_tls(&self) -> bool {
        self.is_tls.load(Ordering::SeqCst)
    }

    pub(crate) async fn write_all(&self, raw_bytes: &[u8]) -> Result<(), String> {
        let data = self.substitute_outbound(raw_bytes);
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(StreamCmd::Write { data, reply: tx })
            .map_err(|_| "TCP stream is closed".to_string())?;
        rx.await
            .map_err(|_| "TCP stream closed during write".to_string())?
    }

    pub(crate) async fn upgrade_tls(
        &self,
        config: Arc<ClientConfig>,
        server_name: ServerName<'static>,
        timeout: Duration,
    ) -> Result<(), (&'static str, String)> {
        // Hold both read locks in canonical order (`read_rx` -> `read_buffer`,
        // matching `read_some_cancellable`) across the upgrade so no unread
        // pre-TLS plaintext can ever be handed to the App after STARTTLS completes.
        let mut rx = self.read_rx.lock().await;
        let mut buf = self.read_buffer.lock().await;
        if !buf.is_empty() {
            buf.clear();
            drop(buf);
            drop(rx);
            self.trigger_abort();
            return Err((
                "STARTTLS_BUFFER_NOT_EMPTY",
                "Refusing STARTTLS with unread buffered plaintext".to_string(),
            ));
        }
        while let Ok(item) = rx.try_recv() {
            match item {
                ReadItem::Data(d) if !d.is_empty() => {
                    drop(buf);
                    drop(rx);
                    self.trigger_abort();
                    return Err((
                        "STARTTLS_BUFFER_NOT_EMPTY",
                        "Refusing STARTTLS with unread queued plaintext".to_string(),
                    ));
                }
                ReadItem::Data(_) | ReadItem::TlsBoundary => {}
                ReadItem::Eof | ReadItem::Fenced => {
                    return Err((
                        "STREAM_CLOSED",
                        "TCP stream closed before STARTTLS".to_string(),
                    ));
                }
                ReadItem::Error(err) => {
                    return Err(("IO_ERROR", format!("TCP error before STARTTLS: {err}")));
                }
            }
        }
        let (tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(StreamCmd::UpgradeTls {
                config,
                server_name,
                timeout,
                reply: tx,
            })
            .map_err(|_| ("STREAM_CLOSED", "TCP stream is closed".to_string()))?;
        reply_rx.await.map_err(|_| {
            (
                "STREAM_CLOSED",
                "TCP stream closed during STARTTLS".to_string(),
            )
        })??;
        // Drain up to the FIFO TlsBoundary emitted by the actor right after
        // handshake completion (and before reading any TLS bytes). Any Data
        // item preceding TlsBoundary was pre-TLS plaintext -> fail closed.
        while let Some(item) = rx.recv().await {
            match item {
                ReadItem::TlsBoundary => return Ok(()),
                ReadItem::Data(d) if !d.is_empty() => {
                    drop(buf);
                    drop(rx);
                    self.trigger_abort();
                    return Err((
                        "STARTTLS_BUFFER_NOT_EMPTY",
                        "Refusing STARTTLS with plaintext buffered during upgrade".to_string(),
                    ));
                }
                ReadItem::Data(_) => {}
                ReadItem::Eof | ReadItem::Fenced => {
                    return Err((
                        "STREAM_CLOSED",
                        "TCP stream closed during STARTTLS".to_string(),
                    ));
                }
                ReadItem::Error(err) => {
                    return Err(("IO_ERROR", format!("TCP error during STARTTLS: {err}")));
                }
            }
        }
        Err((
            "STREAM_CLOSED",
            "TCP stream closed during STARTTLS".to_string(),
        ))
    }

    #[cfg(test)]
    pub(crate) async fn read_some(
        &self,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<ReadOutcome, (&'static str, String)> {
        self.read_some_cancellable(max_bytes, timeout, std::future::pending::<()>())
            .await
    }

    pub(crate) async fn read_some_cancellable<F>(
        &self,
        max_bytes: usize,
        timeout: Duration,
        cancel: F,
    ) -> Result<ReadOutcome, (&'static str, String)>
    where
        F: std::future::Future<Output = ()>,
    {
        tokio::pin!(cancel);
        let mut buf = tokio::select! {
            biased;
            _ = &mut cancel => return Err(("CANCELLED", "tcp.read cancelled".to_string())),
            guard = self.read_buffer.lock() => guard,
        };
        if !buf.is_empty() {
            let take = max_bytes.min(buf.len());
            let chunk: Vec<u8> = buf.drain(..take).collect();
            return Ok(ReadOutcome::Data(self.scrub_inbound(chunk)));
        }
        drop(buf);

        let mut rx = tokio::select! {
            biased;
            _ = &mut cancel => return Err(("CANCELLED", "tcp.read cancelled".to_string())),
            guard = self.read_rx.lock() => guard,
        };
        loop {
            let next = tokio::select! {
                biased;
                _ = &mut cancel => return Err(("CANCELLED", "tcp.read cancelled".to_string())),
                res = tokio::time::timeout(timeout, rx.recv()) => res,
            };
            match next {
                Ok(Some(ReadItem::TlsBoundary)) => continue,
                Ok(Some(ReadItem::Data(mut data))) => {
                    if data.len() > max_bytes {
                        let rest = data.split_off(max_bytes);
                        self.read_buffer.lock().await.extend_from_slice(&rest);
                    }
                    return Ok(ReadOutcome::Data(self.scrub_inbound(data)));
                }
                Ok(Some(ReadItem::Eof)) | Ok(None) => return Ok(ReadOutcome::Eof),
                Ok(Some(ReadItem::Fenced)) => {
                    return Err((
                        "STREAM_CLOSED",
                        "Stream was closed by kernel revocation fence".to_string(),
                    ));
                }
                Ok(Some(ReadItem::Error(err))) => {
                    return Err(("IO_ERROR", format!("tcp.read failed: {err}")));
                }
                Err(_) => return Ok(ReadOutcome::TimedOut),
            }
        }
    }

    pub(crate) async fn close(&self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(StreamCmd::Close { reply: tx }).is_ok() {
            let _ = rx.await;
        }
    }

    pub(crate) fn bind_account_secret(
        &self,
        placeholder: &str,
        secret: &str,
        username: Option<&str>,
    ) {
        self.substitutions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register(
                placeholder,
                secret,
                username,
                &self.peer_host,
                self.peer_port,
            );
        let mut scrubber = self
            .scrubber
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scrubber.add(secret);
        if let Some(user) = username.filter(|u| !u.is_empty()) {
            let plain = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .encode(format!("\0{user}\0{secret}").as_bytes()),
            );
            scrubber.add(&plain);
            let basic = Zeroizing::new(
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}")),
            );
            scrubber.add(&basic);
            let oauth = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .encode(format!("user={user}\x01auth=Bearer {secret}\x01\x01").as_bytes()),
            );
            scrubber.add(&oauth);
        }
    }

    pub(crate) fn substitute_outbound(&self, bytes: &[u8]) -> Zeroizing<Vec<u8>> {
        self.substitutions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .apply(bytes)
    }

    pub(crate) fn scrub_inbound(&self, bytes: Vec<u8>) -> Vec<u8> {
        let boundary = self
            .scrubber
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(text) = String::from_utf8(bytes.clone()) {
            let scrubbed = boundary.scrub(&text);
            if scrubbed != text {
                return scrubbed.into_bytes();
            }
        }
        bytes
    }

    pub(crate) fn trigger_abort(&self) {
        let _ = self.abort_tx.send(true);
    }

    /// Immediately clears all Vault secret substitution pairs and aborts the
    /// live TCP/TLS stream when an account binding is revoked or replaced.
    pub(crate) fn fence_account_revocation(&self) {
        self.substitutions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pairs
            .clear();
        self.trigger_abort();
    }
}

#[derive(Debug)]
pub(crate) enum ReadOutcome {
    Data(Vec<u8>),
    Eof,
    TimedOut,
}

async fn run_stream_actor(
    mut transport: StreamTransport,
    is_tls: Arc<AtomicBool>,
    mut cmd_rx: mpsc::UnboundedReceiver<StreamCmd>,
    read_tx: mpsc::Sender<ReadItem>,
    mut abort_rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut eof_sent = false;
    loop {
        if *abort_rx.borrow() {
            transport.close().await;
            let _ = read_tx.try_send(ReadItem::Fenced);
            break;
        }
        tokio::select! {
            biased;
            _ = abort_rx.changed() => {
                transport.close().await;
                let _ = read_tx.try_send(ReadItem::Fenced);
                break;
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    transport.close().await;
                    break;
                };
                match cmd {
                    StreamCmd::Write { data, reply } => {
                        let res = transport.write_all(&data).await.map_err(|e| e.to_string());
                        let _ = reply.send(res);
                    }
                    StreamCmd::UpgradeTls { config, server_name, timeout, reply } => {
                        let plain = match std::mem::replace(&mut transport, StreamTransport::Closed) {
                            StreamTransport::Plain(io) => io,
                            StreamTransport::Tls(tls) => {
                                transport = StreamTransport::Tls(tls);
                                is_tls.store(true, Ordering::SeqCst);
                                let _ = read_tx.send(ReadItem::TlsBoundary).await;
                                let _ = reply.send(Ok(()));
                                continue;
                            }
                            StreamTransport::Closed => {
                                let _ = reply.send(Err(("STREAM_CLOSED", "TCP stream is closed".into())));
                                break;
                            }
                        };
                        match tokio::time::timeout(timeout, TlsTransport::handshake(plain, config, server_name)).await {
                            Ok(Ok(tls)) => {
                                transport = StreamTransport::Tls(Box::new(tls));
                                is_tls.store(true, Ordering::SeqCst);
                                let _ = read_tx.send(ReadItem::TlsBoundary).await;
                                let _ = reply.send(Ok(()));
                            }
                            Ok(Err(err)) => {
                                let _ = reply.send(Err(("TLS_HANDSHAKE_FAILED", format!("STARTTLS failed: {err}"))));
                                break;
                            }
                            Err(_) => {
                                let _ = reply.send(Err(("TLS_HANDSHAKE_TIMEOUT", "STARTTLS handshake timed out".into())));
                                break;
                            }
                        }
                    }
                    StreamCmd::Close { reply } => {
                        transport.close().await;
                        let _ = reply.send(());
                        break;
                    }
                }
            }
            permit = read_tx.reserve(), if !eof_sent => {
                let Ok(permit) = permit else {
                    transport.close().await;
                    break;
                };
                // Wait for inbound data OR an incoming write/upgrade/close command so writes never block!
                tokio::select! {
                    biased;
                    _ = abort_rx.changed() => {
                        drop(permit);
                        transport.close().await;
                        let _ = read_tx.try_send(ReadItem::Fenced);
                        break;
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        drop(permit);
                        let Some(cmd) = maybe_cmd else {
                            transport.close().await;
                            break;
                        };
                        match cmd {
                            StreamCmd::Write { data, reply } => {
                                let res = transport.write_all(&data).await.map_err(|e| e.to_string());
                                let _ = reply.send(res);
                            }
                            StreamCmd::UpgradeTls { config, server_name, timeout, reply } => {
                                let plain = match std::mem::replace(&mut transport, StreamTransport::Closed) {
                                    StreamTransport::Plain(io) => io,
                                    StreamTransport::Tls(tls) => {
                                        transport = StreamTransport::Tls(tls);
                                        is_tls.store(true, Ordering::SeqCst);
                                        let _ = read_tx.send(ReadItem::TlsBoundary).await;
                                        let _ = reply.send(Ok(()));
                                        continue;
                                    }
                                    StreamTransport::Closed => {
                                        let _ = reply.send(Err(("STREAM_CLOSED", "TCP stream is closed".into())));
                                        break;
                                    }
                                };
                                match tokio::time::timeout(timeout, TlsTransport::handshake(plain, config, server_name)).await {
                                    Ok(Ok(tls)) => {
                                        transport = StreamTransport::Tls(Box::new(tls));
                                        is_tls.store(true, Ordering::SeqCst);
                                        let _ = read_tx.send(ReadItem::TlsBoundary).await;
                                        let _ = reply.send(Ok(()));
                                    }
                                    Ok(Err(err)) => {
                                        let _ = reply.send(Err(("TLS_HANDSHAKE_FAILED", format!("STARTTLS failed: {err}"))));
                                        break;
                                    }
                                    Err(_) => {
                                        let _ = reply.send(Err(("TLS_HANDSHAKE_TIMEOUT", "STARTTLS handshake timed out".into())));
                                        break;
                                    }
                                }
                            }
                            StreamCmd::Close { reply } => {
                                transport.close().await;
                                let _ = reply.send(());
                                break;
                            }
                        }
                    }
                    res = transport.read_some(16_384) => {
                        match res {
                            Ok(bytes) if bytes.is_empty() => {
                                permit.send(ReadItem::Eof);
                                eof_sent = true;
                            }
                            Ok(bytes) => {
                                permit.send(ReadItem::Data(bytes));
                            }
                            Err(err) => {
                                permit.send(ReadItem::Error(err.to_string()));
                                eof_sent = true;
                            }
                        }
                    }
                }
            }
        }
    }
}
