// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1363: a film below the page. On a phone whose own screen shows the Browser, the pictures of one page region go
//! straight to that screen: a surface below the page, which shows through wherever the page paints the key colour. No
//! encoder, no web page and no Node in between. The screen program must say that it can do this
//! (`chariox_video_key_v1`); without that sign a person would see a dark hole, so nothing is opened.
//!
//! The film shows new pictures only while Node keeps renewing its permission (`until_ms`). When Node is late the last
//! picture stands still for a moment (`STAND_MS`), then the film is gone; when Node dies this worker ends and the film
//! with it. Everything that makes the film wrong takes it away at once (`hide`).
use std::io::{Error, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Pictures that can be on their way to the glass at once.
const BUFFERS: usize = 3;
/// A screen program that does not answer this long is given up: closing the connection removes the film.
const ANSWER: Duration = Duration::from_millis(400);
/// How long the last permitted picture stays once the permission ran out. Taken away at once it left the page's open hole
/// dark whenever a busy machine renewed late. Nothing new is shown meanwhile.
const STAND_MS: f64 = 700.;
const SIGN: &str = "chariox_video_key_v1";
const NAMESPACE: &str = "chariox-video";
const DISPLAY: u32 = 1;
const REGISTRY: u32 = 2;

/// The hole as the page measures it: `place` (left, top, width, height) in a page of `view` size.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spot {
    pub(super) place: [f64; 4],
    pub(super) view: [f64; 2],
}
impl Spot {
    /// The same place in the screen's own points. The page must fill the screen, or nobody knows where it lies on it.
    /// The film is cut by the page's hole, so it is rounded outwards.
    fn on(&self, screen: (i32, i32)) -> Result<Place, String> {
        let [left, top, width, height] = self.place;
        let within = |value: f64| value.abs() <= 16384.;
        if !self
            .place
            .iter()
            .chain(&self.view)
            .all(|value| within(*value))
            || [width, height, self.view[0], self.view[1]]
                .iter()
                .any(|side| *side < 1.)
        {
            return Err(refused("place"));
        }
        let scale = f64::from(screen.0) / self.view[0];
        if (self.view[1] * scale - f64::from(screen.1)).abs() > 2.5 || !(0.25..=4.).contains(&scale)
        {
            return Err(refused("page not on the whole screen"));
        }
        let start = |at: f64| (at * scale + 0.01).floor() as i32;
        let end = |at: f64| (at * scale - 0.01).ceil() as i32;
        let (x, y) = (start(left), start(top));
        Ok(Place(x, y, end(left + width) - x, end(top + height) - y))
    }
}

/// Where the film lies on the screen, in the screen's own points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place(i32, i32, i32, i32);

struct Pixels {
    address: *mut u8,
    length: usize,
}
// SAFETY: this value alone owns its mapping, and every access goes through the `Below` that holds it.
unsafe impl Send for Pixels {}
impl Drop for Pixels {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address.cast(), self.length) };
    }
}

pub(super) struct Below {
    socket: UnixStream,
    incoming: Vec<u8>,
    next: u32,
    /// Numbers of ended callbacks, to be used again: one is needed per picture.
    spare: Vec<u32>,
    surface: u32,
    layer: u32,
    viewport: u32,
    clear: u32,
    opaque: u32,
    nothing: u32,
    buffers: [u32; BUFFERS],
    busy: [bool; BUFFERS],
    pixels: Pixels,
    memory: OwnedFd,
    /// Whether the Browser's screen writes into this memory itself; unknown until it was asked.
    written: Option<bool>,
    picture: usize,
    size: (i32, i32),
    place: Place,
    output: u32,
    logical: u32,
    /// The size of the screen in its own points.
    screen: Option<(i32, i32)>,
    configured: bool,
    /// The screen has not drawn the last picture yet.
    drawing: Option<u32>,
    /// The next picture, waiting in this buffer until the screen has drawn the one before. A film and the screen never
    /// tick alike: without it a picture that comes a moment early is lost and the screen's next turn stays empty.
    reserve: Option<usize>,
    /// The buffer of the newest picture. It is not written again before the next one is there.
    last: Option<usize>,
    /// The question that is not answered yet.
    asked: Option<u32>,
    showing: bool,
    until_ms: f64,
    /// A picture was left out while the screen was busy; the next free moment needs a fresh one.
    missed: bool,
}

