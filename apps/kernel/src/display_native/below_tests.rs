// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1363: the film below the page against a stand-in for the phone's screen program.
use super::*;
use crate::display_native::direct::{Direct, FilmState};
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;

const PLACE: Place = Place(0, 162, 540, 304);
/// The same place as the page measures it: its points are 1.25 times the screen's.
const SPOT: Spot = Spot {
    place: [0., 130.2, 432., 242.4],
    view: [432., 912.],
};
const SIZE: (i32, i32) = (4, 2);
/// The phone's screen in its own points.
const POINTS: [u32; 2] = [540, 1140];

/// What a person would see of the film: nothing yet, nothing (hidden) or one picture.
#[derive(Debug, PartialEq)]
enum Glass {
    Clear,
    Picture(Vec<u8>),
}
enum Order {
    Turn,
    /// The screen draws: the picture before is given back and the next one may come. It reports when it has said so.
    Draw(Sender<()>),
    Silence,
}

struct Screen {
    seen: Receiver<Glass>,
    places: Receiver<Place>,
    orders: Sender<Order>,
    path: std::path::PathBuf,
    ended: JoinHandle<Vec<String>>,
}

impl Screen {
    /// The screen draws; its answer waits in the film's socket when this returns.
    fn draws(&self) {
        let (said, answer) = channel();
        self.orders.send(Order::Draw(said)).unwrap();
        answer.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

fn event(socket: &mut UnixStream, object: u32, opcode: u16, words: &[u32]) {
    let mut request = Request::new(object, opcode);
    for value in words {
        request = request.uint(*value);
    }
    let _ = socket.write_all(&request.finish());
}

/// What the screen says about how it is held.
fn turned(output: u32, transform: u32) -> Vec<u8> {
    let mut held = Request::new(output, 0);
    for value in [0, 0, 68, 145, 0] {
        held = held.uint(value);
    }
    held.text("OnePlus").text("6").uint(transform).finish()
}

/// Reads what the film asks for and one file, if there is one.
fn requests(socket: &UnixStream, files: &mut Vec<OwnedFd>) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; 65536];
    let mut part = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 8];
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut part;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control) as _;
    let read = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut message, libc::MSG_DONTWAIT) };
    if read < 0 {
        return Some(Vec::new());
    }
    if read == 0 {
        return None;
    }
    let head = unsafe { libc::CMSG_FIRSTHDR(&message) };
    if !head.is_null() {
        let file = unsafe { libc::CMSG_DATA(head).cast::<RawFd>().read_unaligned() };
        files.push(unsafe { OwnedFd::from_raw_fd(file) });
    }
    bytes.truncate(read as usize);
    Some(bytes)
}

fn text(body: &[u8], index: usize) -> String {
    let length = word(body, index).unwrap() as usize;
    let start = index * 4 + 4;
    String::from_utf8(body[start..start + length - 1].to_vec()).unwrap()
}

