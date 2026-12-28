//! Measure SQLite file progress and bound dirty data between writer syncs.
use std::cell::Cell;
use std::ffi::{c_char, c_int};
use std::sync::OnceLock;
use std::time::Instant;

use rusqlite::ffi;
use rusqlite::{Connection, OpenFlags};

thread_local! { static SYNC_US: Cell<u64> = const { Cell::new(0) }; }

pub fn sync_us() -> u64 {
    SYNC_US.with(Cell::get)
}

#[repr(C)]
struct TimedVfs {
    vfs: ffi::sqlite3_vfs,
    original: *mut ffi::sqlite3_vfs,
}

#[repr(C)]
struct TimedMethods {
    methods: ffi::sqlite3_io_methods,
    original: *const ffi::sqlite3_io_methods,
    dirty_bytes: Cell<u64>,
    persistent: bool,
    #[cfg(test)]
    wal: bool,
}

const NAME: &[u8] = b"chariox-durable-timing\0";

pub fn open(path: &std::path::Path) -> Result<Connection, String> {
    static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
    REGISTERED.get_or_init(register).clone()?;
    Connection::open_with_flags_and_vfs(path, OpenFlags::default(), "chariox-durable-timing")
        .map_err(|error| error.to_string())
}

fn register() -> Result<(), String> {
    // SAFETY: SQLite owns the default VFS for the process lifetime. The registered
    // wrapper is also process-lived and preserves every callback and app-data
    // field except xOpen; xOpen delegates to the original VFS before wrapping I/O.
    unsafe {
        let original = ffi::sqlite3_vfs_find(std::ptr::null());
        if original.is_null() {
            return Err("SQLite has no default filesystem".into());
        }
        let mut vfs = std::ptr::read(original);
        vfs.pNext = std::ptr::null_mut();
        vfs.zName = NAME.as_ptr().cast();
        vfs.xOpen = Some(open_file);
        let wrapper = Box::into_raw(Box::new(TimedVfs { vfs, original }));
        let result = ffi::sqlite3_vfs_register(&mut (*wrapper).vfs, 0);
        if result != ffi::SQLITE_OK {
            drop(Box::from_raw(wrapper));
            return Err(format!(
                "SQLite timing filesystem registration failed: {result}"
            ));
        }
    }
    Ok(())
}

unsafe extern "C" fn open_file(
    vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    // SAFETY: SQLite passes our registered VFS and a buffer of the unchanged
    // default szOsFile. The original xOpen initializes the original file layout.
    let original = unsafe { (*(vfs.cast::<TimedVfs>())).original };
    let result = unsafe { ((*original).xOpen.unwrap())(original, name, file, flags, out_flags) };
    if result == ffi::SQLITE_OK {
        // The table stays alive until this exact file's xClose. Every callback
        // besides read/write/sync/close is copied unchanged, including optional v2/v3 I/O.
        unsafe {
            let original = (*file).pMethods;
            if !original.is_null() {
                let mut methods = std::ptr::read(original);
                methods.xRead = Some(read_file);
                methods.xWrite = Some(write_file);
                methods.xSync = Some(sync_file);
                methods.xClose = Some(close_file);
                let wrapper = Box::into_raw(Box::new(TimedMethods {
                    methods,
                    original,
                    dirty_bytes: Cell::new(0),
                    persistent: flags & (ffi::SQLITE_OPEN_MAIN_DB | ffi::SQLITE_OPEN_WAL) != 0,
                    #[cfg(test)]
                    wal: flags & ffi::SQLITE_OPEN_WAL != 0,
                }));
                (*file).pMethods = &(*wrapper).methods;
            }
        }
    }
    result
}

#[cfg(test)]
thread_local! { static SLOW_WRITES: Cell<usize> = const { Cell::new(0) }; }

#[cfg(test)]
pub(super) fn slow_wal_writes(count: usize) {
    SLOW_WRITES.with(|left| left.set(count));
}

// Scale the dirty data and the simulated disk together for a small test.
#[cfg(test)]
thread_local! { static SLOW_SYNC: Cell<Option<u64>> = const { Cell::new(None) }; }

#[cfg(test)]
pub(super) fn delay_wal_sync() {
    SLOW_SYNC.with(|dirty| dirty.set(Some(0)));
}

// One connection per dedicated writer thread. Readers and other writers
// must never extend this writer's wait. A single stuck call earns no credit.
thread_local! {
    static WRITER: std::cell::OnceCell<std::sync::Arc<super::DurableWriterHealth>> = const { std::cell::OnceCell::new() };
}

pub(super) fn observe_writer(health: std::sync::Arc<super::DurableWriterHealth>) {
    WRITER.with(|writer| writer.set(health).expect("one writer per thread"));
}

fn record_io(result: c_int) -> c_int {
    if result == ffi::SQLITE_OK {
        let _ = WRITER.try_with(|writer| {
            if let Some(health) = writer.get() {
                health.note_progress();
            }
        });
    }
    result
}