fn refused(what: &str) -> String {
    format!("Row 1363: film below {what}")
}

/// One request: object, opcode and its arguments.
struct Request(Vec<u8>);
impl Request {
    fn new(object: u32, opcode: u16) -> Self {
        let mut bytes = object.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&u32::from(opcode).to_ne_bytes());
        Self(bytes)
    }
    fn uint(mut self, value: u32) -> Self {
        self.0.extend_from_slice(&value.to_ne_bytes());
        self
    }
    fn int(self, value: i32) -> Self {
        self.uint(value as u32)
    }
    fn text(mut self, value: &str) -> Self {
        self = self.uint(value.len() as u32 + 1);
        self.0.extend_from_slice(value.as_bytes());
        self.0.push(0);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        self
    }
    fn finish(mut self) -> Vec<u8> {
        let length = (self.0.len() as u32) << 16;
        for (byte, size) in self.0[4..8].iter_mut().zip(length.to_ne_bytes()) {
            *byte |= size;
        }
        self.0
    }
}

fn word(body: &[u8], index: usize) -> Option<u32> {
    let bytes = body.get(index * 4..index * 4 + 4)?;
    Some(u32::from_ne_bytes(bytes.try_into().ok()?))
}

impl Below {
    /// Opens the film's surface for pictures of `size` at this spot, still hidden. `screen` is the screen program's socket;
    /// it must belong to the user this worker runs as.
    pub(super) fn open(screen: &Path, size: (i32, i32), spot: Spot) -> Result<Self, String> {
        if !(2..=2560).contains(&size.0) || !(2..=2560).contains(&size.1) {
            return Err(refused("picture size"));
        }
        let info = std::fs::metadata(screen).map_err(|_| refused("screen missing"))?;
        if !screen.is_absolute()
            || !info.file_type().is_socket()
            || info.uid() != unsafe { libc::geteuid() }
        {
            return Err(refused("screen owner"));
        }
        let socket = UnixStream::connect(screen).map_err(|_| refused("screen closed"))?;
        socket
            .set_write_timeout(Some(ANSWER))
            .map_err(|_| refused("screen closed"))?;
        let picture = size.0 as usize * size.1 as usize * 4;
        // The last four bytes are the one see-through point of the hidden film.
        let (memory, pixels) = shared(picture * BUFFERS + 4)?;
        let mut film = Self {
            socket,
            incoming: Vec::new(),
            next: REGISTRY + 1,
            spare: Vec::new(),
            surface: 0,
            layer: 0,
            viewport: 0,
            clear: 0,
            opaque: 0,
            nothing: 0,
            buffers: [0; BUFFERS],
            busy: [false; BUFFERS],
            pixels,
            memory,
            written: None,
            picture,
            size,
            place: Place::default(),
            output: 0,
            logical: 0,
            screen: None,
            configured: false,
            drawing: None,
            reserve: None,
            last: None,
            asked: None,
            showing: false,
            until_ms: 0.,
            missed: false,
        };
        film.start(spot)?;
        Ok(film)
    }