/// A screen program that offers `globals`. It checks every request against the protocol it knows.
fn screen(globals: &'static [(&'static str, u32)]) -> (Dir, Screen) {
    let dir = Dir::new();
    let path = dir.0.join("wayland-0");
    let listener = UnixListener::bind(&path).unwrap();
    let (see, seen) = channel();
    let (put, places) = channel();
    let (orders, order) = channel();
    let ended = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut kinds: HashMap<u32, String> = HashMap::from([(1, "wl_display".into())]);
        let (mut files, mut buffers) = (Vec::new(), HashMap::new());
        let (mut incoming, mut notes) = (Vec::new(), Vec::new());
        let (mut attached, mut callback, mut callbacks) = (0, None, Vec::new());
        let (mut held, mut configured, mut silent) = (Vec::new(), false, false);
        let (mut margin, mut size) = ((0, 0), (0, 0));
        loop {
            match order.try_recv() {
                Ok(Order::Draw(said)) => {
                    for id in callbacks.drain(..) {
                        event(&mut socket, id, 0, &[7]);
                        event(&mut socket, 1, 1, &[id]);
                        kinds.remove(&id);
                    }
                    while held.len() > 1 {
                        event(&mut socket, held.remove(0), 0, &[]);
                    }
                    let _ = said.send(());
                }
                Ok(Order::Turn) => {
                    let output = kinds.iter().find(|(_, kind)| *kind == "wl_output").unwrap();
                    socket.write_all(&turned(*output.0, 1)).unwrap();
                }
                Ok(Order::Silence) => silent = true,
                Err(_) => {}
            }
            let Some(bytes) = requests(&socket, &mut files) else {
                return notes;
            };
            if bytes.is_empty() || silent {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            incoming.extend_from_slice(&bytes);
            while let Some(head) = word(&incoming, 1) {
                let length = (head >> 16) as usize;
                if incoming.len() < length {
                    break;
                }
                let message: Vec<u8> = incoming.drain(..length).collect();
                let (object, body) = (word(&message, 0).unwrap(), &message[8..]);
                let int = |index: usize| word(body, index).unwrap() as i32;
                let id = |index: usize| word(body, index).unwrap();
                let kind = kinds.get(&object).expect("an unknown object").clone();
                let mut new = |id: u32, kind: &str| {
                    assert!(kinds.insert(id, kind.into()).is_none(), "{id} is in use");
                };
                match (kind.as_str(), head as u16) {
                    ("wl_display", 0) => {
                        event(&mut socket, id(0), 0, &[1]);
                        event(&mut socket, 1, 1, &[id(0)]);
                    }
                    ("wl_display", 1) => {
                        new(id(0), "wl_registry");
                        for (number, (name, version)) in globals.iter().enumerate() {
                            let offer = Request::new(id(0), 0).uint(number as u32);
                            let bytes = offer.text(name).uint(*version).finish();
                            socket.write_all(&bytes).unwrap();
                        }
                    }
                    ("wl_registry", 0) => {
                        let name = text(body, 1);
                        new(word(body, body.len() / 4 - 1).unwrap(), &name);
                        if name == "wl_shm" {
                            let shm = word(body, body.len() / 4 - 1).unwrap();
                            event(&mut socket, shm, 0, &[1]);
                        }
                        if name == "wl_output" {
                            let output = word(body, body.len() / 4 - 1).unwrap();
                            socket.write_all(&turned(output, 0)).unwrap();
                            event(&mut socket, output, 1, &[1, 1080, 2280, 60000]);
                            event(&mut socket, output, 2, &[]);
                        }
                    }
                    ("wl_shm", 0) => new(id(0), "pool"),
                    ("pool", 0) => {
                        new(id(0), "buffer");
                        assert_eq!(int(4), int(2) * 4);
                        buffers.insert(id(0), (int(1), int(2) * int(3) * 4, id(5)));
                    }
                    ("wl_compositor", 0) => new(id(0), "surface"),
                    ("wl_compositor", 1) => new(id(0), "region"),
                    ("region", 1) => assert_eq!((int(2), int(3)), (PLACE.2, PLACE.3)),
                    ("zwlr_layer_shell_v1", 0) => {
                        new(id(0), "layer");
                        notes.push(format!("layer {} {}", id(3), text(body, 4)));
                    }
                    ("zxdg_output_manager_v1", 1) => {
                        new(id(0), "logical");
                        assert_eq!(kinds[&id(1)], "wl_output");
                        event(&mut socket, id(0), 0, &[0, 0]);
                        event(&mut socket, id(0), 1, &POINTS);
                    }
                    ("wp_viewporter", 1) => new(id(0), "viewport"),
                    ("viewport", 2) => assert_eq!((int(0), int(1)), (PLACE.2, PLACE.3)),
                    ("layer", 0) => size = (int(0), int(1)),
                    ("layer", 1) => assert_eq!(id(0), 5),
                    ("layer", 2) => assert_eq!(int(0), -1),
                    ("layer", 3) => margin = (int(3), int(0)),
                    ("layer", 6) => configured = true,
                    ("surface", 1) => attached = id(0),
                    ("surface", 3) => {
                        new(id(0), "callback");
                        callback = Some(id(0));
                    }
                    ("surface", 4 | 9) => {}
                    ("surface", 5) => assert_eq!(kinds[&id(0)], "region"),
                    ("surface", 6) => {
                        put.send(Place(margin.0, margin.1, size.0, size.1)).unwrap();
                        callbacks.extend(callback.take());
                        if attached == 0 {
                            let layer = kinds.iter().find(|(_, kind)| *kind == "layer").unwrap();
                            event(&mut socket, *layer.0, 0, &[3, size.0 as u32, 304]);
                            continue;
                        }
                        assert!(configured, "a picture before the screen gave its number");
                        let (offset, length, format) = buffers[&attached];
                        let file: &OwnedFd = &files[0];
                        let mut picture = vec![0u8; length as usize];
                        let read = unsafe {
                            libc::pread(
                                file.as_raw_fd(),
                                picture.as_mut_ptr().cast(),
                                picture.len(),
                                offset.into(),
                            )
                        };
                        assert_eq!(read, length as isize);
                        if held.last() != Some(&attached) {
                            assert!(
                                format == 0 || !held.contains(&attached),
                                "a picture still on the glass"
                            );
                            held.push(attached);
                        }
                        see.send(if format == 0 {
                            assert_eq!(picture, [0; 4]);
                            Glass::Clear
                        } else {
                            Glass::Picture(picture)
                        })
                        .unwrap();
                    }
                    (kind, opcode) => panic!("unexpected request {kind} {opcode}"),
                }
            }
        }
    });
    let screen = Screen {
        seen,
        places,
        orders,
        path,
        ended,
    };
    (dir, screen)
}

struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Self {
        let name = format!("chariox-below-{:032x}", rand::random::<u128>());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PHONE: &[(&str, u32)] = &[
    ("wl_compositor", 6),
    ("wl_shm", 1),
    ("zwlr_layer_shell_v1", 4),
    ("wp_viewporter", 1),
    ("wl_output", 4),
    ("zxdg_output_manager_v1", 3),
    (SIGN, 1),
];
const TWO: &[(&str, u32)] = &[("wl_output", 4), ("wl_output", 4), (SIGN, 1)];
const UNCHANGED: &[(&str, u32)] = &[
    ("wl_compositor", 6),
    ("wl_shm", 1),
    ("zwlr_layer_shell_v1", 4),
    ("wp_viewporter", 1),
    ("wl_output", 4),
    ("zxdg_output_manager_v1", 3),
];

fn next(screen: &Screen) -> Glass {
    screen.seen.recv_timeout(Duration::from_secs(5)).unwrap()
}
fn nothing_new(screen: &Screen) {
    let seen = screen.seen.recv_timeout(Duration::from_millis(50));
    assert!(seen.is_err(), "{seen:?}");
}
fn picture(shade: u8) -> Vec<u8> {
    vec![shade; (SIZE.0 * SIZE.1 * 4) as usize]
}
/// Lets the screen draw and waits until the film knows it.
fn draw(film: &mut Below, screen: &Screen) {
    screen.draws();
    let end = Instant::now() + Duration::from_secs(5);
    while film.drawing.is_some() {
        film.wait(end).unwrap();
    }
}

#[test]
fn row1363_a_screen_that_cannot_show_a_film_below_the_page_never_gets_one() {
    let (_dir, screen) = screen(UNCHANGED);
    let refusal = Below::open(&screen.path, SIZE, SPOT).err().unwrap();
    assert!(refusal.ends_with("unsupported"), "{refusal}");
    // The page keeps today's way; no surface was ever asked for.
    assert_eq!(screen.ended.join().unwrap(), Vec::<String>::new());
}

#[test]
fn row1363_the_film_lies_below_the_page_and_stays_hidden_without_permission() {
    let (_dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    assert_eq!(next(&screen), Glass::Clear);
    film.show(&picture(1)).unwrap();
    assert!(!film.ready() && !film.wants_picture() && !film.allowed(0.).unwrap());
    nothing_new(&screen);
    assert_eq!(screen.places.try_iter().last(), Some(PLACE));
    drop(film);
    assert_eq!(screen.ended.join().unwrap(), ["layer 1 chariox-video"]);
}

#[test]
fn row1363_each_picture_waits_until_the_screen_has_drawn_the_one_before() {
    let (_dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    assert_eq!(next(&screen), Glass::Clear);
    film.allow(1500., 1000.).unwrap();
    assert!(film.wants_picture());
    film.show(&picture(1)).unwrap();
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
    // The screen is busy: the next one waits for its turn, and the one after it is left out.
    assert!(film.ready());
    assert_eq!(film.show(&picture(2)), Ok(false));
    assert!(!film.ready() && !film.wants_picture());
    assert_eq!(film.show(&picture(3)), Ok(false));
    assert_eq!(film.follow(), Ok(false));
    nothing_new(&screen);
    draw(&mut film, &screen);
    assert_eq!(film.follow(), Ok(true));
    assert_eq!(next(&screen), Glass::Picture(picture(2)));
    // Now there is room again, and the film asks for the picture it lacks.
    assert!(film.wants_picture());
    for shade in 4..12 {
        draw(&mut film, &screen);
        assert_eq!(film.wants_picture(), shade == 4);
        assert_eq!(film.show(&picture(shade)), Ok(true));
        assert_eq!(next(&screen), Glass::Picture(picture(shade)));
    }
    // Ended callbacks give their numbers back.
    assert!(film.next < 40, "{}", film.next);
}

#[test]
fn row1363_a_picture_that_comes_early_fills_the_screens_next_turn() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, mut node) = worker(&screen);
    allow(&mut direct, 1);
    let turn = |direct: &mut Direct| {
        screen.draws();
        direct.film_state(1000.)
    };
    direct.film_show(&picture(1), 1000.);
    // Two pictures within one turn of the screen, none in the next: both are seen, each on a turn of its own.
    for shade in (2..10).step_by(2) {
        assert_eq!(next(&screen), Glass::Picture(picture(shade - 1)));
        assert!(direct.film_state(1000.).ready);
        direct.film_show(&picture(shade), 1000.);
        assert!(!direct.film_state(1000.).ready);
        nothing_new(&screen);
        assert!(turn(&mut direct).ready);
        assert_eq!(next(&screen), Glass::Picture(picture(shade)));
        assert!(turn(&mut direct).ready);
        direct.film_show(&picture(shade + 1), 1000.);
    }
    assert_eq!(next(&screen), Glass::Picture(picture(9)));
    let same = json!({"id": 2, "spot": {"place": SPOT.place, "view": SPOT.view}});
    let answer = direct.film_request(serde_json::from_value(same).unwrap(), SIZE);
    assert_eq!(answer, json!({"film": true, "pictures": 9}));
    // A picture that waits when Node takes the film back is never seen, not even when the film comes again.
    direct.film_show(&picture(10), 1000.);
    node.write_all(b"1\n").unwrap();
    assert_eq!(turn(&mut direct), FilmState::default());
    assert_eq!(next(&screen), Glass::Clear);
    allow(&mut direct, 2);
    assert!(turn(&mut direct).wants_picture);
    nothing_new(&screen);
    // The same when the permission runs out: the last picture stands still for STAND_MS, then the film goes.
    direct.film_show(&picture(11), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(11)));
    direct.film_show(&picture(12), 1000.);
    screen.draws();
    assert_eq!(direct.film_state(1500.), FilmState::default());
    nothing_new(&screen);
    assert_eq!(direct.film_state(2200.), FilmState::default());
    assert_eq!(next(&screen), Glass::Clear);
    nothing_new(&screen);
}

