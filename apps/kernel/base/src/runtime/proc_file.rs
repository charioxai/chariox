// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Reads the files of `/proc` that hold a name somebody else chose: a process's name in `stat`,
//! `status` and `comm`, a file's path in `maps` and `net/unix`. Such a name is any bytes (a name
//! is cut after 15 of them, also in the middle of a letter), and a file read as text is refused
//! as a whole for one wrong byte: the process is then missed.

use std::io;
use std::path::{Path, PathBuf};

/// The file as text. Bytes of a name that are no text read as U+FFFD; the fields the system
/// writes are plain ASCII and stay as they are.
pub fn text(path: impl AsRef<Path>) -> io::Result<String> {
    use std::io::Read as _;
    // /proc files report st_size = 0, so std::fs::read starts at 32 bytes and
    // issues 4-5 tiny reads per file. Pre-size once to cover typical stat lines.
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(512);
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A path as the system wrote it, byte for byte.
pub fn path(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// What follows the first `fields` fields of a line, spaces inside it kept, and the last of those
/// fields. `None` when the line has no more than them.
pub fn after_fields(line: &[u8], fields: usize) -> Option<(&[u8], &[u8])> {
    let mut rest = line;
    let mut last: &[u8] = &[];
    for _ in 0..fields {
        rest = rest.trim_ascii_start();
        let end = rest.iter().position(u8::is_ascii_whitespace)?;
        (last, rest) = rest.split_at(end);
    }
    Some((last, rest.trim_ascii_start()))
}

/// A running process whose name is no text, for the tests of everything that reads one.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub struct OddlyNamed(pub std::process::Child);

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl OddlyNamed {
    /// A sleeping `/bin/sh`, `prepare`d by the caller, whose name is `m\xff) Z`: the byte is no
    /// text, and the rest looks like the end of a name and a state.
    pub fn start(prepare: impl FnOnce(&mut std::process::Command)) -> Self {
        use std::io::Read;
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r"printf 'm\377) Z' > /proc/$$/comm; printf r; read -r _; :",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        prepare(&mut command);
        let mut child = command.spawn().unwrap();
        // The shell says when it has its name.
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        let this = Self(child);
        let comm = std::fs::read(format!("/proc/{}/comm", this.pid())).unwrap();
        assert_eq!(comm, b"m\xff) Z\n");
        this
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }
}

#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
impl Drop for OddlyNamed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