unsafe extern "C" fn read_file(
    file: *mut ffi::sqlite3_file,
    buf: *mut std::ffi::c_void,
    amount: c_int,
    offset: ffi::sqlite3_int64,
) -> c_int {
    // SAFETY: open_file installed this table and preserved the native ABI.
    let original = unsafe { (*((*file).pMethods.cast::<TimedMethods>())).original };
    record_io(unsafe { ((*original).xRead.unwrap())(file, buf, amount, offset) })
}

unsafe extern "C" fn write_file(
    file: *mut ffi::sqlite3_file,
    buf: *const std::ffi::c_void,
    amount: c_int,
    offset: ffi::sqlite3_int64,
) -> c_int {
    // SAFETY: the methods installed in open_file live until this file closes.
    let wrapper = unsafe { &*((*file).pMethods.cast::<TimedMethods>()) };
    let result = unsafe { ((*wrapper.original).xWrite.unwrap())(file, buf, amount, offset) };
    #[cfg(test)]
    if result == ffi::SQLITE_OK && wrapper.wal {
        let _ = SLOW_SYNC.try_with(|dirty| {
            if let Some(bytes) = dirty.get() {
                dirty.set(Some(bytes.saturating_add(amount as u64)));
            }
        });
        let _ = SLOW_WRITES.try_with(|left| {
            if left.get() > 0 {
                left.set(left.get() - 1);
                std::thread::sleep(std::time::Duration::from_millis(35));
            }
        });
    }
    if result != ffi::SQLITE_OK {
        return result;
    }
    record_io(result);
    // SQLite discards the temporary copy. Its writes are progress but
    // forcing them to disk would add an entire extra rewrite.
    if !wrapper.persistent {
        return result;
    }
    // Keep each file's backlog small during VACUUM and checkpoint. This
    // supplements SQLite's own syncs without skipping or changing any of them.
    let bytes = wrapper.dirty_bytes.get().saturating_add(amount as u64);
    wrapper.dirty_bytes.set(bytes);
    let threshold = 64 * 1024 * 1024;
    #[cfg(test)]
    let threshold = if SLOW_SYNC
        .try_with(|dirty| dirty.get().is_some())
        .unwrap_or(false)
    {
        64 * 1024
    } else {
        threshold
    };
    if bytes >= threshold
        && WRITER
            .try_with(|writer| writer.get().is_some())
            .unwrap_or(false)
    {
        // SAFETY: this is the same open file. sync_file calls the native
        // method directly and returns failures to SQLite as write failures.
        return unsafe { sync_file(file, ffi::SQLITE_SYNC_NORMAL) };
    }
    result
}

unsafe extern "C" fn sync_file(file: *mut ffi::sqlite3_file, flags: c_int) -> c_int {
    // SAFETY: xOpen installed TimedMethods on this file; SQLite serializes I/O
    // on a connection. No callbacks borrow the wrapper across xClose.
    let wrapper = unsafe { &*((*file).pMethods.cast::<TimedMethods>()) };
    let original = wrapper.original;
    let started = Instant::now();
    #[cfg(test)]
    if wrapper.wal {
        let _ = SLOW_SYNC.try_with(|dirty| {
            if let Some(bytes) = dirty.get() {
                dirty.set(Some(0));
                std::thread::sleep(std::time::Duration::from_millis((bytes / 1024).min(2000)));
            }
        });
    }
    let result = unsafe { ((*original).xSync.unwrap())(file, flags) };
    if result == ffi::SQLITE_OK {
        wrapper.dirty_bytes.set(0);
    }
    let elapsed = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    SYNC_US.with(|total| total.set(total.get().saturating_add(elapsed)));
    record_io(result)
}

unsafe extern "C" fn close_file(file: *mut ffi::sqlite3_file) -> c_int {
    // SAFETY: take ownership before the original close can clear pMethods.
    // Restore the native table for the filesystem's own close implementation.
    let wrapper = unsafe { Box::from_raw((*file).pMethods as *mut TimedMethods) };
    unsafe {
        (*file).pMethods = wrapper.original;
        ((*wrapper.original).xClose.unwrap())(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_sync_timing_preserves_commit_and_reopen() {
        let root =
            std::env::temp_dir().join(format!("sync-timing-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("state.db");
        {
            let before_write = sync_us();
            let db = open(&path).unwrap();
            db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE example(value); INSERT INTO example VALUES(7);").unwrap();
            assert!(
                sync_us() > before_write,
                "FULL commits must exercise the timed xSync callback"
            );
            let before = sync_us();
            assert_eq!(
                db.query_row("SELECT value FROM example", [], |row| row.get::<_, i32>(0))
                    .unwrap(),
                7
            );
            assert_eq!(
                sync_us(),
                before,
                "read operations must not be counted as sync waits"
            );
        }
        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT value FROM example", [], |row| row.get::<_, i32>(0))
                .unwrap(),
            7
        );
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