#[test]
fn row1363_a_late_renewal_does_not_show_a_picture_waiting_from_before_permission_ended() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, _node) = worker(&screen);
    allow(&mut direct, 1);
    direct.film_show(&picture(11), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(11)));
    direct.film_show(&picture(12), 1000.);
    screen.draws();
    // Permission ran out: picture 11 stands still, and waiting picture 12 is dropped instead of shown.
    assert_eq!(direct.film_state(1500.), FilmState::default());
    nothing_new(&screen);
    // Late renewal arrives within STAND_MS: the dropped picture 12 must not appear on the glass.
    let again = json!({"generation": 1, "until_ms": 1900.0});
    direct.film_allow(serde_json::from_value(again).unwrap(), 1650.);
    let film = direct.film_state(1650.);
    assert!(film.showing && film.ready && film.wants_picture);
    nothing_new(&screen);
    direct.film_show(&picture(13), 1650.);
    assert_eq!(next(&screen), Glass::Picture(picture(13)));
    // Even if renewal arrives without an intermediate film_state tick after expiry, the old reserve is dropped.
    direct.film_show(&picture(14), 1650.);
    screen.draws();
    let later = json!({"generation": 1, "until_ms": 2400.0});
    direct.film_allow(serde_json::from_value(later).unwrap(), 2000.);
    let film = direct.film_state(2000.);
    assert!(film.showing && film.ready && film.wants_picture);
    nothing_new(&screen);
    direct.film_show(&picture(15), 2000.);
    assert_eq!(next(&screen), Glass::Picture(picture(15)));
}

