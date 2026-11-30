//! openat2 for reading a directory another, less trusted process wrote (pacman's download
//! directory): nothing is reached through a symlink, nothing outside the directory.
use std::ffi::CString;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

#[repr(C)]
struct OpenHow { flags: u64, mode: u64, resolve: u64 }
const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
const RESOLVE_BENEATH: u64 = 0x08;

/// openat2 beneath `dir`, never through a symlink.
pub fn open_beneath(dir: RawFd, path: &[u8], flags: i32) -> io::Result<OwnedFd> {
    let c = CString::new(path).map_err(io::Error::other)?;
    let how = OpenHow { flags: (flags | libc::O_CLOEXEC) as u64, mode: 0, resolve: RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS };
    loop {
        let r = unsafe { libc::syscall(libc::SYS_openat2, dir, c.as_ptr(), &how as *const OpenHow, std::mem::size_of::<OpenHow>()) };
        if r >= 0 { return Ok(unsafe { OwnedFd::from_raw_fd(r as RawFd) }); }
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EAGAIN) { return Err(e); }
    }
}
