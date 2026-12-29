// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! L3 stage 2b (AUDIT2 §4): the worker side of a kernel display lease. Node
//! grants a lease with one of its published frames; the codec thread then sends
//! the following whole frames on the kernel's frame channel and those readbacks
//! never reach Node. MP-11: every retire (Node's retire pipe, the kernel's
//! `retire`, the record's expiry) is applied under this one lock right before
//! each send, so no frame read back after a retire leaves the worker.
use super::below::{Below, Spot};
use super::worker::Auto;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::io::Write;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Frames sent and not yet delivered (the kernel queues at most four).
const IN_FLIGHT: u64 = 2;
/// No damage this long ends a lease, so Node's refiner repairs the frame.
const QUIET: Duration = Duration::from_millis(600);
/// A sent frame the kernel never takes ends the lease.
const STALL: Duration = Duration::from_secs(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    generation: u64,
    /// The display sequence of the frame Node published with this grant.
    sequence: u64,
    /// That frame's codec row sequence: the reference the client holds.
    chain: u64,
    template: Map<String, Value>,
}

struct Lease {
    generation: u64,
    next: u64,
    chain: u64,
    template: Map<String, Value>,
    sent: u64,
    delivered: u64,
    since: Instant,
}

pub(super) struct Direct {
    pub(super) auto: Auto,
    lease: Option<Lease>,
    link: Option<UnixStream>,
    retires: RawFd,
    partial: Vec<u8>,
    incoming: Vec<u8>,
    root: PathBuf,
    /// Lease generations that ended; the main loop tells Node, then reads back for it.
    pub(super) ended: Vec<u64>,
    /// Row 1363: the film below the page of this phone's own screen, and that screen's socket.
    film: Option<(PathBuf, Below)>,
    /// The film got its first picture (`true`) or its screen went away (`false`); the main loop tells Node.
    pub(super) film_news: Option<bool>,
    film_shown: bool,
    /// Pictures shown since Node last asked: a page that shows none of them itself still knows that the film moves.
    film_pictures: u32,
    /// True when a lease ended with an undelivered frame (STALL), so the next encode forces an IDR.
    stalled: bool,
}

/// Row 1363: open (`screen` and `spot`), move (`spot`) or close (neither) the film below the page.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilmRequest {
    pub(super) id: u64,
    #[serde(default)]
    screen: Option<PathBuf>,
    #[serde(default)]
    spot: Option<Spot>,
}

/// Row 1363: Node's permission to show the film until then. A retired generation never shows it again.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilmPermission {
    generation: u64,
    until_ms: f64,
}

/// What the main loop needs to know of the film for its next readback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct FilmState {
    pub(super) showing: bool,
    pub(super) ready: bool,
    pub(super) wants_picture: bool,
}

impl Direct {
    /// `retires` is Node's synchronous retire pipe (non-blocking), or -1: no records.
    pub(super) fn new(retires: RawFd, link: Option<UnixStream>, root: PathBuf) -> Self {
        Self {
            auto: Auto::default(),
            lease: None,
            link,
            retires,
            partial: Vec::new(),
            incoming: Vec::new(),
            root,
            ended: Vec::new(),
            film: None,
            film_news: None,
            film_shown: false,
            film_pictures: 0,
            stalled: false,
        }
    }

    /// Row 1363: answers a film request. A refusal leaves no film; the page keeps today's way.
    pub(super) fn film_request(&mut self, request: FilmRequest, size: (i32, i32)) -> Value {
        // Without the retire pipe nothing could take the film away at once.
        let opened = match (request.screen, request.spot) {
            _ if self.retires < 0 => Err("Row 1363: film below retire pipe".into()),
            (Some(screen), Some(spot)) => self.film_open(screen, size, spot),
            (None, Some(spot)) => self.film_move(size, spot),
            (Some(_), None) => Err("Row 1363: film below place".into()),
            (None, None) => {
                // Off the glass before the answer, not only once the screen notices the closed connection.
                self.film_hide();
                self.film = None;
                return json!({ "film": false });
            }
        };
        match opened {
            Ok(()) => json!({"film": true, "pictures": std::mem::take(&mut self.film_pictures)}),
            Err(reason) => {
                self.film = None;
                let reason: String = reason;
                json!({"film": false, "refused": reason.rsplit("film below ").next()})
            }
        }
    }

    fn film_open(&mut self, screen: PathBuf, size: (i32, i32), spot: Spot) -> Result<(), String> {
        self.film_hide();
        self.film = None;
        self.film_pictures = 0;
        let film = Below::open(&screen, size, spot)?;
        self.film = Some((screen, film));
        Ok(())
    }