#[test]
fn row1363_the_browsers_screen_writes_a_picture_where_the_glass_shows_it() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, mut node) = worker(&screen);
    allow(&mut direct, 1);
    let length = picture(0).len();
    // Stands in for the X server: it writes through the file, as another program with the same memory does.
    let memory = std::cell::RefCell::new(None);
    let share = |fd: RawFd, pool: *mut u8| {
        let own = unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
        *memory.borrow_mut() = Some((std::fs::File::from(own), pool as usize));
        true
    };
    let write = |shade: u8| {
        let memory = &memory;
        move |out: *mut u8, before: *const u8| {
            let memory = memory.borrow();
            let (file, pool) = memory.as_ref().unwrap();
            file.write_all_at(&picture(shade), (out as usize - pool) as u64)
                .unwrap();
            let same = !before.is_null()
                && unsafe { std::slice::from_raw_parts(before, length) } == picture(shade);
            i32::from(!same)
        }
    };
    let turn = |direct: &mut Direct| {
        screen.draws();
        direct.film_state(1000.)
    };
    let now = || 1000.;
    assert_eq!(direct.film_read(now, share, write(1)), Some(1));
    assert_eq!(direct.film_news.take(), Some(true));
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
    let asked = |_: RawFd, _: *mut u8| -> bool { panic!("asked twice") };
    for shade in 2..12 {
        // The next one waits; the stand-in screen reads each picture when it is handed over, so it must still be whole.
        assert_eq!(direct.film_read(now, asked, write(shade)), Some(1));
        nothing_new(&screen);
        assert!(turn(&mut direct).ready);
        assert_eq!(next(&screen), Glass::Picture(picture(shade)));
    }
    // The same picture again is not shown again.
    turn(&mut direct);
    assert_eq!(direct.film_read(now, asked, write(11)), Some(0));
    nothing_new(&screen);
    // Node takes the film back while the picture is being written: it is never seen.
    let mut late = |out: *mut u8, before: *const u8| {
        node.write_all(b"1\n").unwrap();
        write(12)(out, before)
    };
    assert_eq!(direct.film_read(now, asked, &mut late), Some(1));
    assert_eq!(next(&screen), Glass::Clear);
    nothing_new(&screen);
    // The film comes again: its first picture is shown even if it is the one from before.
    allow(&mut direct, 2);
    assert_eq!(direct.film_read(now, asked, write(12)), Some(1));
    assert_eq!(next(&screen), Glass::Picture(picture(12)));
    // The source is gone.
    assert_eq!(direct.film_read(now, asked, |_, _| -1), Some(-1));
}

