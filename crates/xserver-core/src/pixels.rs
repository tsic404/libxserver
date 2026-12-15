//! Window pixel backing.
//!
//! Ordinary windows keep a dense `Vec<u32>`.  The root screen may legally be
//! configured up to 65535x65535, which no eager allocation can hold, so a
//! screen above 16M pixels maps its backing with `mmap` instead: the address
//! space is reserved once and pages are committed by the kernel only where
//! the server writes.  Every draw, copy and read-back path indexes the
//! resulting `[u32]` exactly as it did the dense vector, so sparse screens
//! read as zero and accept writes without a separate code path.

use std::ffi::c_void;
use std::io;
use std::ops::{Deref, DerefMut};

/// Pixels at or below this count stay a plain heap vector.
const EAGER_PIXELS: usize = 16 * 1024 * 1024;

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_PRIVATE: i32 = 2;
const MAP_ANONYMOUS: i32 = 0x20;
const MAP_NORESERVE: i32 = 0x4000;

extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

struct MappedPixels {
    ptr: *mut u32,
    len: usize,
}

impl MappedPixels {
    fn new(len: usize) -> io::Result<Self> {
        let bytes = len
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::OutOfMemory, "pixel bytes overflow"))?;
        // SAFETY: anonymous private mapping with no file backing; MAP_NORESERVE
        // keeps the reservation from counting against swap, and pages commit
        // only when written.
        let raw = unsafe {
            mmap(
                std::ptr::null_mut(),
                bytes,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE,
                -1,
                0,
            )
        };
        if raw.is_null() || raw as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            ptr: raw.cast(),
            len,
        })
    }
}

impl Drop for MappedPixels {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` came from the one `mmap` above.
        unsafe {
            munmap(self.ptr.cast(), self.len * 4);
        }
    }
}

impl Deref for MappedPixels {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        // SAFETY: the mapping covers `len` initialized-or-zero words.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl DerefMut for MappedPixels {
    fn deref_mut(&mut self) -> &mut [u32] {
        // SAFETY: same mapping; `&mut self` gives exclusive access.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

/// Pixel storage of one window, usable as `&[u32]`/`&mut [u32]`.
pub(crate) enum WindowPixels {
    Dense(Vec<u32>),
    Mapped(MappedPixels),
}

impl WindowPixels {
    pub(crate) fn dense(pixels: Vec<u32>) -> Self {
        Self::Dense(pixels)
    }

    /// Allocate zeroed storage for `len` pixels, dense when small enough and
    /// lazily committed beyond the eager limit.
    pub(crate) fn zeroed(len: usize) -> io::Result<Self> {
        if len <= EAGER_PIXELS {
            Ok(Self::Dense(vec![0; len]))
        } else {
            Ok(Self::Mapped(MappedPixels::new(len)?))
        }
    }
}

impl Deref for WindowPixels {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        match self {
            Self::Dense(pixels) => pixels,
            Self::Mapped(pixels) => pixels,
        }
    }
}

impl DerefMut for WindowPixels {
    fn deref_mut(&mut self) -> &mut [u32] {
        match self {
            Self::Dense(pixels) => pixels,
            Self::Mapped(pixels) => pixels,
        }
    }
}

impl crate::draw::PixelStore for WindowPixels {
    fn pixel(&self, index: usize) -> u32 {
        self[index]
    }

    fn set_pixel(&mut self, index: usize, value: u32) {
        self[index] = value;
    }
}