    fn film_move(&mut self, size: (i32, i32), spot: Spot) -> Result<(), String> {
        let (screen, film) = self.film.as_mut().ok_or("Row 1363: film below closed")?;
        if film.move_to(spot)? {
            return Ok(());
        }
        let screen = screen.clone();
        self.film_open(screen, size, spot)
    }

    pub(super) fn film_allow(&mut self, permission: FilmPermission, now: f64) {
        self.drain();
        if permission.generation <= self.auto.retired() {
            return;
        }
        self.with_film(|film| film.allow(permission.until_ms, now));
    }

    /// Off the screen when this returns: hidden, or its connection closed.
    pub(super) fn film_hide(&mut self) {
        self.film_shown = false;
        self.with_film(Below::hide);
    }

    /// What the film needs next. The waiting picture goes to the screen here, never after a retire.
    pub(super) fn film_state(&mut self, now: f64) -> FilmState {
        self.drain();
        let state = self.with_film(|film| {
            film.receive()?;
            let showing = film.allowed(now)?;
            let followed = showing && film.follow()?;
            let state = FilmState {
                showing,
                ready: showing && film.ready(),
                wants_picture: showing && film.wants_picture(),
            };
            Ok((state, followed))
        });
        let (state, followed) = state.unwrap_or_default();
        self.film_count(followed);
        state
    }

    /// One readback for the film, refused when a retire or the permission's end came first.
    pub(super) fn film_show(&mut self, picture: &[u8], now: f64) {
        self.drain();
        let shown = self.with_film(|film| Ok(film.allowed(now)? && film.show(picture)?));
        self.film_count(shown == Some(true));
    }

    /// One readback for the film without any copy in this program: `read` writes into the memory the screen shows (see
    /// `Below::fill`). `None`: that way is not there. A retire or an ended permission during `read` still wins.
    pub(super) fn film_read(
        &mut self,
        now: impl Fn() -> f64,
        share: impl FnOnce(RawFd, *mut u8) -> bool,
        read: impl FnOnce(*mut u8, *const u8) -> i32,
    ) -> Option<i32> {
        self.drain();
        let (_, film) = self.film.as_mut()?;
        if !film.written(share) {
            return None;
        }
        let changed = self.with_film(|film| {
            Ok(if film.allowed(now())? {
                film.fill(read)
            } else {
                0
            })
        });
        self.drain();
        let shown = self.with_film(|film| Ok(film.allowed(now())? && film.follow()?));
        self.film_count(shown == Some(true));
        Some(changed.unwrap_or(0))
    }

    fn film_count(&mut self, shown: bool) {
        if shown {
            self.film_pictures = self.film_pictures.saturating_add(1);
            if !std::mem::replace(&mut self.film_shown, true) {
                self.film_news = Some(true);
            }
        }
    }

    pub(super) fn film_fd(&self) -> RawFd {
        self.film.as_ref().map_or(-1, |(_, film)| film.fd())
    }

    /// A screen that fails once is given up: closing its connection removes the film.
    fn with_film<T>(&mut self, act: impl FnOnce(&mut Below) -> Result<T, String>) -> Option<T> {
        let (_, film) = self.film.as_mut()?;
        match act(film) {
            Ok(value) => Some(value),
            Err(_) => {
                self.film = None;
                self.film_news = Some(false);
                None
            }
        }
    }

    pub(super) fn fds(&self) -> [RawFd; 2] {
        [
            self.retires,
            self.link.as_ref().map_or(-1, |l| l.as_raw_fd()),
        ]
    }

    /// Apply every retire Node wrote so far. Node closing the pipe retires all.
    pub(super) fn drain(&mut self) {
        if self.retires < 0 {
            self.auto.retire(u64::MAX);
            return self.end();
        }
        let mut bytes = [0u8; 512];
        loop {
            let read = unsafe { libc::read(self.retires, bytes.as_mut_ptr().cast(), bytes.len()) };
            if read > 0 {
                self.partial.extend_from_slice(&bytes[..read as usize]);
                continue;
            }
            if read == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock
            {
                unsafe { libc::close(self.retires) };
                self.retires = -1;
                self.partial.clear();
                self.auto.retire(u64::MAX);
                self.film_hide();
                return self.end();
            }
            break;
        }
        while let Some(end) = self.partial.iter().position(|b| *b == b'\n') {
            // "7 encoder": only an encoder ended. Any other line, also one nobody knows, takes the film away too.
            let line = std::str::from_utf8(&self.partial[..end]).unwrap_or_default();
            let (number, film_stays) = line
                .strip_suffix(" encoder")
                .map_or((line, false), |number| (number, true));
            let generation = number.parse::<u64>().unwrap_or(u64::MAX);
            let film_stays = film_stays && generation != u64::MAX;
            self.partial.drain(..=end);
            if film_stays {
                self.retire_encoder(generation);
            } else {
                self.retire(generation);
            }
        }
        if self.partial.len() > 64 {
            self.partial.clear();
            self.retire(u64::MAX);
        }
    }