#[test]
fn row1363_a_screen_that_cannot_write_there_is_asked_once_and_the_picture_is_copied() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, _node) = worker(&screen);
    allow(&mut direct, 1);
    let read = |_: *mut u8, _: *const u8| -> i32 { panic!("read without shared memory") };
    assert_eq!(direct.film_read(|| 1000., |_, _| false, read), None);
    let asked = |_: RawFd, _: *mut u8| -> bool { panic!("asked twice") };
    assert_eq!(direct.film_read(|| 1000., asked, read), None);
    direct.film_show(&picture(1), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
}

#[test]
fn row1363_the_film_goes_when_it_is_hidden_and_a_moment_after_the_permission_ran_out() {
    let (_dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    assert_eq!(next(&screen), Glass::Clear);
    for (shade, by_time) in [(1, false), (2, true)] {
        film.allow(1300., 1000.).unwrap();
        assert!(film.allowed(1299.).unwrap());
        film.show(&picture(shade)).unwrap();
        assert_eq!(next(&screen), Glass::Picture(picture(shade)));
        if by_time {
            // A late permission is no dark hole: the last picture stands still, and nothing new is shown.
            assert!(!film.allowed(1300.).unwrap());
            assert!(!film.allowed(1999.).unwrap());
            nothing_new(&screen);
            assert!(!film.allowed(2000.).unwrap());
        } else {
            film.hide().unwrap();
        }
        // It is off the screen when the call returns, and later pictures do not bring it back.
        assert_eq!(screen.seen.try_recv(), Ok(Glass::Clear));
        film.show(&picture(9)).unwrap();
        nothing_new(&screen);
        screen.draws();
        film.receive().unwrap();
    }
    // A permission is short; a long one would outlive a Node that hangs.
    assert!(film.allow(5000., 1000.).is_err() && film.allow(f64::NAN, 1000.).is_err());
}

#[test]
fn row1363_the_film_moves_with_its_place_and_keeps_its_size() {
    let (_dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    assert_eq!(film.move_to(at([0., -32., 432., 242.4])), Ok(true));
    film.answer(&mut Vec::new()).unwrap();
    let last = screen.places.try_iter().last();
    assert_eq!(last, Some(Place(0, -40, 540, 304)));
    // One point more than the film has would leave an edge open.
    assert_eq!(film.move_to(at([0., -32., 432., 244.])), Ok(false));
    assert_eq!(film.move_to(at([0., 0., 240., 242.4])), Ok(false));
    assert!(film.move_to(at([0., 40000., 432., 242.4])).is_err());
}

fn at(place: [f64; 4]) -> Spot {
    Spot { place, ..SPOT }
}

#[test]
fn row1363_the_place_covers_the_hole_on_the_glass_and_an_unclear_one_is_refused() {
    let glass = (540, 1140);
    assert_eq!(SPOT.on(glass), Ok(PLACE));
    // Whole points stay as they are; anything between them grows outwards, never inwards.
    let phone = |place| {
        Spot {
            place,
            view: [540., 1140.],
        }
        .on(glass)
    };
    assert_eq!(phone([0., 162., 540., 304.]), Ok(PLACE));
    assert_eq!(
        phone([10.4, 162.3, 100.2, 303.75]),
        Ok(Place(10, 162, 101, 305))
    );
    // A bar or a keyboard takes room, the page is zoomed on one side only, or the numbers make no sense.
    for view in [
        [540., 1100.],
        [540., 840.],
        [2400., 5066.7],
        [0., 0.],
        [f64::NAN, 1140.],
    ] {
        assert!(Spot { view, ..SPOT }.on(glass).is_err(), "{view:?}");
    }
    for place in [
        [0., 0., 0., 1.],
        [0., f64::INFINITY, 9., 9.],
        [0., 0., 9., -9.],
    ] {
        assert!(at(place).on(glass).is_err(), "{place:?}");
    }
}

#[test]
fn row1363_a_turned_or_a_second_screen_takes_no_film() {
    let (_dir, two) = screen(TWO);
    let refusal = Below::open(&two.path, SIZE, SPOT).err().unwrap();
    assert!(refusal.ends_with("screens"), "{refusal}");
    let (_dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    screen.orders.send(Order::Turn).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let refusal = loop {
        if let Err(refusal) = film.wait(end) {
            break refusal;
        }
    };
    assert!(refusal.ends_with("screen turned"), "{refusal}");
}

#[test]
fn row1363_a_silent_or_foreign_screen_is_given_up_in_time() {
    let (dir, screen) = screen(PHONE);
    let mut film = Below::open(&screen.path, SIZE, SPOT).unwrap();
    film.allow(1500., 1000.).unwrap();
    screen.orders.send(Order::Silence).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let started = Instant::now();
    assert!(film.hide().is_err());
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(film);
    screen.ended.join().unwrap();
    // Not a socket, missing, a relative path.
    std::fs::write(dir.0.join("file"), "").unwrap();
    for path in [dir.0.join("file"), dir.0.join("gone"), "wayland-0".into()] {
        assert!(Below::open(&path, SIZE, SPOT).is_err());
    }
}

/// The worker's lease side with this film: Node's end of the retire pipe comes back as a socket.
fn worker(screen: &Screen) -> (Direct, UnixStream) {
    let (retires, node) = UnixStream::pair().unwrap();
    retires.set_nonblocking(true).unwrap();
    let mut direct = Direct::new(retires.into_raw_fd(), None, "/nonexistent".into());
    let spot = json!({"place": SPOT.place, "view": SPOT.view});
    let request = json!({"id": 1, "screen": screen.path, "spot": spot});
    let answer = direct.film_request(serde_json::from_value(request).unwrap(), SIZE);
    assert_eq!(answer, json!({"film": true, "pictures": 0}));
    assert_eq!(next(screen), Glass::Clear);
    (direct, node)
}
fn allow(direct: &mut Direct, generation: u64) {
    let permission = json!({"generation": generation, "until_ms": 1500.0});
    direct.film_allow(serde_json::from_value(permission).unwrap(), 1000.);
}

#[test]
fn row1363_a_retire_takes_the_film_away_before_the_next_picture_and_for_good() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, mut node) = worker(&screen);
    allow(&mut direct, 1);
    assert!(direct.film_state(1000.).wants_picture);
    assert_eq!(direct.film_news.take(), None);
    direct.film_show(&picture(1), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
    // Node hears of the first picture, so the page opens its hole only over a film that is there.
    assert_eq!(direct.film_news.take(), Some(true));
    // Node saw a protected field or a navigation: nothing read back after this line reaches the screen.
    node.write_all(b"1\n").unwrap();
    direct.film_show(&picture(2), 1000.);
    assert_eq!(next(&screen), Glass::Clear);
    // A permission that was still on its way for that generation does not bring the film back.
    allow(&mut direct, 1);
    assert_eq!(direct.film_state(1000.), FilmState::default());
    allow(&mut direct, 2);
    assert!(direct.film_state(1000.).showing);
    screen.draws();
    assert!(direct.film_state(1000.).wants_picture);
    direct.film_show(&picture(3), 1000.);
    assert_eq!(direct.film_news.take(), Some(true));
    assert_eq!(next(&screen), Glass::Picture(picture(3)));
    // Asking again with the same place moves nothing and tells how many pictures there were.
    let same = json!({"id": 2, "spot": {"place": SPOT.place, "view": SPOT.view}});
    let answer = direct.film_request(serde_json::from_value(same).unwrap(), SIZE);
    assert_eq!(answer, json!({"film": true, "pictures": 2}));
    // Node is gone: so is the film.
    drop(node);
    direct.drain();
    assert_eq!(next(&screen), Glass::Clear);
    assert_eq!(direct.film_news, None);
}

#[test]
fn row1363_an_encoder_that_ends_leaves_the_film_on_the_glass() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, mut node) = worker(&screen);
    allow(&mut direct, 1);
    direct.film_show(&picture(1), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
    screen.draws();
    // Only an encoder's record ends. The page's hole is open, so a film that goes even for one picture leaves it dark.
    node.write_all(b"4 encoder\n").unwrap();
    assert!(direct.film_state(1000.).showing);
    direct.film_show(&picture(2), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(2)));
    // The encoder itself is over, and no permission from before that line lengthens the film's time.
    assert_eq!(direct.auto.retired(), 4);
    let old = json!({"generation": 4, "until_ms": 1900.0});
    direct.film_allow(serde_json::from_value(old).unwrap(), 1000.);
    assert_eq!(direct.film_state(1500.), FilmState::default());
    nothing_new(&screen);
    assert_eq!(direct.film_state(2200.), FilmState::default());
    assert_eq!(next(&screen), Glass::Clear);
    // Every other retire takes the film away at once, also right behind such a line; so does a line nobody knows.
    for lines in ["6 encoder\n6\n", "8 encoders\n"] {
        let generation = direct.auto.retired() + 1;
        allow(&mut direct, generation);
        assert!(direct.film_state(1000.).showing);
        node.write_all(lines.as_bytes()).unwrap();
        direct.film_show(&picture(3), 1000.);
        assert_eq!(next(&screen), Glass::Clear, "{lines:?}");
    }
}

