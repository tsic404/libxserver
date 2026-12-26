//! Borrowed level-triggered readiness descriptor (C-14).
//!
//! The library owns an epoll set and a nonblocking eventfd that it arms while
//! internal work (buffered requests, queued input, pending output) remains.
//! The host only polls the returned epoll descriptor; it never reads or closes
//! it.  Any syscall failure on that descriptor is reported as `FATAL` with
//! lease-preserving teardown.

use std::collections::BTreeSet;
use std::io;
use std::os::unix::io::RawFd;
use std::time::Duration;

const EPOLL_CTL_ADD: i32 = 1;
const EPOLL_CTL_DEL: i32 = 2;
const EPOLL_CTL_MOD: i32 = 3;
const EPOLLIN: u32 = 0x001;
const EPOLLOUT: u32 = 0x004;
const EFD_NONBLOCK: i32 = 0o4000;
const EFD_CLOEXEC: i32 = 0o2000000;
const TFD_NONBLOCK: i32 = 0o4000;
const TFD_CLOEXEC: i32 = 0o2000000;
const CLOCK_MONOTONIC: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Timespec {
    seconds: i64,
    nanos: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Itimerspec {
    interval: Timespec,
    value: Timespec,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EpollEvent {
    events: u32,
    data: u64,
}

extern "C" {
    fn epoll_create1(flags: i32) -> i32;
    fn epoll_ctl(epfd: i32, op: i32, fd: i32, event: *mut EpollEvent) -> i32;
    fn eventfd(initval: u32, flags: i32) -> i32;
    #[link_name = "read"]
    fn sys_read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
    #[link_name = "write"]
    fn sys_write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
    fn close(fd: i32) -> i32;
    fn timerfd_create(clockid: i32, flags: i32) -> i32;
    fn timerfd_settime(fd: i32, flags: i32, new: *const Itimerspec, old: *mut Itimerspec) -> i32;
}

#[derive(Debug)]
pub struct PollSet {
    epoll: RawFd,
    wake: RawFd,
    timer: RawFd,
    armed: bool,
    fence_fds: BTreeSet<RawFd>,
}

impl PollSet {
    pub fn new() -> io::Result<Self> {
        // SAFETY: plain syscalls with owned descriptors, no pointers borrowed.
        let epoll = unsafe { epoll_create1(0) };
        if epoll < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: same as above; the eventfd stays owned by this struct.
        let wake = unsafe { eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC) };
        if wake < 0 {
            let error = io::Error::last_os_error();
            // SAFETY: epoll is a valid descriptor we just created.
            unsafe { close(epoll) };
            return Err(error);
        }
        // SAFETY: same as above; the timer descriptor stays owned here.
        let timer = unsafe { timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC) };
        if timer < 0 {
            let error = io::Error::last_os_error();
            // SAFETY: both descriptors were created above and are owned here.
            unsafe {
                close(wake);
                close(epoll);
            }
            return Err(error);
        }
        let set = Self {
            epoll,
            wake,
            timer,
            armed: false,
            fence_fds: BTreeSet::new(),
        };
        let mut event = EpollEvent {
            events: EPOLLIN,
            data: 1,
        };
        // SAFETY: `event` is a live C-layout record for this call.
        let status = unsafe { epoll_ctl(epoll, EPOLL_CTL_ADD, wake, &mut event) };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut timer_event = EpollEvent {
            events: EPOLLIN,
            data: 2,
        };
        // SAFETY: `timer_event` is a live C-layout record for this call.
        let status = unsafe { epoll_ctl(epoll, EPOLL_CTL_ADD, timer, &mut timer_event) };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(set)
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.epoll
    }

    pub fn add(&mut self, fd: RawFd) -> io::Result<()> {
        let mut event = EpollEvent {
            events: EPOLLIN,
            data: 0,
        };
        // SAFETY: the caller owns `fd` until it is closed by the library.
        let status = unsafe { epoll_ctl(self.epoll, EPOLL_CTL_ADD, fd, &mut event) };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Set the level-triggered read/write interests for an adopted client.
    /// Write backlog uses `EPOLLOUT` instead of renewing the wake counter, and
    /// read interest drops while the host event queue is full (C-14, C-25).
    pub fn set_interest(&mut self, fd: RawFd, readable: bool, writable: bool) -> io::Result<()> {
        let mut events = 0u32;
        if readable {
            events |= EPOLLIN;
        }
        if writable {
            events |= EPOLLOUT;
        }
        let mut event = EpollEvent { events, data: 0 };
        // SAFETY: `fd` is an adopted client descriptor owned by the library.
        let status = unsafe { epoll_ctl(self.epoll, EPOLL_CTL_MOD, fd, &mut event) };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Confirm the borrowed descriptor is still usable.
    pub fn validate(&self) -> io::Result<()> {
        let mut event = EpollEvent {
            events: EPOLLIN,
            data: 1,
        };
        // SAFETY: EPOLL_CTL_MOD only reads the live event record.
        let status = unsafe { epoll_ctl(self.epoll, EPOLL_CTL_MOD, self.wake, &mut event) };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn arm(&mut self) -> io::Result<()> {
        if self.armed {
            return Ok(());
        }
        let value: u64 = 1;
        // SAFETY: writes one 8-byte counter value into the owned eventfd.
        let written = unsafe {
            sys_write(
                self.wake,
                &value as *const u64 as *const std::ffi::c_void,
                std::mem::size_of::<u64>(),
            )
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        self.armed = true;
        Ok(())
    }

    pub fn drain(&mut self) {
        let mut buffer = [0u8; 8];
        loop {
            // SAFETY: nonblocking read into a local 8-byte buffer.
            let count = unsafe { sys_read(self.wake, buffer.as_mut_ptr().cast(), buffer.len()) };
            if count <= 0 {
                break;
            }
        }
        // The timerfd stays readable until its expiration count is read.
        loop {
            let count = unsafe { sys_read(self.timer, buffer.as_mut_ptr().cast(), buffer.len()) };
            if count <= 0 {
                break;
            }
        }
        self.armed = false;
    }

    /// Arm the descriptor for one presentation tick, or disarm it.  A zero
    /// duration is a deadline that already passed (C-107).
    pub fn set_timer(&mut self, after: Option<Duration>) -> io::Result<()> {
        let mut spec = Itimerspec::default();
        if let Some(after) = after {
            let nanos = after.as_nanos().max(1).min(i64::MAX as u128) as i64;
            spec.value = Timespec {
                seconds: nanos / 1_000_000_000,
                nanos: nanos % 1_000_000_000,
            };
        }
        // SAFETY: `spec` is a live C-layout record; flags=0 is a relative
        // one-shot expiration.
        let status = unsafe { timerfd_settime(self.timer, 0, &spec, std::ptr::null_mut()) };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Synchronize the set of external readiness descriptors (SYNC fences,
    /// Present wait fences, and pending release fences) monitored for `EPOLLIN`.
    pub fn set_fence_fds(&mut self, wanted: &[RawFd]) {
        let target: BTreeSet<RawFd> = wanted.iter().copied().filter(|fd| *fd >= 0).collect();
        let remove: Vec<RawFd> = self.fence_fds.difference(&target).copied().collect();
        for fd in remove {
            // SAFETY: removing a descriptor from epoll is safe even if it was
            // closed already (kernel returns EBADF/ENOENT which we ignore).
            unsafe {
                epoll_ctl(self.epoll, EPOLL_CTL_DEL, fd, std::ptr::null_mut());
            }
            self.fence_fds.remove(&fd);
        }
        let add: Vec<RawFd> = target.difference(&self.fence_fds).copied().collect();
        for fd in add {
            let mut event = EpollEvent {
                events: EPOLLIN,
                data: 3,
            };
            // SAFETY: `event` is a live C-layout record; `fd` is owned by the
            // server's fence/release tables while registered.
            let status = unsafe { epoll_ctl(self.epoll, EPOLL_CTL_ADD, fd, &mut event) };
            if status == 0 {
                self.fence_fds.insert(fd);
            }
        }
    }

    /// External descriptors currently registered for readiness wakeups.
    pub(crate) fn fence_fds(&self) -> Vec<RawFd> {
        self.fence_fds.iter().copied().collect()
    }

    /// Whether the wake counter is currently signalled.
    pub(crate) fn armed(&self) -> bool {
        self.armed
    }
}

impl Drop for PollSet {
    fn drop(&mut self) {
        // SAFETY: both descriptors are owned by this struct and closed once.
        unsafe {
            close(self.timer);
            close(self.wake);
            close(self.epoll);
        }
    }
}