    fn id(&mut self) -> u32 {
        self.spare.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        })
    }

    fn start(&mut self, spot: Spot) -> Result<(), String> {
        self.send(Request::new(DISPLAY, 1).uint(REGISTRY))?;
        let mut offered = Vec::new();
        self.answer(&mut offered)?;
        if !offered.iter().any(|(_, name, _)| name == SIGN) {
            return Err(refused("unsupported"));
        }
        // With a second screen nobody knows which one shows the page.
        if offered
            .iter()
            .filter(|(_, name, _)| name == "wl_output")
            .count()
            != 1
        {
            return Err(refused("screens"));
        }
        let bind = |film: &mut Self, name: &str, version: u32| -> Result<u32, String> {
            let (number, _, best) = offered
                .iter()
                .find(|(_, offer, _)| offer == name)
                .ok_or_else(|| refused("unsupported"))?;
            if *best < version {
                return Err(refused("unsupported"));
            }
            let id = film.id();
            film.send(
                Request::new(REGISTRY, 0)
                    .uint(*number)
                    .text(name)
                    .uint(version)
                    .uint(id),
            )?;
            Ok(id)
        };
        let compositor = bind(self, "wl_compositor", 4)?;
        let shm = bind(self, "wl_shm", 1)?;
        let shell = bind(self, "zwlr_layer_shell_v1", 1)?;
        let viewporter = bind(self, "wp_viewporter", 1)?;
        let logical = bind(self, "zxdg_output_manager_v1", 1)?;
        self.output = bind(self, "wl_output", 2)?;
        self.logical = self.id();
        let request = Request::new(logical, 1).uint(self.logical);
        self.send(request.uint(self.output))?;
        self.answer(&mut Vec::new())?;
        self.place = spot.on(self.screen.ok_or_else(|| refused("screens"))?)?;

        let pool = self.id();
        let length = self.pixels.length as i32;
        let request = Request::new(shm, 0).uint(pool).int(length);
        self.send_with(request, true)?;
        let (w, h) = self.size;
        for index in 0..BUFFERS {
            self.buffers[index] = self.id();
            let offset = (index * self.picture) as i32;
            let request = Request::new(pool, 0).uint(self.buffers[index]).int(offset);
            self.send(request.int(w).int(h).int(w * 4).uint(1))?; // XRGB8888
        }
        self.clear = self.id();
        let offset = (BUFFERS * self.picture) as i32;
        let request = Request::new(pool, 0).uint(self.clear).int(offset);
        self.send(request.int(1).int(1).int(4).uint(0))?; // ARGB8888

        self.surface = self.id();
        self.send(Request::new(compositor, 0).uint(self.surface))?;
        self.nothing = self.id();
        self.send(Request::new(compositor, 1).uint(self.nothing))?;
        self.opaque = self.id();
        self.send(Request::new(compositor, 1).uint(self.opaque))?;
        self.layer = self.id();
        let request = Request::new(shell, 0).uint(self.layer).uint(self.surface);
        self.send(request.uint(0).uint(1).text(NAMESPACE))?; // any output, the layer below the windows
        self.viewport = self.id();
        let request = Request::new(viewporter, 1).uint(self.viewport);
        self.send(request.uint(self.surface))?;

        let Place(_, _, width, height) = self.place;
        self.send(Request::new(self.layer, 0).int(width).int(height))?;
        self.send(Request::new(self.layer, 1).uint(1 | 4))?; // top and left
        self.send(Request::new(self.layer, 2).int(-1))?; // makes no room for itself
        self.margins()?;
        // Touches go to the page, never to the film.
        self.send(Request::new(self.surface, 5).uint(self.nothing))?;
        let request = Request::new(self.opaque, 1).int(0).int(0);
        self.send(request.int(width).int(height))?;
        self.send(Request::new(self.viewport, 2).int(width).int(height))?;
        self.commit()?;
        let end = Instant::now() + ANSWER;
        while !self.configured {
            self.wait(end)?;
        }
        self.clear()?;
        self.answer(&mut Vec::new())
    }

    fn margins(&mut self) -> Result<(), String> {
        let Place(left, top, _, _) = self.place;
        self.send(Request::new(self.layer, 3).int(top).int(0).int(0).int(left))
    }

    fn commit(&mut self) -> Result<(), String> {
        self.send(Request::new(self.surface, 6))
    }

    /// The see-through point instead of a picture.
    fn clear(&mut self) -> Result<(), String> {
        let request = Request::new(self.surface, 1).uint(self.clear);
        self.send(request.int(0).int(0))?;
        self.send(Request::new(self.surface, 4).uint(self.nothing))?;
        let request = Request::new(self.surface, 9).int(0).int(0);
        self.send(request.int(1).int(1))?;
        self.commit()
    }

    pub(super) fn fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }

    /// Drops a queued picture that was never shown, freeing its buffer and clearing `last` if it pointed there.
    fn drop_reserve(&mut self) {
        if let Some(index) = self.reserve.take() {
            self.busy[index] = false;
            if self.last == Some(index) {
                self.last = None;
            }
        }
    }

    /// Node's permission to show the film until then. It only ever comes from Node; nothing here extends it.
    pub(super) fn allow(&mut self, until_ms: f64, now: f64) -> Result<(), String> {
        // No permission may outlive a hanging Node by more than a moment.
        if !until_ms.is_finite() || until_ms > now + 1000. {
            return Err(refused("permission"));
        }
        // Pictures were left out while the film was hidden or stood still.
        if !self.showing || now >= self.until_ms {
            self.drop_reserve();
            self.missed = true;
        }
        self.showing = true;
        self.until_ms = until_ms;
        Ok(())
    }

    /// Whether pictures may be shown right now. Without a permission the last one stands still, then the film goes.
    pub(super) fn allowed(&mut self, now: f64) -> Result<bool, String> {
        if self.showing && now >= self.until_ms + STAND_MS {
            self.hide()?;
        }
        if self.showing && now >= self.until_ms {
            self.drop_reserve();
        }
        Ok(self.showing && now < self.until_ms)
    }

    /// Takes the film away and returns once the screen program has done it.
    pub(super) fn hide(&mut self) -> Result<(), String> {
        self.until_ms = 0.;
        self.missed = false;
        if let Some(index) = self.reserve.take() {
            self.busy[index] = false;
        }
        self.last = None;
        if !std::mem::take(&mut self.showing) {
            return Ok(());
        }
        self.clear()?;
        self.answer(&mut Vec::new())
    }

    /// Moves the film; its size stays. `false`: another size needs a new surface.
    pub(super) fn move_to(&mut self, spot: Spot) -> Result<bool, String> {
        let mut place = spot.on(self.screen.ok_or_else(|| refused("screens"))?)?;
        // Rounding outwards can make the same film one point smaller at another place; the larger one still covers it.
        if !(0..=1).contains(&(self.place.2 - place.2))
            || !(0..=1).contains(&(self.place.3 - place.3))
        {
            return Ok(false);
        }
        (place.2, place.3) = (self.place.2, self.place.3);
        if place != self.place {
            self.place = place;
            self.margins()?;
            self.commit()?;
        }
        Ok(true)
    }

    /// There is room for a picture: on the screen's next turn, or for the turn after it.
    pub(super) fn ready(&self) -> bool {
        self.showing && self.room().is_some()
    }

    fn room(&self) -> Option<usize> {
        let free = |index: &usize| !self.busy[*index] && self.last != Some(*index);
        (0..BUFFERS).find(|index| self.reserve.is_none() && free(index))
    }

    /// Asks once, through `share`, whether the Browser's screen can write into the film's memory itself.
    pub(super) fn written(&mut self, share: impl FnOnce(RawFd, *mut u8) -> bool) -> bool {
        let (memory, address) = (self.memory.as_raw_fd(), self.pixels.address);
        *self.written.get_or_insert_with(|| share(memory, address))
    }

    /// Lets `read` write the current picture straight into its place, with the picture before (or null) to compare: above
    /// 0 it is another one and waits for `follow`, 0 the same, below 0 the source is gone.
    pub(super) fn fill(&mut self, read: impl FnOnce(*mut u8, *const u8) -> i32) -> i32 {
        if !self.showing {
            return 0;
        }
        let Some(index) = self.room() else {
            self.missed = true;
            return 0;
        };
        let place = |index: usize| unsafe { self.pixels.address.add(index * self.picture) };
        let last = self.last.map_or(std::ptr::null_mut(), place);
        let changed = read(place(index), last);
        if changed > 0 {
            self.keep(index);
        } else if changed == 0 {
            self.missed = false;
        }
        changed
    }

    fn keep(&mut self, index: usize) {
        self.busy[index] = true;
        self.missed = false;
        (self.reserve, self.last) = (Some(index), Some(index));
    }

    /// There is room, and the film still lacks the current picture.
    pub(super) fn wants_picture(&self) -> bool {
        self.missed && self.ready()
    }

    /// Takes one picture (BGRX), or notes that one was left out while there was no room. `true`: the screen has it already;
    /// otherwise `follow` hands it over once the screen has drawn the one before.
    pub(super) fn show(&mut self, picture: &[u8]) -> Result<bool, String> {
        if picture.len() != self.picture {
            return Err(refused("picture size"));
        }
        if !self.showing {
            return Ok(false);
        }
        let Some(index) = self.room() else {
            self.missed = true;
            return Ok(false);
        };
        unsafe {
            std::ptr::copy_nonoverlapping(
                picture.as_ptr(),
                self.pixels.address.add(index * self.picture),
                self.picture,
            );
        }
        self.keep(index);
        self.follow()
    }

    /// Hands the waiting picture to the screen if its turn has come (`true`). Only for a film that is still allowed.
    pub(super) fn follow(&mut self) -> Result<bool, String> {
        if !self.showing || self.drawing.is_some() {
            return Ok(false);
        }
        let Some(index) = self.reserve.take() else {
            return Ok(false);
        };
        let callback = self.id();
        self.drawing = Some(callback);
        self.send(Request::new(self.surface, 3).uint(callback))?;
        let request = Request::new(self.surface, 1).uint(self.buffers[index]);
        self.send(request.int(0).int(0))?;
        self.send(Request::new(self.surface, 4).uint(self.opaque))?;
        let request = Request::new(self.surface, 9).int(0).int(0);
        self.send(request.int(self.size.0).int(self.size.1))?;
        self.commit()?;
        Ok(true)
    }

    /// Everything the screen program said so far. An error means the connection is of no more use; dropping it removes
    /// the film.
    pub(super) fn receive(&mut self) -> Result<(), String> {
        self.read(&mut Vec::new())
    }

    /// Waits until the screen program has done everything asked so far.
    fn answer(&mut self, offered: &mut Vec<(u32, String, u32)>) -> Result<(), String> {
        let id = self.id();
        self.asked = Some(id);
        self.send(Request::new(DISPLAY, 0).uint(id))?;
        let end = Instant::now() + ANSWER;
        while self.asked.is_some() {
            self.poll(end)?;
            self.read(offered)?;
        }
        Ok(())
    }

    fn wait(&mut self, end: Instant) -> Result<(), String> {
        self.poll(end)?;
        self.receive()
    }

    fn poll(&self, end: Instant) -> Result<(), String> {
        let left = end.saturating_duration_since(Instant::now());
        let mut fd = libc::pollfd {
            fd: self.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        match unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) } {
            0 => Err(refused("screen silent")),
            n if n < 0 && Error::last_os_error().kind() != ErrorKind::Interrupted => {
                Err(refused("screen closed"))
            }
            _ => Ok(()),
        }
    }

    fn read(&mut self, offered: &mut Vec<(u32, String, u32)>) -> Result<(), String> {
        let mut bytes = [0u8; 4096];
        loop {
            let read = unsafe {
                libc::recv(
                    self.fd(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if read > 0 {
                self.incoming.extend_from_slice(&bytes[..read as usize]);
                continue;
            }
            if read < 0 {
                match Error::last_os_error().kind() {
                    ErrorKind::WouldBlock => break,
                    ErrorKind::Interrupted => continue,
                    _ => {}
                }
            }
            return Err(refused("screen closed"));
        }
        let mut at = 0;
        while let Some(head) = word(&self.incoming[at..], 1) {
            let length = (head >> 16) as usize;
            if length < 8 || !length.is_multiple_of(4) {
                return Err(refused("screen protocol"));
            }
            if self.incoming.len() - at < length {
                break;
            }
            let object = word(&self.incoming[at..], 0).unwrap_or(0);
            let body = self.incoming[at + 8..at + length].to_vec();
            at += length;
            self.event(object, head as u16, &body, offered)?;
        }
        self.incoming.drain(..at);
        Ok(())
    }

    fn event(
        &mut self,
        object: u32,
        opcode: u16,
        body: &[u8],
        offered: &mut Vec<(u32, String, u32)>,
    ) -> Result<(), String> {
        let bad = || refused("screen protocol");
        match (object, opcode) {
            (DISPLAY, 0) => return Err(refused("screen refused")),
            (DISPLAY, 1) => self.spare.extend(word(body, 0)),
            (REGISTRY, 0) => {
                let length = word(body, 1).ok_or_else(bad)? as usize;
                let text = body.get(8..8 + length).ok_or_else(bad)?;
                let name = text.strip_suffix(b"\0").ok_or_else(bad)?;
                let version = word(body, 2 + length.div_ceil(4)).ok_or_else(bad)?;
                offered.push((
                    word(body, 0).ok_or_else(bad)?,
                    String::from_utf8_lossy(name).into_owned(),
                    version,
                ));
            }
            // A turned screen or another size: the page and the film no longer fit together.
            (output, 0) if output == self.output => {
                let mut at = 5; // after the position, the size in millimetres and the subpixels
                for _ in 0..2 {
                    at += 1 + (word(body, at).ok_or_else(bad)? as usize).div_ceil(4);
                }
                if word(body, at).ok_or_else(bad)? != 0 {
                    return Err(refused("screen turned"));
                }
            }
            (logical, 1) if logical == self.logical => {
                let side = |index| word(body, index).map(|side| side as i32).ok_or_else(bad);
                let size = (side(0)?, side(1)?);
                if size.0 < 1 || size.1 < 1 || self.screen.is_some_and(|known| known != size) {
                    return Err(refused("screen turned"));
                }
                self.screen = Some(size);
            }
            // The place's size is ours; the screen program only wants its number back.
            (layer, 0) if layer == self.layer => {
                let serial = word(body, 0).ok_or_else(bad)?;
                self.send(Request::new(self.layer, 6).uint(serial))?;
                self.configured = true;
            }
            (layer, 1) if layer == self.layer => return Err(refused("screen closed")),
            (id, 0) if self.drawing == Some(id) => self.drawing = None,
            (id, 0) if self.asked == Some(id) => self.asked = None,
            (id, 0) => {
                if let Some(index) = self.buffers.iter().position(|buffer| *buffer == id) {
                    self.busy[index] = false;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn send(&mut self, request: Request) -> Result<(), String> {
        self.send_with(request, false)
    }

    /// `file`: the memory of the pictures goes along.
    fn send_with(&mut self, request: Request, file: bool) -> Result<(), String> {
        let bytes = request.finish();
        let mut sent = 0;
        while sent < bytes.len() {
            let mut part = libc::iovec {
                iov_base: bytes[sent..].as_ptr().cast_mut().cast(),
                iov_len: bytes.len() - sent,
            };
            let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
            message.msg_iov = &mut part;
            message.msg_iovlen = 1;
            let mut control = [0u64; 4]; // aligned room for one file
            if file && sent == 0 {
                unsafe {
                    message.msg_control = control.as_mut_ptr().cast();
                    message.msg_controllen = libc::CMSG_SPACE(4) as _;
                    let head = libc::CMSG_FIRSTHDR(&message);
                    (*head).cmsg_level = libc::SOL_SOCKET;
                    (*head).cmsg_type = libc::SCM_RIGHTS;
                    (*head).cmsg_len = libc::CMSG_LEN(4) as _;
                    libc::CMSG_DATA(head)
                        .cast::<RawFd>()
                        .write_unaligned(self.memory.as_raw_fd());
                }
            }
            let wrote = unsafe { libc::sendmsg(self.fd(), &message, libc::MSG_NOSIGNAL) };
            if wrote < 0 {
                if Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(refused("screen closed"));
            }
            sent += wrote as usize;
        }
        Ok(())
    }
}

fn shared(length: usize) -> Result<(OwnedFd, Pixels), String> {
    let failed = || refused("memory");
    let fd = unsafe { libc::memfd_create(c"chariox-film".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(failed());
    }
    let file = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::ftruncate(fd, length as libc::off_t) } != 0 {
        return Err(failed());
    }
    let address = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            length,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    if address == libc::MAP_FAILED {
        return Err(failed());
    }
    let address = address.cast();
    Ok((file, Pixels { address, length }))
}

#[cfg(test)]
#[path = "below_tests.rs"]
mod tests;