#[test]
fn row1363_a_late_permission_lets_the_last_picture_stand_instead_of_a_dark_hole() {
    let (_dir, screen) = screen(PHONE);
    let (mut direct, _node) = worker(&screen);
    allow(&mut direct, 1);
    direct.film_show(&picture(1), 1000.);
    assert_eq!(next(&screen), Glass::Picture(picture(1)));
    screen.draws();
    // Node is late: the capture is told of no film, a picture that comes anyway is not shown, and the last one stays.
    assert_eq!(direct.film_state(1600.), FilmState::default());
    direct.film_show(&picture(2), 1600.);
    nothing_new(&screen);
    // The next permission goes on with the current picture at once.
    let again = json!({"generation": 1, "until_ms": 1900.0});
    direct.film_allow(serde_json::from_value(again).unwrap(), 1650.);
    let film = direct.film_state(1650.);
    assert!(film.showing && film.ready && film.wants_picture);
    direct.film_show(&picture(3), 1650.);
    assert_eq!(next(&screen), Glass::Picture(picture(3)));
}

#[test]
fn row1363_a_lost_screen_is_told_once_and_a_closed_film_is_silent() {
    let (_dir, first) = screen(PHONE);
    let (mut direct, _node) = worker(&first);
    let close = serde_json::from_value(json!({"id": 2})).unwrap();
    assert_eq!(direct.film_request(close, SIZE), json!({"film": false}));
    assert!(first.ended.join().is_ok() && direct.film_news.is_none() && direct.film_fd() == -1);

    let (_dir, second) = screen(PHONE);
    let (mut direct, _node) = worker(&second);
    allow(&mut direct, 1);
    second.orders.send(Order::Silence).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    direct.film_hide();
    assert!(direct.film_news == Some(false) && direct.film_fd() == -1);
    assert_eq!(direct.film_state(1000.), FilmState::default());
}

#[test]
fn row1363_no_film_without_a_way_to_take_it_back() {
    let (_dir, screen) = screen(PHONE);
    let mut direct = Direct::new(-1, None, "/nonexistent".into());
    let spot = json!({"place": SPOT.place, "view": SPOT.view});
    let request = json!({"id": 1, "screen": screen.path, "spot": spot});
    let answer = direct.film_request(serde_json::from_value(request).unwrap(), SIZE);
    assert_eq!(answer, json!({"film": false, "refused": "retire pipe"}));
}
