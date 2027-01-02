//! What crosses a reload in memory and never as a file on disk: the providers' launch credentials,
//! the unlocked Vault keys, the sign-ins of open windows and the raw output of running jobs.
//! Nothing reads it before `exec`, so it has to hold a body of any size without a reader: a pipe
//! holds only its own capacity.

#[cfg(target_os = "linux")]
pub use anonymous_file::{read, write};
#[cfg(not(target_os = "linux"))]
pub use shared_memory::{read, write};

#[cfg(target_os = "linux")]
mod anonymous_file {
    use std::io::{self, Read as _, Seek as _, Write as _};
    use std::os::fd::{FromRawFd as _, OwnedFd};

    use zeroize::Zeroizing;

    pub fn write(body: &[u8]) -> io::Result<OwnedFd> {
        let fd = unsafe { libc::memfd_create(c"chariox-handover".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just created here.
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        file.write_all(body)?;
        file.rewind()?;
        Ok(file.into())
    }

    pub fn read(fd: OwnedFd) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut body = Zeroizing::new(Vec::new());
        std::fs::File::from(fd).read_to_end(&mut body)?;
        Ok(body)
    }
}

// Linux compiles it for the tests below: it is the macOS way.
#[cfg(any(test, not(target_os = "linux")))]
mod shared_memory {
    use std::io::{self, Read as _};
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

    use zeroize::Zeroizing;

    /// The body's length stands before it: macOS rounds the object up to whole memory pages, so
    /// its size does not say where the body ends.
    const LENGTH_BYTES: usize = std::mem::size_of::<u64>();

    pub fn write(body: &[u8]) -> io::Result<OwnedFd> {
        object(LENGTH_BYTES + body.len(), |object| {
            object[..LENGTH_BYTES].copy_from_slice(&(body.len() as u64).to_be_bytes());
            object[LENGTH_BYTES..].copy_from_slice(body);
        })
    }

    /// A new object of `size` bytes that has no name any more, filled by `fill`.
    pub(super) fn object(size: usize, fill: impl FnOnce(&mut [u8])) -> io::Result<OwnedFd> {
        let name = std::ffi::CString::new(format!("/cj{:024x}", rand::random::<u128>() >> 32))
            .expect("generated shared memory name");
        // shm_open leaves FD_CLOEXEC set; the reload passes only descriptors it owns.
        let fd = unsafe {
            libc::shm_open(
                name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just created here.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if unsafe { libc::shm_unlink(name.as_ptr()) } != 0
            || unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mapping = Mapping::open(&fd, size, libc::PROT_READ | libc::PROT_WRITE)?;
        // SAFETY: the mapping is `size` bytes long and nothing else uses it.
        fill(unsafe { std::slice::from_raw_parts_mut(mapping.address.cast::<u8>(), size) });
        Ok(fd)
    }

    pub fn read(fd: OwnedFd) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstat filled it.
        let stat = unsafe { stat.assume_init() };
        // Handover format 18 sent credentials, Vault keys and window sign-ins through a pipe.
        if stat.st_mode & libc::S_IFMT == libc::S_IFIFO {
            let mut body = Zeroizing::new(Vec::new());
            std::fs::File::from(fd).read_to_end(&mut body)?;
            return Ok(body);
        }
        let size = usize::try_from(stat.st_size).map_err(io::Error::other)?;
        let mapping = Mapping::open(&fd, size, libc::PROT_READ)?;
        // SAFETY: the mapping is `size` bytes long and only read.
        let object = unsafe { std::slice::from_raw_parts(mapping.address.cast::<u8>(), size) };
        // Format 18 wrote a job's state, JSON, without its length: no length begins with a byte
        // other than zero. Zeros fill its last memory page and JSON has none of its own.
        if object.first().is_some_and(|first| *first != 0) {
            let end = object
                .iter()
                .rposition(|byte| *byte != 0)
                .map_or(0, |last| last + 1);
            return Ok(Zeroizing::new(object[..end].to_vec()));
        }
        let (length, rest) = object
            .split_first_chunk::<LENGTH_BYTES>()
            .ok_or_else(|| io::Error::other("the handed-over memory has no length"))?;
        usize::try_from(u64::from_be_bytes(*length))
            .ok()
            .and_then(|length| rest.get(..length))
            .map(|body| Zeroizing::new(body.to_vec()))
            .ok_or_else(|| io::Error::other("the handed-over memory ends before its body"))
    }

    struct Mapping {
        address: *mut libc::c_void,
        size: usize,
    }

    impl Mapping {
        fn open(fd: &OwnedFd, size: usize, protection: i32) -> io::Result<Self> {
            let address = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    protection,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    0,
                )
            };
            if address == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { address, size })
        }
    }

    impl Drop for Mapping {
        fn drop(&mut self) {
            unsafe { libc::munmap(self.address, self.size) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shared_memory;

    /// More than a macOS pipe holds (16 KiB) and more than any pipe holds (64 KiB) included.
    #[test]
    fn shared_memory_returns_a_body_of_any_size_exactly() {
        for length in [0, 1, 4088, 16 << 10, (16 << 10) + 1, 100 << 10, 3 << 20] {
            let body: Vec<u8> = (0..length).map(|n| (n % 251) as u8).collect();
            let fd = shared_memory::write(&body).unwrap();
            assert!(
                *shared_memory::read(fd).unwrap() == body,
                "{length} bytes came back differently"
            );
        }
    }

    /// macOS gives the object whole memory pages: what follows the body is not part of it.
    #[test]
    fn the_rest_of_the_last_memory_page_is_not_part_of_the_body() {
        let body = b"{\"run\":{}}";
        let fd = shared_memory::object(16 << 10, |object| {
            let length = (body.len() as u64).to_be_bytes();
            object[..length.len()].copy_from_slice(&length);
            object[length.len()..length.len() + body.len()].copy_from_slice(body);
        })
        .unwrap();
        assert_eq!(shared_memory::read(fd).unwrap().as_slice(), body);
    }

    /// The previous release wrote a job's state from the object's first byte on, and macOS gave
    /// the object whole memory pages.
    #[test]
    fn a_job_state_the_previous_release_left_in_memory_is_read() {
        let body = b"{\"state\":{\"run\":{}},\"buffer\":[0,1]}";
        for size in [body.len(), 16 << 10] {
            let fd =
                shared_memory::object(size, |object| object[..body.len()].copy_from_slice(body))
                    .unwrap();
            assert_eq!(shared_memory::read(fd).unwrap().as_slice(), body);
        }
    }

    #[test]
    fn a_body_the_previous_release_left_in_a_pipe_is_read() {
        let (read, mut write) = std::io::pipe().unwrap();
        std::io::Write::write_all(&mut write, b"{\"run\":{}}").unwrap();
        drop(write);
        assert_eq!(
            shared_memory::read(read.into()).unwrap().as_slice(),
            b"{\"run\":{}}"
        );
    }
}