    pub(super) fn retire(&mut self, generation: u64) {
        self.retire_encoder(generation);
        self.film_hide();
    }

    /// Row 1363: an encoder's own end is no reason to doubt the film. It keeps the permission it has, a moment at most,
    /// and Node renews it under a generation of its own. Hiding it here showed the page's open hole for one picture.
    fn retire_encoder(&mut self, generation: u64) {
        self.auto.retire(generation);
        if self
            .lease
            .as_ref()
            .is_some_and(|l| l.generation <= generation)
        {
            self.end();
        }
    }

    /// End the lease: the kernel refuses its generation and Node resumes.
    pub(super) fn end(&mut self) {
        if let Some(lease) = self.lease.take() {
            self.auto.retire(lease.generation);
            self.tell(json!({ "end": lease.generation }));
            self.ended.push(lease.generation);
        }
    }

    fn tell(&mut self, message: Value) {
        if let Some(link) = &mut self.link {
            if link.write_all(format!("{message}\n").as_bytes()).is_err() {
                self.link = None;
            }
        }
    }

    /// Node's grant, valid only for the current record and a connected channel.
    pub(super) fn grant(&mut self, grant: Grant, now: f64) -> Result<(), String> {
        if grant.template.get("kind") != Some(&json!("video"))
            || grant.template.contains_key("protected_regions")
        {
            return Err("MP-11: native lease template".into());
        }
        self.drain();
        if self.link.is_none()
            || self.lease.is_some()
            || self.auto.current(now) != Some(grant.generation)
        {
            self.tell(json!({ "end": grant.generation }));
            self.ended.push(grant.generation);
            return Ok(());
        }
        self.lease = Some(Lease {
            generation: grant.generation,
            next: grant.sequence + 1,
            chain: grant.chain,
            template: grant.template,
            sent: 0,
            delivered: 0,
            since: Instant::now(),
        });
        Ok(())
    }

    /// The generation leased for this readback, or none (Node gets it).
    pub(super) fn leased(&mut self, now: f64) -> Option<u64> {
        let generation = self.lease.as_ref()?.generation;
        if self.auto.current(now) != Some(generation) {
            self.end();
            return None;
        }
        Some(generation)
    }

    /// Credit pacing: hold readbacks while the kernel has frames to take.
    pub(super) fn hold(&mut self, idle: Duration) -> bool {
        let Some(lease) = &self.lease else {
            return false;
        };
        let waiting = lease.sent - lease.delivered;
        if waiting > 0 && lease.since.elapsed() > STALL {
            self.stalled = true;
            self.end();
            return false;
        }
        if waiting == 0 && idle > QUIET {
            self.end();
            return false;
        }
        waiting >= IN_FLIGHT
    }

    pub(super) fn take_stalled(&mut self) -> bool {
        std::mem::take(&mut self.stalled)
    }

    /// The first leased delta must follow the packet the client holds.
    pub(super) fn needs_key(&self, last: Option<u64>) -> bool {
        self.lease.as_ref().is_some_and(|l| last != Some(l.chain))
    }

