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
        let size = LENGTH_BYTES + body.len();
        if unsafe { libc::shm_unlink(name.as_ptr()) } != 0
            || unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mapping = Mapping::open(&fd, size, libc::PROT_READ | libc::PROT_WRITE)?;
        // SAFETY: the mapping is `size` bytes long and nothing else uses it.
        let object = unsafe { std::slice::from_raw_parts_mut(mapping.address.cast::<u8>(), size) };
        object[..LENGTH_BYTES].copy_from_slice(&(body.len() as u64).to_be_bytes());
        object[LENGTH_BYTES..].copy_from_slice(body);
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
    use std::os::fd::AsRawFd as _;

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
        let fd = shared_memory::write(b"{\"run\":{}}").unwrap();
        assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 16 << 10) }, 0);
        assert_eq!(shared_memory::read(fd).unwrap().as_slice(), b"{\"run\":{}}");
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