    /// Kernel messages: `retire` ends the lease, `delivered` returns credit.
    /// Returns the delivered revisions; a closed channel ends the lease.
    pub(super) fn receive(&mut self) -> Vec<u64> {
        let mut delivered = Vec::new();
        let Some(link) = &self.link else {
            return delivered;
        };
        let mut bytes = [0u8; 4096];
        let read = unsafe {
            libc::recv(
                link.as_raw_fd(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if read == 0
            || (read < 0
                && std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock)
        {
            self.link = None;
            if let Some(lease) = self.lease.take() {
                self.auto.retire(lease.generation);
                self.ended.push(lease.generation);
            }
            return delivered;
        }
        if read < 0 {
            return delivered;
        }
        self.incoming.extend_from_slice(&bytes[..read as usize]);
        while let Some(end) = self.incoming.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.incoming.drain(..=end).collect();
            let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(generation) = message["retire"].as_u64() {
                self.retire(generation);
            } else if let (Some(revision), Some(lease)) =
                (message["delivered"].as_u64(), self.lease.as_mut())
            {
                lease.delivered = (lease.delivered + 1).min(lease.sent);
                lease.since = Instant::now();
                delivered.push(revision);
            }
        }
        if self.incoming.len() > 4096 {
            self.incoming.clear();
        }
        delivered
    }

    /// The codec thread's send, after the encode: refused unless the lease,
    /// its record and the codec chain still hold right now.
    pub(super) fn send(&mut self, generation: u64, value: &Value, now: f64) -> bool {
        self.drain();
        let row = &value["stripes"][0];
        let (Some(sequence), Some(packet)) = (row["sequence"].as_u64(), value.get("packet")) else {
            self.end();
            return false;
        };
        let chained = row["key"] == true
            || row["reference_sequence"].as_u64() == self.lease.as_ref().map(|l| l.chain);
        if self.leased(now) != Some(generation) || !packet.is_object() || !chained {
            self.end();
            return false;
        }
        let lease = self.lease.as_mut().unwrap();
        let mut frame = lease.template.clone();
        frame.insert("key".into(), row["key"].clone());
        frame.insert("sequence".into(), json!(lease.next));
        frame.insert("native_packet".into(), packet.clone());
        let message = json!({"frame":frame,"state_generation":generation,"revision":value["revision"],"unprotected":true});
        lease.next += 1;
        lease.chain = sequence;
        lease.sent += 1;
        if lease.sent - lease.delivered == 1 {
            lease.since = Instant::now();
        }
        self.tell(message);
        if self.link.is_none() {
            self.lease = None;
            self.auto.retire(generation);
            self.ended.push(generation);
        }
        true
    }

    /// A leased packet nobody will send; the kernel never names it.
    pub(super) fn discard(&self, value: &Value) {
        if let Some(name) = value.pointer("/packet/name").and_then(Value::as_str) {
            if name.len() == 37
                && name.ends_with(".json")
                && name[..32]
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                let _ = std::fs::remove_file(self.root.join(name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    // Node's stdio "pipe" is a socketpair.
    fn pipe() -> (RawFd, RawFd) {
        let mut fds = [0; 2];
        let kind = libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
        assert_eq!(
            unsafe { libc::socketpair(libc::AF_UNIX, kind, 0, fds.as_mut_ptr()) },
            0
        );
        (fds[0], fds[1])
    }

    fn leased() -> (Direct, RawFd, BufReader<UnixStream>) {
        let (retires, write) = pipe();
        let (worker, kernel) = UnixStream::pair().unwrap();
        let mut direct = Direct::new(retires, Some(worker), PathBuf::from("/nonexistent"));
        direct
            .auto
            .arm(serde_json::from_value(json!({"generation":2,"encoder":"motion","bitrate":8000000,"reduced":false,"until_ms":1e15})).unwrap())
            .unwrap();
        let template = json!({"kind":"video","subscription_id":"s"})
            .as_object()
            .unwrap()
            .clone();
        direct
            .grant(
                Grant {
                    generation: 2,
                    sequence: 10,
                    chain: 40,
                    template,
                },
                1.,
            )
            .unwrap();
        assert_eq!(direct.leased(1.), Some(2));
        (direct, write, BufReader::new(kernel))
    }

    fn encoded(sequence: u64, reference: u64) -> Value {
        json!({"stripes":[{"key":false,"sequence":sequence,"reference_sequence":reference}],"packet":{"name":"p"},"revision":sequence})
    }

    fn line(kernel: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        kernel.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    // MP-11: a retire Node wrote before the send holds, however late the encode.
    #[test]
    fn mp11_no_frame_after_a_retire_leaves_the_worker_even_one_readback_later() {
        let (mut direct, write, mut kernel) = leased();
        assert!(direct.send(2, &encoded(41, 40), 1.));
        let frame = line(&mut kernel);
        assert_eq!(
            (
                &frame["frame"]["sequence"],
                &frame["frame"]["kind"],
                &frame["state_generation"],
                &frame["unprotected"]
            ),
            (&json!(11), &json!("video"), &json!(2), &json!(true))
        );
        // The main loop is inside its next readback when Node retires.
        assert_eq!(unsafe { libc::write(write, b"2\n".as_ptr().cast(), 2) }, 2);
        assert!(
            !direct.send(2, &encoded(42, 41), 1.),
            "the codec thread checks the pipe itself"
        );
        assert_eq!(line(&mut kernel), json!({"end":2}));
        assert_eq!(direct.ended, vec![2]);
        assert!(direct.leased(1.).is_none() && direct.auto.current(1.).is_none());
        unsafe { libc::close(write) };
    }

    // A dropped encode (no packet: an oversized recovery key) is not a frame: the lease ends so
    // Node's exact fallback gets a fresh readback instead of the viewer freezing on a held lease.
    #[test]
    fn a_dropped_encode_ends_the_lease_for_node() {
        let (mut direct, write, mut kernel) = leased();
        assert!(!direct.send(2, &json!({"dropped":true,"revision":41}), 1.));
        assert_eq!(line(&mut kernel), json!({"end":2}));
        assert_eq!(direct.ended, vec![2]);
        assert!(direct.leased(1.).is_none());
        unsafe { libc::close(write) };
    }

    // MP-11: the kernel's retire, record expiry, a closed pipe and a chain break end it too.
    #[test]
    fn mp11_lease_ends_on_kernel_retire_expiry_closed_pipe_and_chain_break() {
        let (mut direct, write, mut kernel) = leased();
        kernel.get_mut().write_all(b"{\"retire\":2}\n").unwrap();
        while direct.lease.is_some() {
            direct.receive();
        }
        assert!(!direct.send(2, &encoded(41, 40), 1.));
        assert_eq!(line(&mut kernel), json!({"end":2}));

        let (mut direct, _write2, _kernel) = leased();
        assert!(
            direct.leased(2e15).is_none(),
            "an expired verdict ends the lease"
        );

        let (mut direct, write3, _kernel) = leased();
        unsafe { libc::close(write3) };
        // A concurrent test's fork may hold the write end until its exec.
        let mut hup = libc::pollfd {
            fd: direct.retires,
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut hup, 1, 5000) }, 1);
        assert!(
            !direct.send(2, &encoded(41, 40), 1.),
            "Node gone: retire all"
        );

        let (mut direct, _write4, _kernel) = leased();
        assert!(direct.needs_key(Some(39)) && !direct.needs_key(Some(40)));
        assert!(
            !direct.send(2, &encoded(41, 39), 1.),
            "a delta off the client's chain"
        );
        unsafe { libc::close(write) };
    }

    // Credit pacing and a grant that cannot hold.
    #[test]
    fn lease_paces_to_delivered_credit_and_refuses_stale_grants() {
        let (mut direct, write, mut kernel) = leased();
        assert!(direct.send(2, &encoded(41, 40), 1.) && direct.send(2, &encoded(42, 41), 1.));
        assert!(
            direct.hold(Duration::ZERO),
            "two frames in flight hold readbacks"
        );
        kernel.get_mut().write_all(b"{\"delivered\":41}\n").unwrap();
        while direct.receive().is_empty() {}
        assert!(!direct.hold(Duration::ZERO));
        let template = json!({"kind":"video"}).as_object().unwrap().clone();
        direct.end();
        direct.ended.clear();
        direct
            .grant(
                Grant {
                    generation: 2,
                    sequence: 1,
                    chain: 1,
                    template: template.clone(),
                },
                1.,
            )
            .unwrap();
        assert!(
            direct.lease.is_none() && direct.ended == vec![2],
            "a retired generation is not leased again"
        );
        let masked = json!({"kind":"video","protected_regions":[]})
            .as_object()
            .unwrap()
            .clone();
        assert!(direct
            .grant(
                Grant {
                    generation: 3,
                    sequence: 1,
                    chain: 1,
                    template: masked
                },
                1.
            )
            .is_err());
        unsafe { libc::close(write) };
    }

    #[test]
    fn quiet_end_preserves_chain_while_stall_marks_reset_needed() {
        let (mut direct, write, _kernel) = leased();
        assert!(direct.send(2, &encoded(41, 40), 1.));
        direct.lease.as_mut().unwrap().delivered = 1;
        assert!(!direct.hold(QUIET + Duration::from_millis(1)));
        assert!(direct.lease.is_none());
        assert!(!direct.take_stalled(), "clean QUIET end leaves DPB intact");
        unsafe { libc::close(write) };

        let (mut direct, write2, _kernel2) = leased();
        assert!(direct.send(2, &encoded(41, 40), 1.));
        direct.lease.as_mut().unwrap().since = Instant::now() - STALL - Duration::from_millis(1);
        assert!(!direct.hold(Duration::ZERO));
        assert!(direct.lease.is_none());
        assert!(
            direct.take_stalled(),
            "undelivered STALL end must force next IDR"
        );
        assert!(!direct.take_stalled());
        unsafe { libc::close(write2) };
    }
}
