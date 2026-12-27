//! GPU buffer broker: render-node authority, DMA-BUF imports, immutable GPU
//! snapshots, the unique-allocation budget and on-demand CPU fallback.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{c_void, CStr};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use xserver_wire::generated::core::{ERROR_ALLOC, ERROR_MATCH, ERROR_VALUE};

use crate::host::{Damage, SurfaceId};

pub const FORMAT_XRGB8888: u32 = 0x3432_5258;
pub const FORMAT_ARGB8888: u32 = 0x3432_5241;
pub const MODIFIER_LINEAR: u64 = 0;
pub const MODIFIER_INVALID: u64 = 0xffff_ffff_ffff_ffff;
pub const SYNC_MODE_IMPLICIT: u32 = 1;
pub const SYNC_MODE_SYNC_FILE: u32 = 2;
pub const SYNC_MODE_TIMELINE: u32 = 4;
pub const COLOR_MODEL_RGB: u32 = 1;
pub const COLOR_RANGE_FULL: u32 = 1;

const SYNC_MODES_KNOWN: u32 = SYNC_MODE_IMPLICIT | SYNC_MODE_SYNC_FILE | SYNC_MODE_TIMELINE;
const DRM_NODE_RENDER: i32 = 2;
const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const F_DUPFD_CLOEXEC: i32 = 1030;
const MFD_CLOEXEC: u32 = 1;
const S_IFMT: u32 = 0o170000;
const S_IFCHR: u32 = 0o020000;
const S_IFREG: u32 = 0o100000;
const F_GETFL: i32 = 3;
const O_ACCMODE: i32 = 3;
const O_RDWR: i32 = 2;

const PROT_READ: i32 = 1;
const PROT_READ_WRITE: i32 = 3;
const MAP_SHARED: i32 = 1;
const DRM_CAP_SYNCOBJ: u64 = 0x13;
const DRM_CAP_SYNCOBJ_TIMELINE: u64 = 0x14;
const GBM_BO_IMPORT_FD_MODIFIER: u32 = 0x5504;
const DMA_BUF_IOCTL_SYNC: u64 = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_WRITE: u64 = 2;
const DMA_BUF_SYNC_END: u64 = 4;
const ENOTTY: i32 = 25;
const EFD_NONBLOCK: i32 = 0o4000;
const EFD_CLOEXEC: i32 = 0o2000000;
const SYNC_IOC_FILE_INFO: u64 = 0xC038_3E04;
const FUTEX_WAKE: i32 = 1;
#[cfg(target_arch = "aarch64")]
const SYS_FUTEX: i64 = 98;
#[cfg(not(target_arch = "aarch64"))]
const SYS_FUTEX: i64 = 202;
const GBM_BO_USE_RENDERING: u32 = 1 << 2;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const EGL_PLATFORM_GBM_KHR: u32 = 0x31D7;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x0004;
const EGL_NONE: i32 = 0x3038;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_NATIVE_PIXMAP_KHR: u32 = 0x30B0;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE_FD: [i32; 4] = [0x3272, 0x3275, 0x3278, 0x3440];
const EGL_DMA_BUF_PLANE_OFFSET: [i32; 4] = [0x3273, 0x3276, 0x3279, 0x3441];
const EGL_DMA_BUF_PLANE_PITCH: [i32; 4] = [0x3274, 0x3277, 0x327A, 0x3442];
const EGL_DMA_BUF_PLANE_MODIFIER_LO: [i32; 4] = [0x3443, 0x3445, 0x3447, 0x3449];
const EGL_DMA_BUF_PLANE_MODIFIER_HI: [i32; 4] = [0x3444, 0x3446, 0x3448, 0x344A];
const EGL_SYNC_NATIVE_FENCE_ANDROID: u32 = 0x3144;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_NEAREST: u32 = 0x2600;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_COLOR_BUFFER_BIT: u32 = 0x00004000;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_BLEND: u32 = 0x0BE2;
const GL_PIXEL_PACK_BUFFER: u32 = 0x88EB;
const GL_STREAM_READ: u32 = 0x88E1;
const GL_MAP_READ_BIT: u32 = 0x0001;
const MAX_CONCURRENT_READBACKS: usize = 64;
const MAX_SURFACE_DIMENSION: u32 = u16::MAX as u32;
const SC_PAGESIZE: i32 = 30;
const DRM_CLOEXEC: u32 = 0o2000000;
const DRM_RDWR: u32 = 2;
const DRM_IOCTL_I915_GEM_CREATE: u64 = 0xC010_645B;
const DRM_IOCTL_PRIME_HANDLE_TO_FD: u64 = 0xC00C_642D;
const DRM_IOCTL_GEM_CLOSE: u64 = 0x4008_6409;
const AMDGPU_BO_HANDLE_TYPE_DMA_BUF_FD: u32 = 2;
const AMDGPU_GEM_DOMAIN_GTT: u32 = 2;

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn eventfd(initval: u32, flags: i32) -> i32;
    fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
    fn memfd_create(name: *const i8, flags: u32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn syscall(number: i64, ...) -> i64;
    fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, length: usize) -> i32;
    fn dlopen(filename: *const i8, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const i8) -> *mut c_void;
    fn sysconf(name: i32) -> i64;
}

#[repr(C)]
struct SyncFileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    sync_fence_info: u64,
}

#[repr(C)]
struct DmaBufSync {
    flags: u64,
}

#[repr(C)]
struct DrmI915GemCreate {
    size: u64,
    handle: u32,
    pad: u32,
}

#[repr(C)]
struct DrmPrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

#[repr(C)]
struct DrmGemClose {
    handle: u32,
    pad: u32,
}

#[repr(C)]
struct DrmVersion {
    version_major: i32,
    version_minor: i32,
    version_patchlevel: i32,
    name_len: i32,
    name: *mut i8,
    date_len: i32,
    date: *mut i8,
    desc_len: i32,
    desc: *mut i8,
}

#[repr(C)]
struct AmdgpuBufferSizeAlignments {
    size_local: u64,
    size_remote: u64,
}

#[repr(C)]
struct AmdgpuBoAllocRequest {
    alloc_size: u64,
    phys_alignment: u64,
    preferred_heap: u32,
    flags: u64,
}

/// Allocation path whose bytes must be bounded before any backend entry is
/// called (C-X03-BUDGET).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuAllocationKind {
    Target,
    Scratch,
    PlaneAuxiliary,
}

/// One concrete allocation path frozen at instance creation: the use, format,
/// modifier and full plane layout all belong to the rule's applicable domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GpuAllocationUse {
    pub kind: GpuAllocationKind,
    pub fourcc: u32,
    pub modifier: u64,
    pub plane_count: u32,
    /// Alignment and padding the backend applies to this path.
    pub alignment: u64,
}

/// Test-only backend bound declaration.  A `None` profile models a backend
/// that provides a guaranteed rule for every required path over the full
/// X11 surface-size domain.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestAllocationBoundProfile {
    /// False models a device-neutral estimate rather than a backend guarantee.
    pub guaranteed: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub target: bool,
    pub scratch: bool,
    pub auxiliary: bool,
    /// Additional layouts (fourcc, modifier, plane_count) covered beyond the
    /// single-plane linear/implicit XRGB8888 path.
    pub extra_layouts: &'static [(u32, u64, u32)],
}

#[repr(C)]
struct GbmImportFdModifierData {
    width: u32,
    height: u32,
    format: u32,
    num_fds: u32,
    fds: [i32; 4],
    strides: [i32; 4],
    offsets: [i32; 4],
    modifier: u64,
}

const RTLD_NOW: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GpuFormat {
    pub fourcc: u32,
    pub plane_count: u32,
    pub modifier: u64,
    pub color_model: u32,
    pub color_range: u32,
    pub sync_modes: u32,
}

pub struct GpuConfig {
    pub render_node_fd: RawFd,
    pub device_generation: u64,
    pub formats: Vec<GpuFormat>,
    pub timeline: bool,
    pub render_argb: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuCreateError {
    Invalid,
    Limit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuError {
    BadValue,
    BadMatch,
    BadAlloc,
    BadAccess,
    BadIdChoice,
}

impl GpuError {
    pub(crate) fn wire_code(self) -> u8 {
        match self {
            Self::BadValue => ERROR_VALUE,
            Self::BadMatch => ERROR_MATCH,
            Self::BadAlloc => ERROR_ALLOC,
            Self::BadAccess => 10,
            Self::BadIdChoice => 14,
        }
    }
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    if alignment == 0 {
        return None;
    }
    let remainder = value % alignment;
    if remainder == 0 {
        Some(value)
    } else {
        value.checked_add(alignment - remainder)
    }
}

fn linear_allocation_layout(fourcc: u32, modifier: u64, plane_count: u32) -> bool {
    plane_count == 1
        && (fourcc == FORMAT_XRGB8888 || fourcc == FORMAT_ARGB8888)
        && (modifier == MODIFIER_LINEAR || modifier == MODIFIER_INVALID)
}

fn surface_tight_bytes(width: u32, height: u32) -> Option<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
}

#[derive(Clone, Copy, Debug)]
struct MockBoundRule {
    guaranteed: bool,
    all_layouts: bool,
    max_width: u32,
    max_height: u32,
    target: bool,
    scratch: bool,
    auxiliary: bool,
    extra_layouts: &'static [(u32, u64, u32)],
    padding: u64,
    scratch_hint: Option<u64>,
}

impl MockBoundRule {
    fn from_current_hooks() -> Self {
        let profile = TEST_ALLOCATION_BOUND.with(|cell| cell.get());
        let (
            guaranteed,
            all_layouts,
            max_width,
            max_height,
            target,
            scratch,
            auxiliary,
            extra_layouts,
        ) = match profile {
            Some(profile) => (
                profile.guaranteed,
                false,
                profile.max_width,
                profile.max_height,
                profile.target,
                profile.scratch,
                profile.auxiliary,
                profile.extra_layouts,
            ),
            None => (
                true,
                true,
                MAX_SURFACE_DIMENSION,
                MAX_SURFACE_DIMENSION,
                true,
                true,
                true,
                &[][..],
            ),
        };
        Self {
            guaranteed,
            all_layouts,
            max_width,
            max_height,
            target,
            scratch,
            auxiliary,
            extra_layouts,
            padding: TEST_SNAPSHOT_PADDING.with(|cell| cell.get()),
            scratch_hint: TEST_SNAPSHOT_SCRATCH.with(|cell| cell.get()),
        }
    }

    fn covers_layout(&self, fourcc: u32, modifier: u64, plane_count: u32) -> bool {
        if self.all_layouts {
            return true;
        }
        if linear_allocation_layout(fourcc, modifier, plane_count) && fourcc == FORMAT_XRGB8888 {
            return true;
        }
        self.extra_layouts
            .iter()
            .any(|&(layout_fourcc, layout_modifier, layout_planes)| {
                layout_fourcc == fourcc
                    && layout_modifier == modifier
                    && layout_planes == plane_count
            })
    }

    fn covers(&self, usage: GpuAllocationUse) -> Option<(u32, u32)> {
        if !self.guaranteed || !self.covers_layout(usage.fourcc, usage.modifier, usage.plane_count)
        {
            return None;
        }
        let covered = match usage.kind {
            GpuAllocationKind::Target => self.target,
            GpuAllocationKind::Scratch => self.scratch,
            GpuAllocationKind::PlaneAuxiliary => self.auxiliary,
        };
        covered.then_some((self.max_width, self.max_height))
    }

    fn bound(&self, usage: GpuAllocationUse, width: u32, height: u32) -> Option<u64> {
        if width == 0 || height == 0 {
            return Some(0);
        }
        let (max_width, max_height) = self.covers(usage)?;
        if width > max_width || height > max_height {
            return None;
        }
        match usage.kind {
            GpuAllocationKind::PlaneAuxiliary => Some(0),
            GpuAllocationKind::Target => {
                surface_tight_bytes(width, height)?.checked_add(self.padding)
            }
            GpuAllocationKind::Scratch => {
                let tight = surface_tight_bytes(width, height)?;
                Some(self.scratch_hint.unwrap_or(0).max(tight))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum RealBoundRule {
    I915 { page_size: u64 },
    Amdgpu { size_alignment: u64 },
}

impl RealBoundRule {
    fn stride(&self, width: u32) -> Option<u32> {
        let row = u64::from(width).checked_mul(4)?;
        let stride = match self {
            Self::I915 { .. } => row,
            Self::Amdgpu { size_alignment } => align_up(row, *size_alignment)?,
        };
        u32::try_from(stride).ok()
    }

    fn size_alignment(&self) -> u64 {
        match self {
            Self::I915 { page_size } => *page_size,
            Self::Amdgpu { size_alignment } => *size_alignment,
        }
    }

    fn covers_layout(&self, fourcc: u32, modifier: u64, plane_count: u32) -> bool {
        linear_allocation_layout(fourcc, modifier, plane_count)
    }

    fn covers(&self, usage: GpuAllocationUse) -> Option<(u32, u32)> {
        self.covers_layout(usage.fourcc, usage.modifier, usage.plane_count)
            .then_some((MAX_SURFACE_DIMENSION, MAX_SURFACE_DIMENSION))
    }

    fn bound(&self, usage: GpuAllocationUse, width: u32, height: u32) -> Option<u64> {
        if width == 0 || height == 0 {
            return Some(0);
        }
        self.covers(usage)?;
        if usage.kind == GpuAllocationKind::PlaneAuxiliary {
            return Some(0);
        }
        let stride = u64::from(self.stride(width)?);
        let bytes = stride.checked_mul(u64::from(height))?;
        align_up(bytes, self.size_alignment())
    }
}

#[derive(Clone, Copy, Debug)]
enum AllocationBoundRule {
    Mock(MockBoundRule),
    Real(RealBoundRule),
}

impl AllocationBoundRule {
    fn covers(&self, usage: GpuAllocationUse) -> Option<(u32, u32)> {
        match self {
            Self::Mock(rule) => rule.covers(usage),
            Self::Real(rule) => rule.covers(usage),
        }
    }

    fn bound(&self, usage: GpuAllocationUse, width: u32, height: u32) -> Option<u64> {
        match self {
            Self::Mock(rule) => rule.bound(usage, width, height),
            Self::Real(rule) => rule.bound(usage, width, height),
        }
    }

    fn scratch_hint(&self) -> Option<u64> {
        match self {
            Self::Mock(rule) => rule.scratch_hint,
            Self::Real(_) => None,
        }
    }

    fn report(&self) -> String {
        match self {
            Self::Mock(rule) => format!(
                "backend=controlled-mock guaranteed={} domain=1..={}x1..={} padding={} scratch={:?}",
                rule.guaranteed,
                rule.max_width,
                rule.max_height,
                rule.padding,
                rule.scratch_hint
            ),
            Self::Real(RealBoundRule::I915 { page_size }) => format!(
                "driver=i915 basis=linear-gem-page-aligned domain=1..={}x1..={} align={} stride_align=4",
                MAX_SURFACE_DIMENSION, MAX_SURFACE_DIMENSION, page_size
            ),
            Self::Real(RealBoundRule::Amdgpu { size_alignment }) => format!(
                "driver=amdgpu basis=linear-gtt-size-aligned domain=1..={}x1..={} align={} stride_align={}",
                MAX_SURFACE_DIMENSION,
                MAX_SURFACE_DIMENSION,
                size_alignment,
                size_alignment
            ),
        }
    }
}

fn select_snapshot_format(formats: &[GpuFormat], fourcc: u32) -> Option<GpuFormat> {
    let mut candidates: Vec<GpuFormat> = formats
        .iter()
        .copied()
        .filter(|format| format.fourcc == fourcc && format.plane_count == 1)
        .collect();
    candidates.sort_by_key(|format| {
        (
            format.modifier != MODIFIER_LINEAR,
            format.modifier == MODIFIER_INVALID,
            format.modifier,
        )
    });
    candidates.into_iter().next()
}

fn select_export_format(formats: &[GpuFormat], fourcc: u32) -> Option<GpuFormat> {
    let mut candidates: Vec<GpuFormat> = formats
        .iter()
        .copied()
        .filter(|format| {
            format.fourcc == fourcc
                && format.plane_count == 1
                && (format.modifier == MODIFIER_LINEAR || format.modifier == MODIFIER_INVALID)
        })
        .collect();
    candidates.sort_by_key(|format| (format.modifier != MODIFIER_LINEAR, format.modifier));
    candidates.into_iter().next()
}

/// The set of allocation paths the instance can take for its frozen format
/// table.  Selected snapshot and export layouts are the only layouts this
/// implementation allocates; other declared formats are import-only and
/// create no new GPU backing.
fn required_allocation_uses(
    formats: &[GpuFormat],
    render_argb: bool,
) -> BTreeSet<GpuAllocationUse> {
    let mut uses = BTreeSet::new();
    let mut fourccs = vec![FORMAT_XRGB8888];
    if render_argb {
        fourccs.push(FORMAT_ARGB8888);
    }
    for fourcc in fourccs {
        let selected = [
            select_snapshot_format(formats, fourcc),
            select_export_format(formats, fourcc),
        ];
        let mut has_allocation = false;
        for format in selected.into_iter().flatten() {
            has_allocation = true;
            uses.insert(GpuAllocationUse {
                kind: GpuAllocationKind::Target,
                fourcc,
                modifier: format.modifier,
                plane_count: format.plane_count,
                alignment: 0,
            });
            uses.insert(GpuAllocationUse {
                kind: GpuAllocationKind::PlaneAuxiliary,
                fourcc,
                modifier: format.modifier,
                plane_count: format.plane_count,
                alignment: 0,
            });
        }
        if has_allocation {
            let scratch = GpuAllocationUse {
                kind: GpuAllocationKind::Scratch,
                fourcc,
                modifier: MODIFIER_LINEAR,
                plane_count: 1,
                alignment: 0,
            };
            uses.insert(scratch);
            uses.insert(GpuAllocationUse {
                kind: GpuAllocationKind::PlaneAuxiliary,
                ..scratch
            });
        }
    }
    uses
}

fn validate_creation_bounds(
    rule: &AllocationBoundRule,
    formats: &[GpuFormat],
    render_argb: bool,
) -> bool {
    for usage in required_allocation_uses(formats, render_argb) {
        let Some((max_width, max_height)) = rule.covers(usage) else {
            return false;
        };
        if max_width < MAX_SURFACE_DIMENSION || max_height < MAX_SURFACE_DIMENSION {
            return false;
        }
        if rule.bound(usage, 1, 1).is_none()
            || rule
                .bound(usage, MAX_SURFACE_DIMENSION, MAX_SURFACE_DIMENSION)
                .is_none()
        {
            return false;
        }
    }
    true
}

/// How the configured backend can consume one imported source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOutcome {
    Native,
    GpuCopy,
    CpuReadback,
    Unreadable,
}

/// One backend operation performed while resolving a source or materializing
/// an immutable GPU snapshot.  Headless tests assert this sequence at the
/// operation boundary instead of inferring it from a pre-classified outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuOp {
    DirectImport,
    GbmImport,
    GpuCopy,
    Compose,
    CpuReadback,
}

/// Destination rectangle in surface coordinates and the matching source
/// rectangle in pixmap coordinates for one composed Present.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SnapshotPlacement {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) source_x: i32,
    pub(crate) source_y: i32,
}

/// Result of materializing a visible GPU Present.
pub(crate) enum PresentMaterialization {
    /// A full-Surface GPU snapshot; the mock backend also returns the
    /// composed CPU shadow so the X backing mirrors the delivered pixels
    /// without a real-device readback.
    Snapshot(Rc<GpuSnapshot>, Option<Vec<u8>>),
    /// A CPU fallback is needed, but the backend readback is initiated as
    /// bounded work rather than blocking the owner thread (C-X03-FALLBACK).
    ReadbackPending {
        /// True when both GPU import paths failed and the verified explicit
        /// linear source must be read through the bounded CPU worker.
        cpu_only: bool,
        /// Snapshot whose GPU write was already submitted and must stay
        /// retained until its reader settles (C-X03-BUDGET).
        unproven: Option<Rc<GpuSnapshot>>,
        /// Whether the admission reservation is still booked and must be
        /// returned when the fallback settles or fails.
        release_reservation: bool,
    },
    /// An authoritative GPU base exists but cannot be imported or read in
    /// this submission; the caller must not fall back to the legacy CPU
    /// scratch base and instead performs one bounded Present fallback
    /// (C-X03-FALLBACK).
    BaseReadUnavailable {
        /// Whether the admission reservation is still booked and must be
        /// released by the caller; after `commit_reserved` converted it, the
        /// dropped allocations already returned the charge.
        release_reservation: bool,
    },
    BadAlloc,
    BadValue,
    BadMatch,
}

/// Whether a submitted compose produced a verifiable completion fence.
pub(crate) enum ComposeOutcome {
    /// No blit was issued, so the target was never read or written.
    NotSubmitted,
    /// At least one blit was issued; `fence` is the completion proof when
    /// export succeeded, otherwise completion is unproven.
    Submitted { ok: bool, fence: Option<OwnedFd> },
    /// The authoritative base import failed before any blit was issued.
    BaseImportFailed,
}

#[derive(Clone)]
pub(crate) enum SourceReadbackState {
    Initiated,
    Ready(Option<Vec<u32>>),
    TimedOut,
    /// A GPU readback was submitted, but its completion fence could not be exported.
    SubmittedUnproven,
}

/// Fully resolved inputs of one linear CPU readback, owned by the worker
/// thread so the owner never holds a device wait (C-X03-FALLBACK).
pub(crate) struct ReadbackFacts {
    fd: OwnedFd,
    width: u32,
    height: u32,
    depth: u8,
    stride: usize,
    offset: usize,
    sync_fail: bool,
    blocked: bool,
}

/// Billed allocations pinned by one in-flight or cancelled readback until its
/// own completion fence or worker finishes (C-X03-BUDGET).
#[derive(Default)]
pub(crate) struct ReadbackHold {
    snapshot: Option<Rc<GpuSnapshot>>,
    allocations: Vec<Rc<GpuAllocation>>,
}

impl ReadbackHold {
    fn for_snapshot(snapshot: &Rc<GpuSnapshot>) -> Self {
        Self {
            snapshot: Some(Rc::clone(snapshot)),
            allocations: Vec::new(),
        }
    }

    fn for_backing(backing: &GpuPixmapBacking) -> Self {
        let mut allocations = backing.allocations.clone();
        allocations.extend(backing.aux_allocations.iter().cloned());
        Self {
            snapshot: None,
            allocations,
        }
    }

    fn is_empty(&self) -> bool {
        self.snapshot.is_none() && self.allocations.is_empty()
    }
}

/// Three-state result of submitting one asynchronous GLES3 PBO readback.
enum PboSubmitOutcome {
    PreSubmitFailure,
    Submitted(EglPboReadback),
    /// `glReadPixels` was submitted to the GPU, but `finish_fence` failed so
    /// completion is unproven; the PBO and source allocations must stay retained.
    SubmittedUnproven {
        pbo: u32,
        len: usize,
        depth: u8,
    },
}

/// Asynchronous GLES3 PBO readback submitted on the real GPU and polled via
/// its native completion fence without blocking the owner thread.
pub(crate) struct EglPboReadback {
    pbo: u32,
    len: usize,
    depth: u8,
    fence: Option<OwnedFd>,
    hold: ReadbackHold,
    /// Software reservation refunded once this hold leaves the broker.
    software_reservation: u64,
    /// Releases the unified in-flight readback slot when the PBO settles.
    _slot_guard: Option<ReadbackSlotGuard>,
}

/// One cancelled CPU worker kept on the owner thread until its worker exits,
/// pinning the read allocations until the readback finishes (C-X03-BUDGET).
pub(crate) struct RetiredWorkerReadback {
    completion: Arc<ReadbackCompletion>,
    signal: Option<OwnedFd>,
    _hold: ReadbackHold,
    /// Software reservation refunded once this hold leaves the broker.
    software_reservation: u64,
}

pub(crate) struct ReadbackCompletion {
    result: Mutex<Option<(Option<Vec<u8>>, u64)>>,
}

impl ReadbackCompletion {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
        })
    }

    fn complete(&self, bytes: Option<Vec<u8>>, completed_ns: u64) {
        if let Ok(mut slot) = self.result.lock() {
            *slot = Some((bytes, completed_ns));
        }
    }

    fn take(&self) -> Option<(Option<Vec<u8>>, u64)> {
        self.result.lock().ok().and_then(|mut slot| slot.take())
    }

    fn is_ready(&self) -> bool {
        self.result
            .try_lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    }
}

/// Per-instance test gate that holds a worker in flight without blocking the
/// owner thread.
struct ReadbackGate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl ReadbackGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(true),
            cv: Condvar::new(),
        })
    }

    fn open(&self) {
        if let Ok(mut open) = self.open.lock() {
            *open = true;
            self.cv.notify_all();
        }
    }

    fn close(&self) {
        if let Ok(mut open) = self.open.lock() {
            *open = false;
        }
    }

    fn notify(&self) {
        let _guard = self.open.lock();
        self.cv.notify_all();
    }

    fn wait_open_or_cancel(&self, cancel: &AtomicBool) {
        if let Ok(mut open) = self.open.lock() {
            while !*open && !cancel.load(Ordering::Acquire) {
                open = match self.cv.wait(open) {
                    Ok(guard) => guard,
                    Err(_) => break,
                };
            }
        }
    }

    fn wait_open(&self) {
        if let Ok(mut open) = self.open.lock() {
            while !*open {
                open = match self.cv.wait(open) {
                    Ok(guard) => guard,
                    Err(_) => break,
                };
            }
        }
    }
}

/// Releases one bounded readback worker slot when the worker finishes or exits.
struct ReadbackSlotGuard(Arc<AtomicUsize>);

impl Drop for ReadbackSlotGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn cancel_worker_handle(cancel: &mut Option<Arc<AtomicBool>>, gate: &ReadbackGate) {
    if let Some(flag) = cancel.take() {
        flag.store(true, Ordering::Release);
        gate.notify();
    }
}

/// Pending readback work queued behind the unified in-flight slot bound.
pub(crate) enum QueuedReadback {
    Cpu(ReadbackFacts, ReadbackHold),
    PboSnapshot(Rc<GpuSnapshot>),
    PboBacking(GpuPixmapBacking),
}

pub(crate) struct SourceReadbackJob {
    pub(crate) count_readback: bool,
    /// Reads a client source backing rather than the authoritative GPU base
    /// snapshot; the headless blocking hook only holds source readers.
    pub(crate) source: bool,
    pub(crate) initiated_ns: u64,
    pub(crate) state: SourceReadbackState,
    /// True once a GPU PBO readback was submitted without an exported fence.
    pub(crate) unproven_reader: bool,
    /// Software reservation held until this reader's PBO or worker settles.
    software_reservation: u64,
    completion: Option<Arc<ReadbackCompletion>>,
    signal: Option<OwnedFd>,
    cancel: Option<Arc<AtomicBool>>,
    hold: ReadbackHold,
    pbo: Option<EglPboReadback>,
    queued: Option<QueuedReadback>,
}

struct GpuLedger {
    max_bytes: u64,
    used: u64,
    reserved: u64,
    allocations: BTreeMap<(u64, u64), Weak<GpuAllocation>>,
}

pub(crate) struct GpuAllocation {
    ledger: Rc<RefCell<GpuLedger>>,
    pub(crate) key: (u64, u64),
    pub(crate) len: u64,
    pub(crate) fd: Option<OwnedFd>,
}

impl Drop for GpuAllocation {
    fn drop(&mut self) {
        let mut ledger = self.ledger.borrow_mut();
        let dead = ledger
            .allocations
            .get(&self.key)
            .map(|weak| weak.strong_count() == 0)
            .unwrap_or(false);
        if dead {
            ledger.allocations.remove(&self.key);
            ledger.used = ledger.used.saturating_sub(self.len);
        }
    }
}

impl GpuLedger {
    fn new(max_bytes: u64) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            max_bytes,
            used: 0,
            reserved: 0,
            allocations: BTreeMap::new(),
        }))
    }

    fn fits(&self, bytes: u64) -> bool {
        self.max_bytes > 0
            && self
                .used
                .saturating_add(self.reserved)
                .saturating_add(bytes)
                <= self.max_bytes
    }

    fn reserve_snapshot(&mut self, bytes: u64) -> bool {
        if !self.fits(bytes) {
            return false;
        }
        self.reserved += bytes;
        true
    }

    fn release_snapshot(&mut self, bytes: u64) {
        self.reserved = self.reserved.saturating_sub(bytes);
    }

    /// Replace one held reservation with a different amount (used when the
    /// real kernel allocation length is known before any write/commit).
    fn adjust_snapshot(&mut self, old: u64, new: u64) -> bool {
        let base = self.reserved.saturating_sub(old);
        if self.max_bytes == 0
            || self.used.saturating_add(base).saturating_add(new) > self.max_bytes
        {
            return false;
        }
        self.reserved = base + new;
        true
    }

    fn reserve(
        ledger: &Rc<RefCell<Self>>,
        key: (u64, u64),
        len: u64,
        fd: Option<OwnedFd>,
    ) -> Result<Rc<GpuAllocation>, GpuError> {
        let mut state = ledger.borrow_mut();
        if let Some(existing) = state.allocations.get(&key).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        if !state.fits(len) {
            return Err(GpuError::BadAlloc);
        }
        state.used += len;
        let allocation = Rc::new(GpuAllocation {
            ledger: Rc::clone(ledger),
            key,
            len,
            fd,
        });
        state.allocations.insert(key, Rc::downgrade(&allocation));
        Ok(allocation)
    }

    /// Atomically convert admission reservations into real allocation charges.
    /// The check covers every new backing and auxiliary (scratch) object
    /// before any of them is written or published (C-X03-BUDGET).
    fn commit_reserved(
        ledger: &Rc<RefCell<Self>>,
        reserved: u64,
        requests: Vec<((u64, u64), u64, Option<OwnedFd>)>,
    ) -> Result<Vec<Rc<GpuAllocation>>, GpuError> {
        let mut state = ledger.borrow_mut();
        if state.reserved < reserved {
            return Err(GpuError::BadAlloc);
        }
        let mut unique: Vec<((u64, u64), u64, Option<OwnedFd>)> = Vec::new();
        for (key, len, fd) in requests {
            if let Some(existing) = unique.iter_mut().find(|(k, _, _)| *k == key) {
                if len > existing.1 {
                    existing.1 = len;
                }
            } else {
                unique.push((key, len, fd));
            }
        }
        let mut new_total = 0u64;
        for (key, len, _) in &unique {
            let live = state.allocations.get(key).and_then(Weak::upgrade).is_some();
            if !live {
                new_total = new_total.checked_add(*len).ok_or(GpuError::BadAlloc)?;
            }
        }
        let remaining_reserved = state.reserved.saturating_sub(reserved);
        if state.max_bytes == 0
            || state
                .used
                .saturating_add(remaining_reserved)
                .saturating_add(new_total)
                > state.max_bytes
        {
            return Err(GpuError::BadAlloc);
        }
        state.reserved = remaining_reserved;
        state.used = state.used.saturating_add(new_total);
        let mut out = Vec::with_capacity(unique.len());
        for (key, len, fd) in unique {
            if let Some(existing) = state.allocations.get(&key).and_then(Weak::upgrade) {
                out.push(existing);
            } else {
                let allocation = Rc::new(GpuAllocation {
                    ledger: Rc::clone(ledger),
                    key,
                    len,
                    fd,
                });
                state.allocations.insert(key, Rc::downgrade(&allocation));
                out.push(allocation);
            }
        }
        Ok(out)
    }
}

struct RealLibs {
    gbm_create_device: unsafe extern "C" fn(i32) -> *mut c_void,
    gbm_device_destroy: unsafe extern "C" fn(*mut c_void),
    gbm_device_get_format_modifier_plane_count: unsafe extern "C" fn(*mut c_void, u32, u64) -> i32,
    gbm_device_is_format_supported: unsafe extern "C" fn(*mut c_void, u32, u32) -> i32,
    gbm_bo_destroy: unsafe extern "C" fn(*mut c_void),
    gbm_bo_import: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32) -> *mut c_void,
    drm_get_version: unsafe extern "C" fn(i32) -> *mut DrmVersion,
    drm_free_version: unsafe extern "C" fn(*mut DrmVersion),
    drm_get_node_type_from_fd: unsafe extern "C" fn(i32) -> i32,
    drm_get_cap: unsafe extern "C" fn(i32, u64, *mut u64) -> i32,
    drm_syncobj_create: unsafe extern "C" fn(i32, u32, *mut u32) -> i32,
    drm_syncobj_destroy: unsafe extern "C" fn(i32, u32) -> i32,
    drm_syncobj_export_sync_file: unsafe extern "C" fn(i32, u32, *mut i32) -> i32,
    drm_syncobj_transfer: unsafe extern "C" fn(i32, u32, u64, u32, u64, u32) -> i32,
    drm_syncobj_fd_to_handle: unsafe extern "C" fn(i32, i32, *mut u32) -> i32,
    drm_syncobj_query: unsafe extern "C" fn(i32, *const u32, *mut u64, u32) -> i32,
    drm_syncobj_timeline_signal: unsafe extern "C" fn(i32, *const u32, *const u64, u32) -> i32,
    egl_initialize: unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32,
    egl_bind_api: unsafe extern "C" fn(u32) -> u32,
    egl_choose_config:
        unsafe extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32,
    egl_create_context:
        unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void,
    egl_make_current:
        unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32,
    egl_destroy_context: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32,
    egl_terminate: unsafe extern "C" fn(*mut c_void) -> u32,
    egl_get_platform_display: unsafe extern "C" fn(u32, *mut c_void, *const i32) -> *mut c_void,
    egl_create_image:
        unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void,
    egl_destroy_image: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32,
    egl_create_sync: unsafe extern "C" fn(*mut c_void, u32, *const i32) -> *mut c_void,
    egl_destroy_sync: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32,
    egl_dup_native_fence: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32,
    gl_gen_textures: unsafe extern "C" fn(i32, *mut u32),
    gl_delete_textures: unsafe extern "C" fn(i32, *const u32),
    gl_bind_texture: unsafe extern "C" fn(u32, u32),
    gl_tex_parameteri: unsafe extern "C" fn(u32, u32, i32),
    gl_gen_framebuffers: unsafe extern "C" fn(i32, *mut u32),
    gl_delete_framebuffers: unsafe extern "C" fn(i32, *const u32),
    gl_bind_framebuffer: unsafe extern "C" fn(u32, u32),
    gl_framebuffer_texture_2d: unsafe extern "C" fn(u32, u32, u32, u32, i32),
    gl_check_framebuffer_status: unsafe extern "C" fn(u32) -> u32,
    gl_disable: unsafe extern "C" fn(u32),
    gl_enable: unsafe extern "C" fn(u32),
    gl_scissor: unsafe extern "C" fn(i32, i32, i32, i32),
    gl_flush: unsafe extern "C" fn(),
    gl_get_error: unsafe extern "C" fn() -> u32,
    gl_image_target_texture: unsafe extern "C" fn(u32, *mut c_void),
    gl_blit_framebuffer: unsafe extern "C" fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32),
    gl_read_pixels: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    gl_gen_buffers: Option<unsafe extern "C" fn(i32, *mut u32)>,
    gl_delete_buffers: Option<unsafe extern "C" fn(i32, *const u32)>,
    gl_bind_buffer: Option<unsafe extern "C" fn(u32, u32)>,
    gl_buffer_data: Option<unsafe extern "C" fn(u32, isize, *const c_void, u32)>,
    gl_map_buffer_range: Option<unsafe extern "C" fn(u32, isize, isize, u32) -> *mut c_void>,
    gl_unmap_buffer: Option<unsafe extern "C" fn(u32) -> u8>,
}

fn load_real_libs() -> Option<RealLibs> {
    // SAFETY: dlopen/dlsym only resolve symbols from system libraries; the
    // names are static NUL-terminated strings.
    unsafe {
        let gbm = dlopen(c"libgbm.so.1".as_ptr(), RTLD_NOW);
        let drm = dlopen(c"libdrm.so.2".as_ptr(), RTLD_NOW);
        let egl = dlopen(c"libEGL.so.1".as_ptr(), RTLD_NOW);
        let gles = dlopen(c"libGLESv2.so.2".as_ptr(), RTLD_NOW);
        if gbm.is_null() || drm.is_null() || egl.is_null() || gles.is_null() {
            return None;
        }
        let sym = |handle: *mut c_void, name: &CStr| dlsym(handle, name.as_ptr());
        let gbm_create = sym(gbm, c"gbm_create_device");
        let gbm_destroy = sym(gbm, c"gbm_device_destroy");
        let gbm_planes = sym(gbm, c"gbm_device_get_format_modifier_plane_count");
        let gbm_format_supported = sym(gbm, c"gbm_device_is_format_supported");
        let gbm_bo_destroy = sym(gbm, c"gbm_bo_destroy");
        let gbm_bo_import = sym(gbm, c"gbm_bo_import");
        let drm_get_version = sym(drm, c"drmGetVersion");
        let drm_free_version = sym(drm, c"drmFreeVersion");
        let drm_node = sym(drm, c"drmGetNodeTypeFromFd");
        let drm_get_cap = sym(drm, c"drmGetCap");
        let syncobj_create = sym(drm, c"drmSyncobjCreate");
        let syncobj_destroy = sym(drm, c"drmSyncobjDestroy");
        let syncobj_export = sym(drm, c"drmSyncobjExportSyncFile");
        let syncobj_transfer = sym(drm, c"drmSyncobjTransfer");
        let syncobj_fd = sym(drm, c"drmSyncobjFDToHandle");
        let syncobj_query = sym(drm, c"drmSyncobjQuery");
        let syncobj_signal = sym(drm, c"drmSyncobjTimelineSignal");
        let egl_initialize = sym(egl, c"eglInitialize");
        let egl_bind_api = sym(egl, c"eglBindAPI");
        let egl_choose_config = sym(egl, c"eglChooseConfig");
        let egl_create_context = sym(egl, c"eglCreateContext");
        let egl_make_current = sym(egl, c"eglMakeCurrent");
        let egl_destroy_context = sym(egl, c"eglDestroyContext");
        let egl_terminate = sym(egl, c"eglTerminate");
        let egl_get_proc = sym(egl, c"eglGetProcAddress");
        let gles_sym = |name: &CStr| dlsym(gles, name.as_ptr());
        let gl_gen_textures = gles_sym(c"glGenTextures");
        let gl_delete_textures = gles_sym(c"glDeleteTextures");
        let gl_bind_texture = gles_sym(c"glBindTexture");
        let gl_tex_parameteri = gles_sym(c"glTexParameteri");
        let gl_gen_framebuffers = gles_sym(c"glGenFramebuffers");
        let gl_delete_framebuffers = gles_sym(c"glDeleteFramebuffers");
        let gl_bind_framebuffer = gles_sym(c"glBindFramebuffer");
        let gl_framebuffer_texture_2d = gles_sym(c"glFramebufferTexture2D");
        let gl_check_framebuffer_status = gles_sym(c"glCheckFramebufferStatus");
        let gl_disable = gles_sym(c"glDisable");
        let gl_enable = gles_sym(c"glEnable");
        let gl_scissor = gles_sym(c"glScissor");
        let gl_flush = gles_sym(c"glFlush");
        let gl_get_error = gles_sym(c"glGetError");
        let gl_read_pixels = gles_sym(c"glReadPixels");
        if gbm_create.is_null()
            || gbm_destroy.is_null()
            || gbm_planes.is_null()
            || gbm_format_supported.is_null()
            || gbm_bo_destroy.is_null()
            || gbm_bo_import.is_null()
            || drm_get_version.is_null()
            || drm_free_version.is_null()
            || drm_node.is_null()
            || drm_get_cap.is_null()
            || syncobj_create.is_null()
            || syncobj_destroy.is_null()
            || syncobj_export.is_null()
            || syncobj_transfer.is_null()
            || syncobj_fd.is_null()
            || syncobj_query.is_null()
            || syncobj_signal.is_null()
            || egl_initialize.is_null()
            || egl_bind_api.is_null()
            || egl_choose_config.is_null()
            || egl_create_context.is_null()
            || egl_make_current.is_null()
            || egl_destroy_context.is_null()
            || egl_terminate.is_null()
            || egl_get_proc.is_null()
            || gl_gen_textures.is_null()
            || gl_delete_textures.is_null()
            || gl_bind_texture.is_null()
            || gl_tex_parameteri.is_null()
            || gl_gen_framebuffers.is_null()
            || gl_delete_framebuffers.is_null()
            || gl_bind_framebuffer.is_null()
            || gl_framebuffer_texture_2d.is_null()
            || gl_check_framebuffer_status.is_null()
            || gl_disable.is_null()
            || gl_enable.is_null()
            || gl_scissor.is_null()
            || gl_flush.is_null()
            || gl_get_error.is_null()
            || gl_read_pixels.is_null()
        {
            return None;
        }
        let egl_get_proc_addr: unsafe extern "C" fn(*const i8) -> *mut c_void =
            std::mem::transmute(egl_get_proc);
        let proc = |name: &CStr| egl_get_proc_addr(name.as_ptr());
        let platform = {
            let core = sym(egl, c"eglGetPlatformDisplay");
            if core.is_null() {
                proc(c"eglGetPlatformDisplayEXT")
            } else {
                core
            }
        };
        let create_image = proc(c"eglCreateImageKHR");
        let destroy_image = proc(c"eglDestroyImageKHR");
        let image_target = proc(c"glEGLImageTargetTexture2DOES");
        let create_sync = proc(c"eglCreateSyncKHR");
        let destroy_sync = proc(c"eglDestroySyncKHR");
        let dup_fence = proc(c"eglDupNativeFenceFDANDROID");
        let blit = {
            let p = proc(c"glBlitFramebuffer");
            if p.is_null() {
                gles_sym(c"glBlitFramebuffer")
            } else {
                p
            }
        };
        let opt_gl = |name: &CStr| {
            let p = proc(name);
            if p.is_null() {
                gles_sym(name)
            } else {
                p
            }
        };
        let gl_gen_buffers = opt_gl(c"glGenBuffers");
        let gl_delete_buffers = opt_gl(c"glDeleteBuffers");
        let gl_bind_buffer = opt_gl(c"glBindBuffer");
        let gl_buffer_data = opt_gl(c"glBufferData");
        let gl_map_buffer_range = opt_gl(c"glMapBufferRange");
        let gl_unmap_buffer = opt_gl(c"glUnmapBuffer");
        if platform.is_null()
            || create_image.is_null()
            || destroy_image.is_null()
            || image_target.is_null()
            || create_sync.is_null()
            || destroy_sync.is_null()
            || dup_fence.is_null()
            || blit.is_null()
        {
            return None;
        }
        Some(RealLibs {
            gbm_create_device: std::mem::transmute(gbm_create),
            gbm_device_destroy: std::mem::transmute(gbm_destroy),
            gbm_device_get_format_modifier_plane_count: std::mem::transmute(gbm_planes),
            gbm_device_is_format_supported: std::mem::transmute(gbm_format_supported),
            gbm_bo_destroy: std::mem::transmute(gbm_bo_destroy),
            gbm_bo_import: std::mem::transmute(gbm_bo_import),
            drm_get_version: std::mem::transmute(drm_get_version),
            drm_free_version: std::mem::transmute(drm_free_version),
            drm_get_node_type_from_fd: std::mem::transmute(drm_node),
            drm_get_cap: std::mem::transmute(drm_get_cap),
            drm_syncobj_create: std::mem::transmute(syncobj_create),
            drm_syncobj_destroy: std::mem::transmute(syncobj_destroy),
            drm_syncobj_export_sync_file: std::mem::transmute(syncobj_export),
            drm_syncobj_transfer: std::mem::transmute(syncobj_transfer),
            drm_syncobj_fd_to_handle: std::mem::transmute(syncobj_fd),
            drm_syncobj_query: std::mem::transmute(syncobj_query),
            drm_syncobj_timeline_signal: std::mem::transmute(syncobj_signal),
            egl_initialize: std::mem::transmute(egl_initialize),
            egl_bind_api: std::mem::transmute(egl_bind_api),
            egl_choose_config: std::mem::transmute(egl_choose_config),
            egl_create_context: std::mem::transmute(egl_create_context),
            egl_make_current: std::mem::transmute(egl_make_current),
            egl_destroy_context: std::mem::transmute(egl_destroy_context),
            egl_terminate: std::mem::transmute(egl_terminate),
            egl_get_platform_display: std::mem::transmute(platform),
            egl_create_image: std::mem::transmute(create_image),
            egl_destroy_image: std::mem::transmute(destroy_image),
            egl_create_sync: std::mem::transmute(create_sync),
            egl_destroy_sync: std::mem::transmute(destroy_sync),
            egl_dup_native_fence: std::mem::transmute(dup_fence),
            gl_gen_textures: std::mem::transmute(gl_gen_textures),
            gl_delete_textures: std::mem::transmute(gl_delete_textures),
            gl_bind_texture: std::mem::transmute(gl_bind_texture),
            gl_tex_parameteri: std::mem::transmute(gl_tex_parameteri),
            gl_gen_framebuffers: std::mem::transmute(gl_gen_framebuffers),
            gl_delete_framebuffers: std::mem::transmute(gl_delete_framebuffers),
            gl_bind_framebuffer: std::mem::transmute(gl_bind_framebuffer),
            gl_framebuffer_texture_2d: std::mem::transmute(gl_framebuffer_texture_2d),
            gl_check_framebuffer_status: std::mem::transmute(gl_check_framebuffer_status),
            gl_disable: std::mem::transmute(gl_disable),
            gl_enable: std::mem::transmute(gl_enable),
            gl_scissor: std::mem::transmute(gl_scissor),
            gl_flush: std::mem::transmute(gl_flush),
            gl_get_error: std::mem::transmute(gl_get_error),
            gl_image_target_texture: std::mem::transmute(image_target),
            gl_blit_framebuffer: std::mem::transmute(blit),
            gl_read_pixels: std::mem::transmute(gl_read_pixels),
            gl_gen_buffers: (!gl_gen_buffers.is_null())
                .then(|| std::mem::transmute(gl_gen_buffers)),
            gl_delete_buffers: (!gl_delete_buffers.is_null())
                .then(|| std::mem::transmute(gl_delete_buffers)),
            gl_bind_buffer: (!gl_bind_buffer.is_null())
                .then(|| std::mem::transmute(gl_bind_buffer)),
            gl_buffer_data: (!gl_buffer_data.is_null())
                .then(|| std::mem::transmute(gl_buffer_data)),
            gl_map_buffer_range: (!gl_map_buffer_range.is_null())
                .then(|| std::mem::transmute(gl_map_buffer_range)),
            gl_unmap_buffer: (!gl_unmap_buffer.is_null())
                .then(|| std::mem::transmute(gl_unmap_buffer)),
        })
    }
}

/// Verify at creation that the authorized render node can convert timeline
/// points to sync_files and signal release points (C-X03-ADMIT).
fn probe_real_timeline_capability(libs: &RealLibs, device_fd: RawFd) -> bool {
    // SAFETY: all handles are created and destroyed on this device fd.
    unsafe {
        let mut syncobj = 0u64;
        if (libs.drm_get_cap)(device_fd, DRM_CAP_SYNCOBJ, &mut syncobj) != 0 || syncobj == 0 {
            return false;
        }
        let mut timeline = 0u64;
        if (libs.drm_get_cap)(device_fd, DRM_CAP_SYNCOBJ_TIMELINE, &mut timeline) != 0
            || timeline == 0
        {
            return false;
        }
        let mut source = 0u32;
        if (libs.drm_syncobj_create)(device_fd, 0, &mut source) != 0 {
            return false;
        }
        let mut target = 0u32;
        if (libs.drm_syncobj_create)(device_fd, 0, &mut target) != 0 {
            (libs.drm_syncobj_destroy)(device_fd, source);
            return false;
        }
        let mut ok = true;
        let mut source_point = [1u64];
        ok &= (libs.drm_syncobj_timeline_signal)(device_fd, &source, source_point.as_mut_ptr(), 1)
            == 0;
        ok &= (libs.drm_syncobj_transfer)(device_fd, target, 2, source, 0, 0) == 0;
        let mut queried = 0u64;
        ok &= (libs.drm_syncobj_query)(device_fd, &target, &mut queried, 1) == 0 && queried >= 2;
        let mut sync_file = -1i32;
        if ok
            && (libs.drm_syncobj_export_sync_file)(device_fd, target, &mut sync_file) == 0
            && sync_file >= 0
        {
            close(sync_file);
        } else {
            ok = false;
        }
        let mut release = 0u32;
        if ok && (libs.drm_syncobj_create)(device_fd, 0, &mut release) == 0 {
            let mut release_point = [7u64];
            ok &= (libs.drm_syncobj_timeline_signal)(
                device_fd,
                &release,
                release_point.as_mut_ptr(),
                1,
            ) == 0;
            let mut query = 0u64;
            ok &= (libs.drm_syncobj_query)(device_fd, &release, &mut query, 1) == 0 && query >= 7;
            (libs.drm_syncobj_destroy)(device_fd, release);
        } else {
            ok = false;
        }
        (libs.drm_syncobj_destroy)(device_fd, source);
        (libs.drm_syncobj_destroy)(device_fd, target);
        ok
    }
}

/// A real X shared fence (`xshmfence`): one 4-byte shared-memory word whose
/// triggered state is the value 1 (0 untriggered, -1 contended waiter).
pub(crate) struct SharedFence {
    fd: OwnedFd,
    address: *mut AtomicU32,
}

impl SharedFence {
    pub(crate) fn new(fd: OwnedFd) -> Option<Self> {
        let raw = fd.as_raw_fd();
        let metadata = descriptor_metadata(raw)?;
        if metadata.mode() & S_IFMT != S_IFREG || metadata.size() != 4 {
            return None;
        }
        // Both the producer and server must be able to observe and trigger
        // the shared word.
        // SAFETY: fcntl only reads descriptor flags.
        let flags = unsafe { fcntl(raw, F_GETFL) };
        if flags < 0 || flags & O_ACCMODE != O_RDWR {
            return None;
        }
        let target = std::fs::read_link(format!("/proc/self/fd/{raw}"))
            .ok()?
            .to_string_lossy()
            .into_owned();
        // xshmfence uses either a memfd, a POSIX shm object, or an unlinked
        // temporary file.  Ordinary named files are not shared fences.
        let shared_kind =
            target.contains("memfd:") || target.starts_with("/dev/shm/") || metadata.nlink() == 0;
        if !shared_kind {
            return None;
        }
        // SAFETY: the mapping is owned by this struct and unmapped on drop.
        let address = unsafe { mmap(std::ptr::null_mut(), 4, PROT_READ_WRITE, MAP_SHARED, raw, 0) };
        if address.is_null() || address as isize == -1 {
            return None;
        }
        Some(Self {
            fd,
            address: address.cast::<AtomicU32>(),
        })
    }

    pub(crate) fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub(crate) fn query(&self) -> bool {
        // SAFETY: the mapping is a valid 4-byte atomic word.
        unsafe { (*self.address).load(Ordering::Acquire) == 1 }
    }

    pub(crate) fn trigger(&self) {
        // Mirror xshmfence_trigger: 0 -> 1; a waiter marked the word -1 and
        // requires a futex wake after the transition.
        // SAFETY: the mapping is a valid 4-byte atomic word.
        unsafe {
            loop {
                let value = (*self.address).load(Ordering::Acquire);
                if value == 1 {
                    return;
                }
                if value == 0 {
                    if (*self.address)
                        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        return;
                    }
                    continue;
                }
                if value == u32::MAX {
                    if (*self.address)
                        .compare_exchange(u32::MAX, 1, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        let _ = syscall(
                            SYS_FUTEX,
                            self.address,
                            FUTEX_WAKE,
                            i32::MAX,
                            std::ptr::null_mut::<c_void>(),
                            std::ptr::null_mut::<c_void>(),
                            0,
                        );
                    }
                    return;
                }
                (*self.address).store(1, Ordering::Release);
                return;
            }
        }
    }

    pub(crate) fn reset(&self) {
        // SAFETY: the mapping is a valid 4-byte atomic word.
        unsafe {
            let _ = (*self.address).compare_exchange(1, 0, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

impl Drop for SharedFence {
    fn drop(&mut self) {
        // SAFETY: the mapping was returned by mmap above.
        unsafe {
            munmap(self.address.cast::<c_void>(), 4);
        }
    }
}

/// A kernel `sync_file` recognises `SYNC_IOC_FILE_INFO`; pipes, memfds and
/// other anonymous descriptors do not.
pub(crate) fn is_sync_file_fd(fd: RawFd) -> bool {
    if fd < 0 {
        return false;
    }
    let mut info = SyncFileInfo {
        name: [0; 32],
        status: 0,
        flags: 0,
        num_fences: 0,
        pad: 0,
        sync_fence_info: 0,
    };
    // SAFETY: `info` is a live C-layout record for SYNC_IOC_FILE_INFO.
    unsafe { ioctl(fd, SYNC_IOC_FILE_INFO, &mut info) == 0 }
}

/// Kernel `sync_file_info.status` is positive once the fence signalled,
/// `0` while active and negative for an errored fence.  `None` means the
/// descriptor is not a sync_file (or the query failed), so callers must not
/// treat an unknown device result as ready.
pub(crate) fn sync_file_ready(fd: RawFd) -> Option<bool> {
    if fd < 0 || TEST_SYNC_FILE_QUERY_FAIL.with(|cell| cell.get()) {
        return None;
    }
    let mut info = SyncFileInfo {
        name: [0; 32],
        status: 0,
        flags: 0,
        num_fences: 0,
        pad: 0,
        sync_fence_info: 0,
    };
    // SAFETY: `info` is a live C-layout record for SYNC_IOC_FILE_INFO.
    if unsafe { ioctl(fd, SYNC_IOC_FILE_INFO, &mut info) } != 0 {
        return None;
    }
    Some(info.status > 0)
}

/// Only the controlled headless acquire pipe may use the generic poll
/// readiness rule; a real sync_file whose status query failed stays unknown
/// (C-X03-BUDGET).
fn is_mock_completion_pipe(fd: RawFd) -> bool {
    descriptor_metadata(fd).is_some_and(|metadata| metadata.mode() & S_IFMT == 0o010000)
}

/// Completion proof readiness for a real sync_file or the headless pipe
/// fixture; an unknown descriptor result is never treated as ready.
fn completion_fence_ready(fd: RawFd) -> bool {
    match sync_file_ready(fd) {
        Some(ready) => ready,
        None if is_mock_completion_pipe(fd)
            && !TEST_SYNC_FILE_QUERY_FAIL.with(|cell| cell.get()) =>
        {
            crate::sync::fd_readable(fd)
        }
        None => false,
    }
}

/// A DRM syncobj descriptor is an anonymous inode named `syncobj_file` (or `drm-syncobj`).
pub(crate) fn is_drm_syncobj_fd(fd: RawFd) -> bool {
    if fd < 0 {
        return false;
    }
    let Some(metadata) = descriptor_metadata(fd) else {
        return false;
    };
    if metadata.mode() & S_IFMT != 0 {
        return false;
    }
    std::fs::read_link(format!("/proc/self/fd/{fd}")).is_ok_and(|target| {
        let name = target.to_string_lossy();
        name.contains("syncobj_file") || name.contains("drm-syncobj")
    })
}

pub(crate) fn is_valid_release_fence_fd(fd: RawFd) -> bool {
    is_sync_file_fd(fd) || test_release_fence_entry(fd).is_some()
}

struct RealEgl {
    libs: Rc<RealLibs>,
    gbm: *mut c_void,
    display: *mut c_void,
    context: *mut c_void,
}

impl RealEgl {
    fn new(gbm: *mut c_void, libs: Rc<RealLibs>) -> Option<Self> {
        // SAFETY: `gbm` is the live device created in `GpuBroker::new`.
        let display =
            unsafe { (libs.egl_get_platform_display)(EGL_PLATFORM_GBM_KHR, gbm, std::ptr::null()) };
        if display.is_null() {
            return None;
        }
        let mut major = 0;
        let mut minor = 0;
        // SAFETY: `display` is an EGLDisplay from eglGetPlatformDisplay.
        let initialized = unsafe { (libs.egl_initialize)(display, &mut major, &mut minor) };
        if initialized == 0 {
            return None;
        }
        let cleanup_display = |libs: &RealLibs| {
            // SAFETY: `display` was initialized above and is no longer used.
            unsafe {
                (libs.egl_terminate)(display);
            }
        };
        // SAFETY: `display` is initialized and errors are reported by return.
        if unsafe { (libs.egl_bind_api)(EGL_OPENGL_ES_API) } == 0 {
            cleanup_display(&libs);
            return None;
        }
        let config_attrs = [EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE];
        let mut config: *mut c_void = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: the attribute list is terminated by EGL_NONE.
        let chosen = unsafe {
            (libs.egl_choose_config)(display, config_attrs.as_ptr(), &mut config, 1, &mut count)
        };
        if chosen == 0 || count == 0 || config.is_null() {
            cleanup_display(&libs);
            return None;
        }
        let context_attrs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
        // SAFETY: `config` is a valid EGLConfig for `display`.
        let context = unsafe {
            (libs.egl_create_context)(
                display,
                config,
                std::ptr::null_mut(),
                context_attrs.as_ptr(),
            )
        };
        if context.is_null() {
            cleanup_display(&libs);
            return None;
        }
        // SAFETY: the surfaceless context is valid for this display.
        let made_current = unsafe {
            (libs.egl_make_current)(display, std::ptr::null_mut(), std::ptr::null_mut(), context)
        };
        if made_current == 0 {
            // SAFETY: context was created by the same display.
            unsafe {
                (libs.egl_destroy_context)(display, context);
            }
            cleanup_display(&libs);
            return None;
        }
        Some(Self {
            libs,
            gbm,
            display,
            context,
        })
    }

    fn bind(&self) {
        // SAFETY: display and context are live EGL objects owned by self.
        unsafe {
            (self.libs.egl_make_current)(
                self.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                self.context,
            );
        }
    }

    fn import_image(
        &self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        plane_count: usize,
        fds: &[RawFd],
        strides: &[u32; 4],
        offsets: &[u32; 4],
    ) -> Option<*mut c_void> {
        if plane_count == 0 || plane_count > 4 || fds.len() < plane_count {
            return None;
        }
        let mut attrs: Vec<i32> = Vec::with_capacity(8 + plane_count * 8);
        attrs.extend_from_slice(&[
            EGL_WIDTH,
            width as i32,
            EGL_HEIGHT,
            height as i32,
            EGL_LINUX_DRM_FOURCC_EXT,
            fourcc as i32,
        ]);
        for index in 0..plane_count {
            attrs.extend_from_slice(&[
                EGL_DMA_BUF_PLANE_FD[index],
                fds[index],
                EGL_DMA_BUF_PLANE_OFFSET[index],
                offsets[index] as i32,
                EGL_DMA_BUF_PLANE_PITCH[index],
                strides[index] as i32,
            ]);
            if modifier != MODIFIER_INVALID {
                attrs.extend_from_slice(&[
                    EGL_DMA_BUF_PLANE_MODIFIER_LO[index],
                    (modifier & 0xffff_ffff) as i32,
                    EGL_DMA_BUF_PLANE_MODIFIER_HI[index],
                    (modifier >> 32) as i32,
                ]);
            }
        }
        attrs.push(EGL_NONE);
        // SAFETY: descriptor list is live for this call and terminated.
        let image = unsafe {
            (self.libs.egl_create_image)(
                self.display,
                std::ptr::null_mut(),
                EGL_LINUX_DMA_BUF_EXT,
                std::ptr::null_mut(),
                attrs.as_ptr(),
            )
        };
        if image.is_null() {
            None
        } else {
            Some(image)
        }
    }

    fn destroy_image(&self, image: *mut c_void) {
        // SAFETY: `image` was created by this display.
        unsafe {
            (self.libs.egl_destroy_image)(self.display, image);
        }
    }

    /// Import a DMA-BUF through GBM and expose it as an EGL native pixmap.
    /// This is the verifiable device-side copy fallback when the direct
    /// EGL_LINUX_DMA_BUF_EXT import is unavailable.
    fn import_gbm_image(
        &self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        plane_count: usize,
        fds: &[RawFd],
        strides: &[u32; 4],
        offsets: &[u32; 4],
    ) -> Option<(*mut c_void, *mut c_void)> {
        if plane_count == 0 || plane_count > 4 || fds.len() < plane_count {
            return None;
        }
        let mut data = GbmImportFdModifierData {
            width,
            height,
            format: fourcc,
            num_fds: plane_count as u32,
            fds: [-1; 4],
            strides: [0; 4],
            offsets: [0; 4],
            modifier,
        };
        for index in 0..plane_count {
            data.fds[index] = fds[index];
            data.strides[index] = strides[index] as i32;
            data.offsets[index] = offsets[index] as i32;
        }
        // SAFETY: the GBM import record and descriptor list are live here.
        let bo = unsafe {
            (self.libs.gbm_bo_import)(
                self.gbm,
                GBM_BO_IMPORT_FD_MODIFIER,
                (&mut data as *mut GbmImportFdModifierData).cast(),
                GBM_BO_USE_RENDERING,
            )
        };
        if bo.is_null() {
            return None;
        }
        // SAFETY: `bo` came from this GBM device.
        let image = unsafe {
            (self.libs.egl_create_image)(
                self.display,
                std::ptr::null_mut(),
                EGL_NATIVE_PIXMAP_KHR,
                bo,
                [EGL_NONE].as_ptr(),
            )
        };
        if image.is_null() {
            // SAFETY: `bo` is live and unused after the failed image create.
            unsafe { (self.libs.gbm_bo_destroy)(bo) };
            return None;
        }
        Some((image, bo))
    }

    fn destroy_gbm_image(&self, image: *mut c_void, bo: *mut c_void) {
        // SAFETY: both handles came from `import_gbm_image`.
        unsafe {
            (self.libs.egl_destroy_image)(self.display, image);
            (self.libs.gbm_bo_destroy)(bo);
        }
    }

    /// Blit a source EGL image over the whole destination image through two
    /// framebuffer bindings.  The source is the billed scratch allocation;
    /// no unbilled GL texture storage is created here (C-X03-BUDGET).
    fn copy_image_to_image(
        &self,
        width: u32,
        height: u32,
        destination: *mut c_void,
        source_image: *mut c_void,
    ) -> bool {
        self.bind();
        // SAFETY: all GL calls below use objects created and deleted here.
        unsafe {
            let (gl_gen_textures, gl_delete_textures) =
                (self.libs.gl_gen_textures, self.libs.gl_delete_textures);
            let (gl_gen_framebuffers, gl_delete_framebuffers) = (
                self.libs.gl_gen_framebuffers,
                self.libs.gl_delete_framebuffers,
            );
            let mut dst_texture = 0u32;
            gl_gen_textures(1, &mut dst_texture);
            (self.libs.gl_bind_texture)(GL_TEXTURE_2D, dst_texture);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, destination);
            let mut dst_fbo = 0u32;
            gl_gen_framebuffers(1, &mut dst_fbo);
            (self.libs.gl_bind_framebuffer)(GL_DRAW_FRAMEBUFFER, dst_fbo);
            (self.libs.gl_framebuffer_texture_2d)(
                GL_DRAW_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                dst_texture,
                0,
            );

            let mut src_texture = 0u32;
            gl_gen_textures(1, &mut src_texture);
            (self.libs.gl_bind_texture)(GL_TEXTURE_2D, src_texture);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, source_image);
            let mut src_fbo = 0u32;
            gl_gen_framebuffers(1, &mut src_fbo);
            (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, src_fbo);
            (self.libs.gl_framebuffer_texture_2d)(
                GL_READ_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                src_texture,
                0,
            );
            let good = (self.libs.gl_check_framebuffer_status)(GL_READ_FRAMEBUFFER) == 0x8CD5
                && (self.libs.gl_check_framebuffer_status)(GL_DRAW_FRAMEBUFFER) == 0x8CD5;
            let mut ok = false;
            if good {
                (self.libs.gl_disable)(GL_SCISSOR_TEST);
                (self.libs.gl_disable)(GL_BLEND);
                (self.libs.gl_blit_framebuffer)(
                    0,
                    0,
                    width as i32,
                    height as i32,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    GL_COLOR_BUFFER_BIT,
                    GL_NEAREST,
                );
                ok = (self.libs.gl_get_error)() == 0;
            }
            gl_delete_framebuffers(1, &src_fbo);
            gl_delete_framebuffers(1, &dst_fbo);
            gl_delete_textures(1, &src_texture);
            gl_delete_textures(1, &dst_texture);
            ok
        }
    }

    /// Compose a full-Surface snapshot on the authorized device: stage the
    /// Surface's base content in the billed scratch allocation, copy it to the
    /// fresh snapshot allocation, overlay software-damaged rectangles, then
    /// blit the already imported source (direct EGL or GBM copy path) over the
    /// destination rectangles.  No source readback or `glFinish` runs here;
    /// completion is reported through the returned native fence.
    #[allow(clippy::too_many_arguments)]
    fn compose_snapshot(
        &self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        snapshot_fd: RawFd,
        snapshot_stride: u32,
        scratch: Option<(RawFd, u32, u32, u64)>,
        overlay: &[Damage],
        placements: &[SnapshotPlacement],
        imported: ImportedSource,
        base_snapshot: Option<&GpuSnapshot>,
    ) -> ComposeOutcome {
        self.bind();
        let dst_image = match self.import_image(
            width,
            height,
            fourcc,
            modifier,
            1,
            &[snapshot_fd],
            &[snapshot_stride, 0, 0, 0],
            &[0; 4],
        ) {
            Some(image) => image,
            None => {
                self.destroy_imported_source(imported);
                return ComposeOutcome::NotSubmitted;
            }
        };
        // The authoritative full-Surface content is the previous snapshot's
        // own GPU allocation when one exists, not a stale CPU backing read
        // (C-X03-COMMIT).  Import it and use it as the base framebuffer.
        let mut base_image = None;
        if let Some(snapshot) = base_snapshot {
            let failed = TEST_FAIL_BASE_IMPORT.with(|cell| cell.get());
            if !failed {
                let fd = snapshot
                    .allocations
                    .first()
                    .and_then(|allocation| allocation.fd.as_ref().map(|fd| fd.as_raw_fd()));
                if let Some(fd) = fd {
                    base_image = self.import_image(
                        width,
                        height,
                        fourcc,
                        modifier,
                        1,
                        &[fd],
                        &snapshot.strides,
                        &snapshot.offsets,
                    );
                }
            }
            if base_image.is_none() {
                // An authoritative base exists but cannot be imported; the
                // legacy CPU scratch is not a valid substitute for it
                // (C-X03-COMMIT, C-X03-FALLBACK).  Return before any blit.
                self.destroy_image(dst_image);
                self.destroy_imported_source(imported);
                return ComposeOutcome::BaseImportFailed;
            }
        }
        let scratch_image = scratch.and_then(|(fd, stride, scratch_fourcc, scratch_modifier)| {
            self.import_image(
                width,
                height,
                scratch_fourcc,
                scratch_modifier,
                1,
                &[fd],
                &[stride, 0, 0, 0],
                &[0; 4],
            )
        });
        // SAFETY: every GL/EGL object below is created and destroyed in this
        // call, and the context is current on the owner thread.
        let composed = unsafe {
            self.compose_gl(
                width,
                height,
                imported.width,
                imported.height,
                overlay,
                placements,
                dst_image,
                imported.image,
                base_image,
                scratch_image,
            )
        };
        self.destroy_image(dst_image);
        if let Some(image) = base_image {
            self.destroy_image(image);
        }
        if let Some(image) = scratch_image {
            self.destroy_image(image);
        }
        self.destroy_imported_source(imported);
        composed
    }

    fn destroy_imported_source(&self, imported: ImportedSource) {
        if imported.bo.is_null() {
            self.destroy_image(imported.image);
        } else {
            self.destroy_gbm_image(imported.image, imported.bo);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn compose_gl(
        &self,
        width: u32,
        height: u32,
        source_width: u32,
        source_height: u32,
        overlay: &[Damage],
        placements: &[SnapshotPlacement],
        dst_image: *mut c_void,
        source_image: *mut c_void,
        base_image: Option<*mut c_void>,
        scratch_image: Option<*mut c_void>,
    ) -> ComposeOutcome {
        let mut base_texture = 0u32;
        (self.libs.gl_gen_textures)(1, &mut base_texture);
        (self.libs.gl_bind_texture)(GL_TEXTURE_2D, base_texture);
        (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
        (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
        // An authoritative base snapshot image is bound directly; otherwise
        // the staged scratch allocation supplies the base content.  Both are
        // billed GPU allocations (C-X03-COMMIT, C-X03-BUDGET).
        if let Some(image) = base_image {
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, image);
        } else if let Some(image) = scratch_image {
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, image);
        } else {
            (self.libs.gl_delete_textures)(1, &base_texture);
            return ComposeOutcome::NotSubmitted;
        }
        let mut base_fbo = 0u32;
        (self.libs.gl_gen_framebuffers)(1, &mut base_fbo);
        (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, base_fbo);
        (self.libs.gl_framebuffer_texture_2d)(
            GL_READ_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            base_texture,
            0,
        );
        let mut dst_texture = 0u32;
        (self.libs.gl_gen_textures)(1, &mut dst_texture);
        (self.libs.gl_bind_texture)(GL_TEXTURE_2D, dst_texture);
        (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, dst_image);
        let mut dst_fbo = 0u32;
        (self.libs.gl_gen_framebuffers)(1, &mut dst_fbo);
        (self.libs.gl_bind_framebuffer)(GL_DRAW_FRAMEBUFFER, dst_fbo);
        (self.libs.gl_framebuffer_texture_2d)(
            GL_DRAW_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            dst_texture,
            0,
        );
        let base_ok = (self.libs.gl_check_framebuffer_status)(GL_READ_FRAMEBUFFER) == 0x8CD5;
        let dst_ok = (self.libs.gl_check_framebuffer_status)(GL_DRAW_FRAMEBUFFER) == 0x8CD5;
        let mut source_texture = 0u32;
        (self.libs.gl_gen_textures)(1, &mut source_texture);
        (self.libs.gl_bind_texture)(GL_TEXTURE_2D, source_texture);
        (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
        (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
        (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, source_image);
        let mut source_fbo = 0u32;
        (self.libs.gl_gen_framebuffers)(1, &mut source_fbo);
        (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, source_fbo);
        (self.libs.gl_framebuffer_texture_2d)(
            GL_READ_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            source_texture,
            0,
        );
        // A separate scratch texture carries software-damaged pixels that must
        // overlay an authoritative base snapshot (C-X03-COMMIT).
        let mut overlay_texture = 0u32;
        let mut overlay_fbo = 0u32;
        let overlay_active = base_image.is_some() && scratch_image.is_some();
        if let (true, Some(image)) = (overlay_active, scratch_image) {
            (self.libs.gl_gen_textures)(1, &mut overlay_texture);
            (self.libs.gl_bind_texture)(GL_TEXTURE_2D, overlay_texture);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, image);
            (self.libs.gl_gen_framebuffers)(1, &mut overlay_fbo);
            (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, overlay_fbo);
            (self.libs.gl_framebuffer_texture_2d)(
                GL_READ_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                overlay_texture,
                0,
            );
        }
        let mut ok = base_ok && dst_ok;
        let mut submitted = false;
        if ok {
            (self.libs.gl_disable)(GL_SCISSOR_TEST);
            (self.libs.gl_disable)(GL_BLEND);
            (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, base_fbo);
            (self.libs.gl_bind_framebuffer)(GL_DRAW_FRAMEBUFFER, dst_fbo);
            submitted = true;
            (self.libs.gl_blit_framebuffer)(
                0,
                0,
                width as i32,
                height as i32,
                0,
                0,
                width as i32,
                height as i32,
                GL_COLOR_BUFFER_BIT,
                GL_NEAREST,
            );
            ok = (self.libs.gl_get_error)() == 0;
        }
        if ok && TEST_PARTIAL_COMPOSE_FAIL.with(|cell| cell.get()) {
            // Simulate a later blit/check failing after the base blit was
            // already submitted: completion must still be proven.
            ok = false;
        }
        if ok && overlay_active {
            let mut overlay_ok = overlay_fbo != 0;
            for rect in overlay {
                if !overlay_ok {
                    break;
                }
                let x0 = rect.x.max(0);
                let y0 = rect.y.max(0);
                let x1 = rect.x.saturating_add(rect.width as i32).min(width as i32);
                let y1 = rect.y.saturating_add(rect.height as i32).min(height as i32);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, overlay_fbo);
                overlay_ok = (self.libs.gl_check_framebuffer_status)(GL_READ_FRAMEBUFFER) == 0x8CD5;
                if !overlay_ok {
                    break;
                }
                (self.libs.gl_bind_framebuffer)(GL_DRAW_FRAMEBUFFER, dst_fbo);
                (self.libs.gl_enable)(GL_SCISSOR_TEST);
                (self.libs.gl_scissor)(x0, y0, x1 - x0, y1 - y0);
                (self.libs.gl_blit_framebuffer)(
                    x0,
                    y0,
                    x1,
                    y1,
                    x0,
                    y0,
                    x1,
                    y1,
                    GL_COLOR_BUFFER_BIT,
                    GL_NEAREST,
                );
                (self.libs.gl_disable)(GL_SCISSOR_TEST);
                overlay_ok = (self.libs.gl_get_error)() == 0;
            }
            ok = overlay_ok;
        }
        for placement in placements {
            if !ok {
                break;
            }
            let x0 = placement.x.max(0);
            let y0 = placement.y.max(0);
            let x1 = placement
                .x
                .saturating_add(placement.width as i32)
                .min(width as i32);
            let y1 = placement
                .y
                .saturating_add(placement.height as i32)
                .min(height as i32);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let src_x = placement.source_x + (x0 - placement.x);
            let src_y = placement.source_y + (y0 - placement.y);
            let copy_w = x1 - x0;
            let copy_h = y1 - y0;
            if src_x < 0
                || src_y < 0
                || src_x + copy_w > source_width as i32
                || src_y + copy_h > source_height as i32
            {
                continue;
            }
            (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, source_fbo);
            (self.libs.gl_bind_framebuffer)(GL_DRAW_FRAMEBUFFER, dst_fbo);
            (self.libs.gl_enable)(GL_SCISSOR_TEST);
            (self.libs.gl_scissor)(x0, y0, copy_w, copy_h);
            submitted = true;
            (self.libs.gl_blit_framebuffer)(
                src_x,
                src_y,
                src_x + copy_w,
                src_y + copy_h,
                x0,
                y0,
                x0 + copy_w,
                y0 + copy_h,
                GL_COLOR_BUFFER_BIT,
                GL_NEAREST,
            );
            (self.libs.gl_disable)(GL_SCISSOR_TEST);
            ok = (self.libs.gl_get_error)() == 0;
        }
        let fence = if submitted { self.finish_fence() } else { None };
        if overlay_active {
            (self.libs.gl_delete_framebuffers)(1, &overlay_fbo);
            (self.libs.gl_delete_textures)(1, &overlay_texture);
        }
        (self.libs.gl_delete_framebuffers)(1, &source_fbo);
        (self.libs.gl_delete_framebuffers)(1, &dst_fbo);
        (self.libs.gl_delete_framebuffers)(1, &base_fbo);
        (self.libs.gl_delete_textures)(1, &source_texture);
        (self.libs.gl_delete_textures)(1, &dst_texture);
        (self.libs.gl_delete_textures)(1, &base_texture);
        if submitted {
            ComposeOutcome::Submitted { ok, fence }
        } else {
            ComposeOutcome::NotSubmitted
        }
    }

    /// Submit an asynchronous GPU->PBO pixel pack readback and return its
    /// native completion fence without blocking the owner thread.
    fn submit_pbo_readback(
        &self,
        width: u32,
        height: u32,
        depth: u8,
        image: *mut c_void,
    ) -> PboSubmitOutcome {
        let Some(gl_gen_buffers) = self.libs.gl_gen_buffers else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(gl_delete_buffers) = self.libs.gl_delete_buffers else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(gl_bind_buffer) = self.libs.gl_bind_buffer else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(gl_buffer_data) = self.libs.gl_buffer_data else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        if self.libs.gl_map_buffer_range.is_none() || self.libs.gl_unmap_buffer.is_none() {
            return PboSubmitOutcome::PreSubmitFailure;
        }
        let Some(len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
        else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        if len == 0 {
            return PboSubmitOutcome::PreSubmitFailure;
        }
        self.bind();
        // SAFETY: FBO and texture are deleted before return; the PBO is owned
        // by the returned readback until completion or fence-guarded deletion.
        unsafe {
            let mut texture = 0u32;
            (self.libs.gl_gen_textures)(1, &mut texture);
            (self.libs.gl_bind_texture)(GL_TEXTURE_2D, texture);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as i32);
            (self.libs.gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as i32);
            (self.libs.gl_image_target_texture)(GL_TEXTURE_2D, image);
            let mut fbo = 0u32;
            (self.libs.gl_gen_framebuffers)(1, &mut fbo);
            (self.libs.gl_bind_framebuffer)(GL_READ_FRAMEBUFFER, fbo);
            (self.libs.gl_framebuffer_texture_2d)(
                GL_READ_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                texture,
                0,
            );
            let complete = (self.libs.gl_check_framebuffer_status)(GL_READ_FRAMEBUFFER) == 0x8CD5;
            let mut pbo = 0u32;
            let mut submitted = false;
            let mut fence = None;
            if complete {
                gl_gen_buffers(1, &mut pbo);
                gl_bind_buffer(GL_PIXEL_PACK_BUFFER, pbo);
                gl_buffer_data(
                    GL_PIXEL_PACK_BUFFER,
                    len as isize,
                    std::ptr::null(),
                    GL_STREAM_READ,
                );
                submitted = true;
                (self.libs.gl_read_pixels)(
                    0,
                    0,
                    width as i32,
                    height as i32,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    std::ptr::null_mut(),
                );
                gl_bind_buffer(GL_PIXEL_PACK_BUFFER, 0);
                if (self.libs.gl_get_error)() == 0 {
                    fence = self.finish_fence();
                } else {
                    // `glReadPixels` was issued; export a fence if possible
                    // so completion can still be tracked, otherwise keep
                    // completion unproven.
                    fence = self.finish_fence();
                }
            }
            (self.libs.gl_delete_framebuffers)(1, &fbo);
            (self.libs.gl_delete_textures)(1, &texture);
            match (submitted, fence) {
                (true, Some(fence)) => PboSubmitOutcome::Submitted(EglPboReadback {
                    pbo,
                    len,
                    depth,
                    fence: Some(fence),
                    hold: ReadbackHold::default(),
                    software_reservation: 0,
                    _slot_guard: None,
                }),
                (true, None) => PboSubmitOutcome::SubmittedUnproven { pbo, len, depth },
                (false, _) => {
                    if pbo != 0 {
                        gl_delete_buffers(1, &pbo);
                    }
                    PboSubmitOutcome::PreSubmitFailure
                }
            }
        }
    }

    /// Complete a previously submitted PBO readback after its fence signalled.
    fn complete_pbo_readback(&self, readback: EglPboReadback) -> Option<Vec<u8>> {
        let gl_delete_buffers = self.libs.gl_delete_buffers?;
        let gl_bind_buffer = self.libs.gl_bind_buffer?;
        let gl_map_buffer_range = self.libs.gl_map_buffer_range?;
        let gl_unmap_buffer = self.libs.gl_unmap_buffer?;
        self.bind();
        // SAFETY: `readback.pbo` was created by this context and its fence has
        // signalled before mapping.
        unsafe {
            gl_bind_buffer(GL_PIXEL_PACK_BUFFER, readback.pbo);
            let ptr = gl_map_buffer_range(
                GL_PIXEL_PACK_BUFFER,
                0,
                readback.len as isize,
                GL_MAP_READ_BIT,
            );
            let mut out = None;
            if !ptr.is_null() {
                let rgba = std::slice::from_raw_parts(ptr.cast::<u8>(), readback.len);
                let mut bgra = vec![0u8; readback.len];
                for (dst, src) in bgra.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = if readback.depth == 24 { 0 } else { src[3] };
                }
                gl_unmap_buffer(GL_PIXEL_PACK_BUFFER);
                out = Some(bgra);
            }
            gl_bind_buffer(GL_PIXEL_PACK_BUFFER, 0);
            gl_delete_buffers(1, &readback.pbo);
            out
        }
    }

    fn delete_pbo(&self, pbo: u32) {
        if pbo == 0 {
            return;
        }
        if let Some(gl_delete_buffers) = self.libs.gl_delete_buffers {
            self.bind();
            // SAFETY: `pbo` came from this context and its fence has signalled.
            unsafe {
                gl_delete_buffers(1, &pbo);
            }
        }
    }

    /// Submit the issued GL work and return a native fence fd.  The owner
    /// thread never blocks on GPU completion; a driver without native fence
    /// export fails the capability probe at GPU creation instead.
    fn finish_fence(&self) -> Option<OwnedFd> {
        if TEST_FENCE_EXPORT_FAIL.with(|cell| cell.get()) {
            // The blit was submitted but this submission cannot export a
            // completion fence; completion is unproven (C-X03-BUDGET).
            return None;
        }
        // SAFETY: native fence sync objects are created and destroyed here.
        unsafe {
            let sync = (self.libs.egl_create_sync)(
                self.display,
                EGL_SYNC_NATIVE_FENCE_ANDROID,
                [EGL_NONE].as_ptr(),
            );
            if !sync.is_null() {
                (self.libs.gl_flush)();
                let fd = (self.libs.egl_dup_native_fence)(self.display, sync);
                (self.libs.egl_destroy_sync)(self.display, sync);
                if fd >= 0 {
                    return Some(OwnedFd::from_raw_fd(fd));
                }
            }
            (self.libs.gl_flush)();
            None
        }
    }

    fn native_fence_supported(&self) -> bool {
        self.bind();
        self.finish_fence().is_some()
    }
}

impl Drop for RealEgl {
    fn drop(&mut self) {
        // SAFETY: both handles were created by this display on the owner
        // thread; releasing the current context keeps teardown safe.
        unsafe {
            (self.libs.egl_make_current)(
                self.display,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            (self.libs.egl_destroy_context)(self.display, self.context);
            (self.libs.egl_terminate)(self.display);
        }
    }
}

#[derive(Clone, Copy)]
struct AmdgpuLibs {
    device_initialize: unsafe extern "C" fn(i32, *mut u32, *mut u32, *mut *mut c_void) -> i32,
    device_deinitialize: unsafe extern "C" fn(*mut c_void) -> i32,
    query_buffer_size_alignment:
        unsafe extern "C" fn(*mut c_void, *mut AmdgpuBufferSizeAlignments) -> i32,
    bo_alloc: unsafe extern "C" fn(*mut c_void, *mut AmdgpuBoAllocRequest, *mut *mut c_void) -> i32,
    bo_export: unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32,
    bo_free: unsafe extern "C" fn(*mut c_void) -> i32,
}

fn load_amdgpu_libs() -> Option<AmdgpuLibs> {
    // SAFETY: dlopen/dlsym resolve symbols from the system library and the
    // names are static NUL-terminated strings.
    unsafe {
        let lib = dlopen(c"libdrm_amdgpu.so.1".as_ptr(), RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let sym = |name: &CStr| dlsym(lib, name.as_ptr());
        let init = sym(c"amdgpu_device_initialize");
        let deinit = sym(c"amdgpu_device_deinitialize");
        let align = sym(c"amdgpu_query_buffer_size_alignment");
        let alloc = sym(c"amdgpu_bo_alloc");
        let export = sym(c"amdgpu_bo_export");
        let free = sym(c"amdgpu_bo_free");
        if init.is_null()
            || deinit.is_null()
            || align.is_null()
            || alloc.is_null()
            || export.is_null()
            || free.is_null()
        {
            return None;
        }
        Some(AmdgpuLibs {
            device_initialize: std::mem::transmute(init),
            device_deinitialize: std::mem::transmute(deinit),
            query_buffer_size_alignment: std::mem::transmute(align),
            bo_alloc: std::mem::transmute(alloc),
            bo_export: std::mem::transmute(export),
            bo_free: std::mem::transmute(free),
        })
    }
}

struct AmdgpuDevice {
    libs: AmdgpuLibs,
    handle: *mut c_void,
}

impl AmdgpuDevice {
    fn new(fd: RawFd) -> Option<Self> {
        let libs = load_amdgpu_libs()?;
        let mut major = 0u32;
        let mut minor = 0u32;
        let mut handle = std::ptr::null_mut();
        // SAFETY: the descriptor is live and all output pointers are valid.
        let rc = unsafe { (libs.device_initialize)(fd, &mut major, &mut minor, &mut handle) };
        if rc != 0 || handle.is_null() {
            return None;
        }
        Some(Self { libs, handle })
    }

    fn size_alignment(&self) -> Option<u64> {
        let mut alignments = AmdgpuBufferSizeAlignments {
            size_local: 0,
            size_remote: 0,
        };
        // SAFETY: `self.handle` is live and the output record is writable.
        let rc = unsafe { (self.libs.query_buffer_size_alignment)(self.handle, &mut alignments) };
        if rc != 0 {
            return None;
        }
        // GTT backing is allocated from the remote heap; this is the kernel's
        // allocation-size alignment for that heap.
        let alignment = alignments.size_remote;
        (alignment > 0).then_some(alignment)
    }

    fn allocate(&self, size: u64) -> Option<OwnedFd> {
        let mut request = AmdgpuBoAllocRequest {
            alloc_size: size,
            phys_alignment: 0,
            preferred_heap: AMDGPU_GEM_DOMAIN_GTT,
            flags: 0,
        };
        let mut bo = std::ptr::null_mut();
        // SAFETY: `self.handle` is live and the request/pointer are valid.
        let rc = unsafe { (self.libs.bo_alloc)(self.handle, &mut request, &mut bo) };
        if rc != 0 || bo.is_null() {
            return None;
        }
        let mut raw_fd = 0u32;
        // SAFETY: `bo` is live and `raw_fd` is writable.
        let rc =
            unsafe { (self.libs.bo_export)(bo, AMDGPU_BO_HANDLE_TYPE_DMA_BUF_FD, &mut raw_fd) };
        // SAFETY: the exported descriptor holds its own reference to the
        // storage, so the driver object can be released immediately.
        unsafe {
            (self.libs.bo_free)(bo);
        }
        if rc != 0 || raw_fd == 0 || raw_fd > i32::MAX as u32 {
            if raw_fd != 0 && raw_fd <= i32::MAX as u32 {
                // SAFETY: export returned this fresh descriptor; close it.
                unsafe { close(raw_fd as i32) };
            }
            return None;
        }
        // SAFETY: `raw_fd` is a fresh descriptor owned by this call.
        Some(unsafe { OwnedFd::from_raw_fd(raw_fd as i32) })
    }
}

impl Drop for AmdgpuDevice {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from device_initialize on the same fd.
        unsafe {
            (self.libs.device_deinitialize)(self.handle);
        }
    }
}

struct RealDevice {
    gbm: *mut c_void,
    libs: Rc<RealLibs>,
    egl: Option<RealEgl>,
    amdgpu: Option<AmdgpuDevice>,
    bound: RealBoundRule,
    device_fd: RawFd,
}

impl Drop for RealDevice {
    fn drop(&mut self) {
        self.egl = None;
        self.amdgpu = None;
        // SAFETY: the pointer came from gbm_create_device in the same library.
        unsafe { (self.libs.gbm_device_destroy)(self.gbm) };
    }
}

struct AllocatedBacking {
    fd: OwnedFd,
    stride: u32,
    modifier: u64,
    len: u64,
}

fn i915_allocate_backing(device_fd: RawFd, size: u64) -> Option<OwnedFd> {
    let mut create = DrmI915GemCreate {
        size,
        handle: 0,
        pad: 0,
    };
    // SAFETY: `device_fd` is an open i915 render node and `create` is valid.
    let rc = unsafe { ioctl(device_fd, DRM_IOCTL_I915_GEM_CREATE, &mut create) };
    if rc != 0 || create.handle == 0 {
        return None;
    }
    if create.size > size {
        let mut close_handle = DrmGemClose {
            handle: create.handle,
            pad: 0,
        };
        // SAFETY: the handle came from this device and is no longer needed.
        unsafe {
            ioctl(device_fd, DRM_IOCTL_GEM_CLOSE, &mut close_handle);
        }
        return None;
    }
    let mut prime = DrmPrimeHandle {
        handle: create.handle,
        flags: DRM_CLOEXEC | DRM_RDWR,
        fd: -1,
    };
    // SAFETY: the handle is live and `prime` is a valid in/out record.
    let rc = unsafe { ioctl(device_fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &mut prime) };
    let mut close_handle = DrmGemClose {
        handle: create.handle,
        pad: 0,
    };
    // SAFETY: closing the GEM handle does not close the exported dma-buf.
    unsafe {
        ioctl(device_fd, DRM_IOCTL_GEM_CLOSE, &mut close_handle);
    }
    if rc != 0 || prime.fd < 0 {
        if prime.fd >= 0 {
            // SAFETY: `prime.fd` is a fresh descriptor from this call.
            unsafe { close(prime.fd) };
        }
        return None;
    }
    // SAFETY: `prime.fd` is a fresh descriptor owned by this call.
    Some(unsafe { OwnedFd::from_raw_fd(prime.fd) })
}

impl RealDevice {
    fn allocate(
        &self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
    ) -> Result<AllocatedBacking, GpuError> {
        let usage = GpuAllocationUse {
            kind: GpuAllocationKind::Target,
            fourcc,
            modifier,
            plane_count: 1,
            alignment: self.bound.size_alignment(),
        };
        let bound = self
            .bound
            .bound(usage, width, height)
            .ok_or(GpuError::BadMatch)?;
        let stride = self.bound.stride(width).ok_or(GpuError::BadMatch)?;
        let fd = match self.bound {
            RealBoundRule::I915 { .. } => {
                i915_allocate_backing(self.device_fd, bound).ok_or(GpuError::BadAlloc)?
            }
            RealBoundRule::Amdgpu { .. } => self
                .amdgpu
                .as_ref()
                .and_then(|amd| amd.allocate(bound))
                .ok_or(GpuError::BadAlloc)?,
        };
        let len = descriptor_length(fd.as_raw_fd()).ok_or(GpuError::BadValue)?;
        if len > bound {
            return Err(GpuError::BadMatch);
        }
        Ok(AllocatedBacking {
            fd,
            stride,
            modifier: MODIFIER_LINEAR,
            len,
        })
    }
}

fn real_format_acceptable(real: &RealDevice, fourcc: u32, plane_count: u32, modifier: u64) -> bool {
    // SAFETY: `real.gbm` is a live gbm device; the query is pure.
    let planes = unsafe {
        (real.libs.gbm_device_get_format_modifier_plane_count)(real.gbm, fourcc, modifier)
    };
    if planes > 0 {
        return planes as u32 >= plane_count;
    }
    modifier == MODIFIER_INVALID
        && plane_count == 1
        && unsafe {
            (real.libs.gbm_device_is_format_supported)(real.gbm, fourcc, GBM_BO_USE_RENDERING) != 0
        }
}

/// One immutable full-Surface export snapshot (C-X03-COMMIT).
pub struct GpuSnapshot {
    pub(crate) buffer_id: u64,
    pub(crate) buffer_generation: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: GpuFormat,
    pub(crate) strides: [u32; 4],
    pub(crate) offsets: [u32; 4],
    pub(crate) plane_fd_index: [u32; 4],
    pub(crate) depth: u8,
    pub(crate) bpp: u8,
    /// Unique allocation objects backing the planes, in plane slot order.
    pub(crate) allocations: Vec<Rc<GpuAllocation>>,
    /// Billed temporary allocations (for example GPU upload scratch) held
    /// while the snapshot remains alive (C-X03-BUDGET).
    #[allow(dead_code)]
    pub(crate) aux_allocations: Vec<Rc<GpuAllocation>>,
    pub(crate) render_device_id: u64,
    pub(crate) device_generation: u64,
    pub(crate) sync_mode: u32,
    pub(crate) acquire_sync_fd_index: u32,
    pub(crate) acquire_sync_value: u64,
    /// Read end of the acquire sync file when the snapshot carries one.
    pub(crate) acquire_fd: Option<Rc<OwnedFd>>,
    pub(crate) frame_sequence: u64,
    /// The GPU write was submitted but no completion fence could be
    /// exported, so completion is unproven (C-X03-BUDGET).
    pub(crate) fence_unproven: bool,
}

/// One imported source image kept alive only for the duration of a snapshot
/// compose.  Destroying it is the caller's responsibility on every path.
struct ImportedSource {
    image: *mut c_void,
    bo: *mut c_void,
    width: u32,
    height: u32,
}

impl std::fmt::Debug for GpuSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuSnapshot")
            .field("buffer_id", &self.buffer_id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("frame_sequence", &self.frame_sequence)
            .finish()
    }
}

impl GpuSnapshot {
    pub fn fourcc(&self) -> u32 {
        self.format.fourcc
    }
    pub fn plane_count(&self) -> u32 {
        self.format.plane_count
    }
    pub fn modifier(&self) -> u64 {
        self.format.modifier
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn buffer_id(&self) -> u64 {
        self.buffer_id
    }
    pub fn buffer_generation(&self) -> u64 {
        u64::from(self.buffer_generation)
    }
    pub fn stride_bytes(&self) -> [u32; 4] {
        self.strides
    }
    pub fn offset_bytes(&self) -> [u32; 4] {
        self.offsets
    }
    pub fn plane_fd_index(&self) -> [u32; 4] {
        self.plane_fd_index
    }
    pub fn acquire_sync_fd_index(&self) -> u32 {
        self.acquire_sync_fd_index
    }
    pub fn acquire_sync_value(&self) -> u64 {
        self.acquire_sync_value
    }
    pub fn color_model(&self) -> u32 {
        self.format.color_model
    }
    pub fn color_range(&self) -> u32 {
        self.format.color_range
    }
    pub fn sync_mode(&self) -> u32 {
        self.sync_mode
    }
    pub fn render_device_id(&self) -> u64 {
        self.render_device_id
    }
    pub fn device_generation(&self) -> u64 {
        self.device_generation
    }
    pub fn depth(&self) -> u8 {
        self.depth
    }
    pub fn bpp(&self) -> u8 {
        self.bpp
    }

    /// Duplicate the outbound descriptors for one BUFFER delivery.  FDs are
    /// ordered by unique plane slot; an acquire fd follows when present.
    pub fn copy_fds(&self) -> Option<Vec<OwnedFd>> {
        let mut out = Vec::new();
        for allocation in &self.allocations {
            let fd = allocation.fd.as_ref()?;
            let dup = dup_cloexec(fd.as_raw_fd()).ok()?;
            out.push(dup);
        }
        if let Some(fd) = &self.acquire_fd {
            let dup = dup_cloexec(fd.as_raw_fd()).ok()?;
            out.push(dup);
        }
        Some(out)
    }

    pub fn fd_count(&self) -> u32 {
        let count = self
            .allocations
            .iter()
            .filter(|allocation| allocation.fd.is_some())
            .count();
        (count + usize::from(self.acquire_fd.is_some())) as u32
    }

    /// Whether the acquire sync file behind this snapshot is ready.
    pub fn acquire_ready(&self) -> bool {
        if self.fence_unproven {
            return false;
        }
        match &self.acquire_fd {
            Some(fd) => {
                let raw = fd.as_raw_fd();
                match sync_file_ready(raw) {
                    Some(ready) => ready,
                    // Headless fixtures use a pipe end for the blocked
                    // acquire; production descriptors are real sync_files.
                    None if is_mock_completion_pipe(raw)
                        && !TEST_SYNC_FILE_QUERY_FAIL.with(|cell| cell.get()) =>
                    {
                        crate::sync::fd_readable(raw)
                    }
                    None => false,
                }
            }
            None => true,
        }
    }

    pub(crate) fn acquire_fd_raw(&self) -> Option<RawFd> {
        self.acquire_fd.as_ref().map(|fd| fd.as_raw_fd())
    }

    /// Whether the GPU reader of this snapshot has been proven finished.
    /// An exported acquire fence settles when it signals; a snapshot whose
    /// fence could not be exported after submission is never proven.
    pub(crate) fn reader_finished(&self) -> bool {
        self.acquire_ready()
    }
}

#[derive(Clone)]
pub(crate) struct GpuPixmapBacking {
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) depth: u8,
    pub(crate) bpp: u8,
    pub(crate) modifier: u64,
    pub(crate) plane_count: u32,
    pub(crate) strides: [u32; 4],
    pub(crate) offsets: [u32; 4],
    pub(crate) plane_fds: Vec<Rc<OwnedFd>>,
    pub(crate) allocations: Vec<Rc<GpuAllocation>>,
    /// Billed temporary allocations (export upload scratch) that stay alive
    /// while the backing or a reader still references it (C-X03-BUDGET).
    #[allow(dead_code)]
    pub(crate) aux_allocations: Vec<Rc<GpuAllocation>>,
    pub(crate) outcome: SourceOutcome,
    pub(crate) readable: bool,
}

impl GpuPixmapBacking {
    pub(crate) fn export_fds(&self) -> Option<Vec<OwnedFd>> {
        let mut out = Vec::with_capacity(self.plane_fds.len());
        for fd in &self.plane_fds {
            out.push(dup_cloexec(fd.as_raw_fd()).ok()?);
        }
        Some(out)
    }
}

pub(crate) enum FallbackState {
    Reading,
    /// The snapshot write is proven, but the backend readback was initiated
    /// and has not completed yet (C-X03-FALLBACK).
    Pending,
    Ready(Vec<u8>),
    Invalid,
    Stale,
}

pub(crate) struct FallbackJob {
    pub(crate) surface: SurfaceId,
    pub(crate) snapshot: Option<Rc<GpuSnapshot>>,
    pub(crate) reserved_bytes: usize,
    pub(crate) registered_ns: u64,
    pub(crate) state: FallbackState,
    /// Whether the reserved software frame credit/bytes were returned.
    pub(crate) released: bool,
    pub(crate) completion: Option<Arc<ReadbackCompletion>>,
    pub(crate) signal: Option<OwnedFd>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    pub(crate) hold: ReadbackHold,
    pub(crate) pbo: Option<EglPboReadback>,
    pub(crate) queued: Option<QueuedReadback>,
}

pub(crate) struct PendingRelease {
    pub(crate) fd: OwnedFd,
    #[allow(dead_code)]
    pub(crate) snapshot: Option<Rc<GpuSnapshot>>,
}

pub(crate) struct CancelledReadback {
    #[allow(dead_code)]
    pub(crate) snapshot: Rc<GpuSnapshot>,
}

/// One old backing allocation that a submitted compose read but whose
/// completion proof has not settled.  `fence == None` is permanently
/// isolated: completion can never be proven (C-X03-BUDGET).
pub(crate) struct BaseReader {
    #[allow(dead_code)]
    allocation: Rc<GpuAllocation>,
    fence: Option<Rc<OwnedFd>>,
    #[allow(dead_code)]
    slot: Option<ReadbackSlotGuard>,
}

pub(crate) enum BaseReaderCompletion {
    /// The submission is already proven complete (synchronous mock work).
    Proven,
    /// The submission exported a completion fence shared with its snapshot.
    Pending(Rc<OwnedFd>),
    /// Completion cannot be proven; the backing stays isolated permanently.
    Unproven,
}

thread_local! {
    static TEST_MOCK_GPU: Cell<Option<u64>> = const { Cell::new(None) };
    static TEST_SOURCE_OUTCOME: Cell<Option<SourceOutcome>> = const { Cell::new(None) };
    static TEST_SYNCOBJ_FOREIGN: Cell<bool> = const { Cell::new(false) };
    static TEST_BLOCK_SNAPSHOT_ACQUIRE: Cell<bool> = const { Cell::new(false) };
    static TEST_ACQUIRE_WRITES: RefCell<Vec<OwnedFd>> = const { RefCell::new(Vec::new()) };
    static TEST_BLOCK_SNAPSHOT_READBACK: Cell<bool> = const { Cell::new(false) };
    static TEST_READBACK_SYNC_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_FENCE_EXPORT_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_PARTIAL_COMPOSE_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_FAIL_BASE_IMPORT: Cell<bool> = const { Cell::new(false) };
    static TEST_NO_COMPOSE_SHADOW: Cell<bool> = const { Cell::new(false) };
    static TEST_TIMELINE_UNAVAILABLE: Cell<bool> = const { Cell::new(false) };
    static TEST_SYNCOBJ_QUERY_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_SYNCOBJ_SIGNAL_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_SNAPSHOT_PADDING: Cell<u64> = const { Cell::new(0) };
    static TEST_SNAPSHOT_SCRATCH: Cell<Option<u64>> = const { Cell::new(None) };
    static TEST_ALLOCATION_BOUND: Cell<Option<TestAllocationBoundProfile>> =
        const { Cell::new(None) };
    static TEST_READBACK_LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
    static TEST_BLOCK_PBO_READBACK: Cell<bool> = const { Cell::new(false) };
    static TEST_BLOCK_SOURCE_READBACK: Cell<bool> = const { Cell::new(false) };
    static TEST_SYNC_FILE_QUERY_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_SOURCE_PBO_FENCE_EXPORT_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_SYNCOBJ_SIGNAL_CALLS: Cell<u64> = const { Cell::new(0) };
    static TEST_BASE_READER_DUP_FAIL: Cell<bool> = const { Cell::new(false) };
    static TEST_HOLD_BLOCKED_WORKER: Cell<bool> = const { Cell::new(false) };
    static TEST_FAIL_GPU_IMPORTS: Cell<(bool, bool)> = const { Cell::new((false, false)) };
    static TEST_UNPROVEN_PROOF: Cell<bool> = const { Cell::new(false) };
    static TEST_EXTRA_RESERVATION_HOLD: Cell<u64> = const { Cell::new(0) };
    static TEST_RELEASE_FENCES: RefCell<BTreeMap<(u64, u64), Option<bool>>> =
        const { RefCell::new(BTreeMap::new()) };
    static TEST_SYNCOBJ_FDS: RefCell<BTreeSet<(u64, u64)>> =
        const { RefCell::new(BTreeSet::new()) };
}

/// Test harness hook: accept a character device whose `st_rdev` matches
/// `device_id` as an authorized render node on a headless host.
#[doc(hidden)]
pub fn set_test_gpu_mock(device_id: Option<u64>) {
    TEST_MOCK_GPU.with(|cell| cell.set(device_id));
}

/// Test harness hook: choose the backend outcome for subsequent imports.
#[doc(hidden)]
pub fn set_test_source_outcome(outcome: Option<SourceOutcome>) {
    TEST_SOURCE_OUTCOME.with(|cell| cell.set(outcome));
}

/// Test harness hook: make `ImportSyncobj` report a device mismatch.
#[doc(hidden)]
pub fn set_test_syncobj_foreign(foreign: bool) {
    TEST_SYNCOBJ_FOREIGN.with(|cell| cell.set(foreign));
}

/// Test harness hook: hold every subsequent snapshot acquire open until
/// [`release_test_snapshot_acquires`] drops the write ends.
#[doc(hidden)]
pub fn set_test_block_snapshot_acquire(blocked: bool) {
    TEST_BLOCK_SNAPSHOT_ACQUIRE.with(|cell| cell.set(blocked));
}

/// Test harness hook: complete every blocked snapshot acquire.
#[doc(hidden)]
pub fn release_test_snapshot_acquires() {
    TEST_ACQUIRE_WRITES.with(|writes| writes.borrow_mut().clear());
}

/// Test harness hook: hold the registered on-demand readback open until
/// [`release_test_snapshot_readbacks`] clears it, so the owner thread can be
/// observed serving other work while the backend readback is unsettled.
#[doc(hidden)]
pub fn set_test_block_snapshot_readback(blocked: bool) {
    TEST_BLOCK_SNAPSHOT_READBACK.with(|cell| cell.set(blocked));
}

/// Test harness hook: let the blocked on-demand readbacks complete.
#[doc(hidden)]
pub fn release_test_snapshot_readbacks() {
    set_test_block_snapshot_readback(false);
}

/// Test harness hook: make the next CPU readback report a DMA-BUF sync
/// failure at the backend operation boundary.
#[doc(hidden)]
pub fn set_test_readback_sync_fail(fail: bool) {
    TEST_READBACK_SYNC_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: make the next GPU commit's completion-fence export fail
/// even though the blit was submitted (C-X03-BUDGET).
#[doc(hidden)]
pub fn set_test_fence_export_fail(fail: bool) {
    TEST_FENCE_EXPORT_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: fail a compose after its base blit was issued, so the
/// submission is partial and completion must still be proven (C-X03-BUDGET).
#[doc(hidden)]
pub fn set_test_partial_compose_fail(fail: bool) {
    TEST_PARTIAL_COMPOSE_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: fail only the authoritative base import/read at the
/// compose boundary, leaving source, target and scratch imports intact.
#[doc(hidden)]
pub fn set_test_fail_base_import(fail: bool) {
    TEST_FAIL_BASE_IMPORT.with(|cell| cell.set(fail));
}

/// Test harness hook: simulate the real backend, which does not return a CPU
/// composed shadow and must base the next compose on the previous snapshot
/// (C-X03-COMMIT).
#[doc(hidden)]
pub fn set_test_no_compose_shadow(enable: bool) {
    TEST_NO_COMPOSE_SHADOW.with(|cell| cell.set(enable));
}

/// Test harness hook: make the next GPU instance creation report that the
/// authorized device lacks timeline point/sync_file conversion capability.
#[doc(hidden)]
pub fn set_test_timeline_unavailable(unavailable: bool) {
    TEST_TIMELINE_UNAVAILABLE.with(|cell| cell.set(unavailable));
}

/// Test harness hook: make timeline query/signal calls fail at the device
/// boundary so callers can exercise the error paths.
#[doc(hidden)]
pub fn set_test_syncobj_errors(query_fails: bool, signal_fails: bool) {
    TEST_SYNCOBJ_QUERY_FAIL.with(|cell| cell.set(query_fails));
    TEST_SYNCOBJ_SIGNAL_FAIL.with(|cell| cell.set(signal_fails));
}

/// Test harness hook: pad mock snapshot allocations by `bytes`, exercising
/// actual kernel length accounting beyond the tight surface size.
#[doc(hidden)]
pub fn set_test_snapshot_padding(bytes: u64) {
    TEST_SNAPSHOT_PADDING.with(|cell| cell.set(bytes));
}

/// Test harness hook: force a billable scratch/aux allocation per snapshot;
/// `None` restores composition-derived accounting.
#[doc(hidden)]
pub fn set_test_snapshot_scratch(bytes: Option<u64>) {
    TEST_SNAPSHOT_SCRATCH.with(|cell| cell.set(bytes));
}

/// Test harness hook: declare which allocation paths and size domain the mock
/// backend can bound before allocation.  `None` provides a full-coverage
/// guaranteed rule for every required path.
#[doc(hidden)]
pub fn set_test_allocation_bound_profile(profile: Option<TestAllocationBoundProfile>) {
    TEST_ALLOCATION_BOUND.with(|cell| cell.set(profile));
}

/// Test harness hook: override the concurrent readback worker bound so tests
/// can exercise queueing and release deterministically.
#[doc(hidden)]
pub fn set_test_readback_limit(limit: Option<usize>) {
    TEST_READBACK_LIMIT.with(|cell| cell.set(limit));
}

/// Test harness hook: keep a submitted PBO readback pending until released so
/// tests can observe the non-blocking poll and deadline paths.
#[doc(hidden)]
pub fn set_test_block_pbo_readback(blocked: bool) {
    TEST_BLOCK_PBO_READBACK.with(|cell| cell.set(blocked));
}

/// Test harness hook: hold source readbacks after submission while the
/// authoritative base readback still completes.
#[doc(hidden)]
pub fn set_test_block_source_readback(blocked: bool) {
    TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.set(blocked));
}

/// Test harness hook: make `SYNC_IOC_FILE_INFO` status queries fail so a
/// real fence failure can be distinguished from a controlled mock pipe.
#[doc(hidden)]
pub fn set_test_sync_file_query_fail(fail: bool) {
    TEST_SYNC_FILE_QUERY_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: drop the completion fence of a real backing PBO
/// readback after `glReadPixels` was submitted, so the authoritative fallback
/// source reader stays unproven until a device proof arrives.
#[doc(hidden)]
pub fn set_test_source_pbo_fence_export_fail(fail: bool) {
    TEST_SOURCE_PBO_FENCE_EXPORT_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: number of successful timeline release signals issued
/// since the hooks were cleared.
#[doc(hidden)]
pub fn test_syncobj_signal_calls() -> u64 {
    TEST_SYNCOBJ_SIGNAL_CALLS.with(|cell| cell.get())
}

/// Test harness hook: fail the base-reader completion dup at registration.
#[doc(hidden)]
pub fn set_test_base_reader_dup_fail(fail: bool) {
    TEST_BASE_READER_DUP_FAIL.with(|cell| cell.set(fail));
}

/// Test harness hook: model a CPU worker already mid-read, which cancellation
/// cannot interrupt, so its read allocation stays held until the worker exits.
#[doc(hidden)]
pub fn set_test_hold_blocked_worker(hold: bool) {
    TEST_HOLD_BLOCKED_WORKER.with(|cell| cell.set(hold));
}

/// Test harness hook: fail direct EGL import and/or GBM import at the real
/// backend operation boundary so tests can exercise the CPU-only fallback
/// chain on a real device (C-X03-FALLBACK).
#[doc(hidden)]
pub fn set_test_fail_gpu_imports(direct: bool, gbm: bool) {
    TEST_FAIL_GPU_IMPORTS.with(|cell| cell.set((direct, gbm)));
}

/// Test harness hook: supply the device-side completion proof for readbacks
/// that were submitted without an exportable fence (C-X03-BUDGET).
#[doc(hidden)]
pub fn set_test_unproven_readback_proof(proven: bool) {
    TEST_UNPROVEN_PROOF.with(|cell| cell.set(proven));
}

/// Test harness hook: register an extra pending holder for one software
/// reservation, so a deterministic refund fixture can prove the refund waits
/// for every holder sharing one reservation id (C-X03-BUDGET).
#[doc(hidden)]
pub fn set_test_reservation_extra_hold(reservation: u64) {
    TEST_EXTRA_RESERVATION_HOLD.with(|cell| cell.set(reservation));
}

fn test_fail_gpu_imports() -> (bool, bool) {
    TEST_FAIL_GPU_IMPORTS.with(|cell| cell.get())
}

fn readback_limit() -> usize {
    TEST_READBACK_LIMIT
        .with(|cell| cell.get())
        .unwrap_or(MAX_CONCURRENT_READBACKS)
}

/// Test harness hook: register `fd` as a backend-boundary release fence
/// fixture.  Production validation still requires a real sync_file; the
/// fixture only lets headless tests drive pending/ready/settled states.
#[doc(hidden)]
pub fn set_test_release_fence(fd: RawFd) {
    if let Some(metadata) = descriptor_metadata(fd) {
        TEST_RELEASE_FENCES.with(|fences| {
            fences
                .borrow_mut()
                .insert((metadata.dev(), metadata.ino()), Some(false));
        });
    }
}

#[doc(hidden)]
pub fn settle_test_release_fence(fd: RawFd) {
    if let Some(metadata) = descriptor_metadata(fd) {
        TEST_RELEASE_FENCES.with(|fences| {
            fences
                .borrow_mut()
                .insert((metadata.dev(), metadata.ino()), Some(true));
        });
    }
}

/// Test harness hook: register `fd` with an unknown device state.  A return
/// must stay charged because readiness was not proven.
#[doc(hidden)]
pub fn set_test_release_fence_unknown(fd: RawFd) {
    if let Some(metadata) = descriptor_metadata(fd) {
        TEST_RELEASE_FENCES.with(|fences| {
            fences
                .borrow_mut()
                .insert((metadata.dev(), metadata.ino()), None);
        });
    }
}

/// Test harness hook: register `fd` as a backend-boundary DRM syncobj fixture
/// so headless tests can exercise ImportSyncobj without a render node.
#[doc(hidden)]
pub fn set_test_syncobj_fd(fd: RawFd) {
    if let Some(metadata) = descriptor_metadata(fd) {
        TEST_SYNCOBJ_FDS.with(|fds| {
            fds.borrow_mut().insert((metadata.dev(), metadata.ino()));
        });
    }
}

fn test_release_fence_entry(fd: RawFd) -> Option<Option<bool>> {
    let key = descriptor_metadata(fd).map(|metadata| (metadata.dev(), metadata.ino()))?;
    TEST_RELEASE_FENCES.with(|fences| fences.borrow().get(&key).copied())
}

fn test_syncobj_fixture_fd(fd: RawFd) -> bool {
    let Some(key) = descriptor_metadata(fd).map(|metadata| (metadata.dev(), metadata.ino())) else {
        return false;
    };
    TEST_SYNCOBJ_FDS.with(|fds| fds.borrow().contains(&key))
}

fn mock_device_id() -> Option<u64> {
    TEST_MOCK_GPU.with(|cell| cell.get())
}

fn test_source_outcome() -> Option<SourceOutcome> {
    TEST_SOURCE_OUTCOME.with(|cell| cell.get())
}

fn test_syncobj_foreign() -> bool {
    TEST_SYNCOBJ_FOREIGN.with(|cell| cell.get())
}

/// Clear the thread-local test hooks after a test.
#[doc(hidden)]
pub fn clear_test_hooks() {
    TEST_MOCK_GPU.with(|cell| cell.set(None));
    TEST_SOURCE_OUTCOME.with(|cell| cell.set(None));
    TEST_SYNCOBJ_FOREIGN.with(|cell| cell.set(false));
    TEST_BLOCK_SNAPSHOT_ACQUIRE.with(|cell| cell.set(false));
    TEST_ACQUIRE_WRITES.with(|writes| writes.borrow_mut().clear());
    TEST_BLOCK_SNAPSHOT_READBACK.with(|cell| cell.set(false));
    TEST_READBACK_SYNC_FAIL.with(|cell| cell.set(false));
    TEST_FENCE_EXPORT_FAIL.with(|cell| cell.set(false));
    TEST_PARTIAL_COMPOSE_FAIL.with(|cell| cell.set(false));
    TEST_FAIL_BASE_IMPORT.with(|cell| cell.set(false));
    TEST_NO_COMPOSE_SHADOW.with(|cell| cell.set(false));
    TEST_TIMELINE_UNAVAILABLE.with(|cell| cell.set(false));
    TEST_SYNCOBJ_QUERY_FAIL.with(|cell| cell.set(false));
    TEST_SYNCOBJ_SIGNAL_FAIL.with(|cell| cell.set(false));
    TEST_SNAPSHOT_PADDING.with(|cell| cell.set(0));
    TEST_SNAPSHOT_SCRATCH.with(|cell| cell.set(None));
    TEST_ALLOCATION_BOUND.with(|cell| cell.set(None));
    TEST_READBACK_LIMIT.with(|cell| cell.set(None));
    TEST_BLOCK_PBO_READBACK.with(|cell| cell.set(false));
    TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.set(false));
    TEST_SYNC_FILE_QUERY_FAIL.with(|cell| cell.set(false));
    TEST_SOURCE_PBO_FENCE_EXPORT_FAIL.with(|cell| cell.set(false));
    TEST_SYNCOBJ_SIGNAL_CALLS.with(|cell| cell.set(0));
    TEST_BASE_READER_DUP_FAIL.with(|cell| cell.set(false));
    TEST_HOLD_BLOCKED_WORKER.with(|cell| cell.set(false));
    TEST_FAIL_GPU_IMPORTS.with(|cell| cell.set((false, false)));
    TEST_UNPROVEN_PROOF.with(|cell| cell.set(false));
    TEST_EXTRA_RESERVATION_HOLD.with(|cell| cell.set(0));
    TEST_RELEASE_FENCES.with(|fences| fences.borrow_mut().clear());
    TEST_SYNCOBJ_FDS.with(|fds| fds.borrow_mut().clear());
}

fn blocked_snapshot_acquire() -> Option<OwnedFd> {
    if !TEST_BLOCK_SNAPSHOT_ACQUIRE.with(|cell| cell.get()) {
        return None;
    }
    let mut fds = [-1i32; 2];
    // SAFETY: `fds` is a two-element C array owned by this call.
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: both descriptors are fresh from `pipe`.
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    for fd in [read.as_raw_fd(), write.as_raw_fd()] {
        // SAFETY: fcntl only sets the descriptor flag.
        unsafe {
            fcntl(fd, F_SETFD, FD_CLOEXEC);
        }
    }
    TEST_ACQUIRE_WRITES.with(|writes| writes.borrow_mut().push(write));
    Some(read)
}

pub struct GpuBroker {
    pub enabled: bool,
    /// Declared before `render_node` so the GBM/EGL teardown runs while the
    /// library-owned device descriptor is still open.
    real: Option<RealDevice>,
    render_node: Option<OwnedFd>,
    pub device_id: u64,
    pub device_generation: u64,
    pub formats: Vec<GpuFormat>,
    pub timeline: bool,
    pub render_argb: bool,
    bound_rule: Option<AllocationBoundRule>,
    ledger: Rc<RefCell<GpuLedger>>,
    next_buffer_id: u64,
    pub(crate) fallback_jobs: BTreeMap<u64, FallbackJob>,
    pub(crate) fallback_used: BTreeSet<u64>,
    pub(crate) source_readbacks: BTreeMap<u64, SourceReadbackJob>,
    next_readback_id: u64,
    readback_gate: Arc<ReadbackGate>,
    active_readbacks: Arc<AtomicUsize>,
    /// Scratch allocations that actually participated in compose/export,
    /// recorded for identity/length assertions in tests.
    test_scratch_usage: Vec<((u64, u64), u64)>,
    /// Number of times a kernel or scratch allocation entry was invoked.
    test_allocation_attempts: u64,
    /// Entry state for each allocation call: `(attempt, bytes_used,
    /// bytes_reserved)` captured before the backend allocation runs.
    test_allocation_trace: Vec<(u64, u64, u64)>,
    /// Number of backend readbacks (CPU worker or PBO) actually submitted.
    test_readback_submissions: u64,
    /// Pinned test clock synced from `Server` so worker completion timestamps
    /// compare cleanly against deterministic test deadlines (`0` = real clock).
    test_clock_ns: Arc<AtomicU64>,
    pub(crate) pending_releases: Vec<PendingRelease>,
    pub(crate) cancelled_readbacks: Vec<CancelledReadback>,
    base_readers: Vec<BaseReader>,
    cancelled_pbo_readbacks: Vec<EglPboReadback>,
    unproven_pbo_readbacks: Vec<EglPboReadback>,
    retired_worker_readbacks: Vec<RetiredWorkerReadback>,
    pub(crate) gpu_copy_count: u64,
    pub(crate) source_copy_count: u64,
    pub(crate) cpu_readback_count: u64,
    ops: Vec<GpuOp>,
}

impl Drop for GpuBroker {
    fn drop(&mut self) {
        for job in self.fallback_jobs.values_mut() {
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
        }
        for job in self.source_readbacks.values_mut() {
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
        }
        // Release any test-held worker so teardown never leaves it blocked.
        self.readback_gate.open();
        if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
            for pbo in self.cancelled_pbo_readbacks.drain(..) {
                egl.delete_pbo(pbo.pbo);
            }
            for pbo in self.unproven_pbo_readbacks.drain(..) {
                egl.delete_pbo(pbo.pbo);
            }
        }
        self.retired_worker_readbacks.clear();
    }
}

fn real_driver_name(libs: &RealLibs, fd: RawFd) -> Option<String> {
    // SAFETY: `fd` is a live DRM descriptor and the returned version record
    // is freed with the matching libdrm call below.
    let version = unsafe { (libs.drm_get_version)(fd) };
    if version.is_null() {
        return None;
    }
    // SAFETY: `version` is non-null and owned by libdrm until freed.
    let name = unsafe {
        let name = (*version).name;
        if name.is_null() {
            None
        } else {
            CStr::from_ptr(name).to_str().ok().map(str::to_owned)
        }
    };
    // SAFETY: `version` came from drmGetVersion above.
    unsafe { (libs.drm_free_version)(version) };
    name
}

fn backend_page_size() -> Option<u64> {
    // SAFETY: sysconf only reads a system configuration value.
    let value = unsafe { sysconf(SC_PAGESIZE) };
    (value > 0).then_some(value as u64)
}

impl GpuBroker {
    pub(crate) fn disabled() -> Self {
        let ledger = GpuLedger::new(0);
        Self {
            enabled: false,
            real: None,
            render_node: None,
            device_id: 0,
            device_generation: 0,
            formats: Vec::new(),
            timeline: false,
            render_argb: false,
            bound_rule: None,
            ledger,
            next_buffer_id: 1,
            fallback_jobs: BTreeMap::new(),
            fallback_used: BTreeSet::new(),
            source_readbacks: BTreeMap::new(),
            next_readback_id: 1,
            readback_gate: ReadbackGate::new(),
            active_readbacks: Arc::new(AtomicUsize::new(0)),
            test_scratch_usage: Vec::new(),
            test_allocation_attempts: 0,
            test_allocation_trace: Vec::new(),
            test_readback_submissions: 0,
            test_clock_ns: Arc::new(AtomicU64::new(0)),
            pending_releases: Vec::new(),
            cancelled_readbacks: Vec::new(),
            base_readers: Vec::new(),
            cancelled_pbo_readbacks: Vec::new(),
            unproven_pbo_readbacks: Vec::new(),
            retired_worker_readbacks: Vec::new(),
            gpu_copy_count: 0,
            source_copy_count: 0,
            cpu_readback_count: 0,
            ops: Vec::new(),
        }
    }

    pub fn new(config: GpuConfig, max_bytes: u64) -> Result<Self, GpuCreateError> {
        if max_bytes == 0 || config.device_generation == 0 {
            return Err(GpuCreateError::Invalid);
        }
        if config.render_node_fd < 0 {
            return Err(GpuCreateError::Invalid);
        }
        let metadata = descriptor_metadata(config.render_node_fd).ok_or(GpuCreateError::Invalid)?;
        let kind = metadata.mode() & S_IFMT;
        if kind != S_IFCHR {
            return Err(GpuCreateError::Invalid);
        }
        // GBM needs a read-write render node; Mesa dereferences a read-only
        // descriptor instead of failing, so reject it before any device call.
        // SAFETY: fcntl only reads descriptor flags.
        let flags = unsafe { fcntl(config.render_node_fd, F_GETFL) };
        if flags < 0 || flags & O_ACCMODE != O_RDWR {
            return Err(GpuCreateError::Invalid);
        }
        if config.formats.is_empty() {
            return Err(GpuCreateError::Invalid);
        }
        let mut formats = Vec::new();
        for format in &config.formats {
            validate_format(format, config.render_argb, config.timeline)?;
            formats.push(*format);
        }
        formats.sort_unstable();
        formats.dedup();
        let mut real_device = None;
        let bound_rule;
        let device_id = metadata.rdev();
        let owned_render_node;
        if let Some(expected_rdev) = mock_device_id() {
            if metadata.rdev() != expected_rdev {
                return Err(GpuCreateError::Invalid);
            }
            if config.timeline && TEST_TIMELINE_UNAVAILABLE.with(|cell| cell.get()) {
                return Err(GpuCreateError::Invalid);
            }
            owned_render_node =
                dup_cloexec(config.render_node_fd).map_err(|_| GpuCreateError::Limit)?;
            let mock_rule = AllocationBoundRule::Mock(MockBoundRule::from_current_hooks());
            if !validate_creation_bounds(&mock_rule, &formats, config.render_argb) {
                return Err(GpuCreateError::Invalid);
            }
            bound_rule = mock_rule;
        } else {
            let libs = load_real_libs().ok_or(GpuCreateError::Invalid)?;
            // SAFETY: the descriptor is open and the function comes from
            // libdrm.
            let node_type = unsafe { (libs.drm_get_node_type_from_fd)(config.render_node_fd) };
            if node_type != DRM_NODE_RENDER {
                return Err(GpuCreateError::Invalid);
            }
            // Duplicate first so GBM, EGL and all DRM ioctls run solely on
            // the library-owned CLOEXEC descriptor (C-X03-ADMIT).  Any later
            // failure drops `real_device` before `owned_render_node`.
            owned_render_node =
                dup_cloexec(config.render_node_fd).map_err(|_| GpuCreateError::Limit)?;
            let device_fd = owned_render_node.as_raw_fd();
            let driver = real_driver_name(&libs, device_fd).ok_or(GpuCreateError::Invalid)?;
            let (real_bound, amdgpu) = match driver.as_str() {
                "i915" => {
                    let page_size = backend_page_size().ok_or(GpuCreateError::Invalid)?;
                    (RealBoundRule::I915 { page_size }, None)
                }
                "amdgpu" => {
                    let device = AmdgpuDevice::new(device_fd).ok_or(GpuCreateError::Invalid)?;
                    let size_alignment = device
                        .size_alignment()
                        .ok_or(GpuCreateError::Invalid)?
                        .max(backend_page_size().ok_or(GpuCreateError::Invalid)?);
                    (RealBoundRule::Amdgpu { size_alignment }, Some(device))
                }
                _ => return Err(GpuCreateError::Invalid),
            };
            if config.timeline && !probe_real_timeline_capability(&libs, device_fd) {
                return Err(GpuCreateError::Invalid);
            }
            // SAFETY: `device_fd` is owned by `owned_render_node` and stays
            // alive longer than `device`.
            let gbm = unsafe { (libs.gbm_create_device)(device_fd) };
            if gbm.is_null() {
                return Err(GpuCreateError::Invalid);
            }
            let libs = Rc::new(libs);
            // Wrap `gbm` immediately so an EGL or format-probe failure always
            // destroys the GBM device cleanly.
            let mut device = RealDevice {
                gbm,
                libs: Rc::clone(&libs),
                egl: None,
                amdgpu,
                bound: real_bound,
                device_fd,
            };
            let egl = RealEgl::new(gbm, libs).ok_or(GpuCreateError::Invalid)?;
            if !egl.native_fence_supported() {
                return Err(GpuCreateError::Invalid);
            }
            device.egl = Some(egl);
            for format in &formats {
                if !real_format_acceptable(
                    &device,
                    format.fourcc,
                    format.plane_count,
                    format.modifier,
                ) {
                    return Err(GpuCreateError::Invalid);
                }
            }
            let real_rule = AllocationBoundRule::Real(real_bound);
            if !validate_creation_bounds(&real_rule, &formats, config.render_argb) {
                return Err(GpuCreateError::Invalid);
            }
            bound_rule = real_rule;
            real_device = Some(device);
        }
        Ok(Self {
            enabled: true,
            real: real_device,
            render_node: Some(owned_render_node),
            device_id,
            device_generation: config.device_generation,
            formats,
            timeline: config.timeline,
            render_argb: config.render_argb,
            bound_rule: Some(bound_rule),
            ledger: GpuLedger::new(max_bytes),
            next_buffer_id: 1,
            fallback_jobs: BTreeMap::new(),
            fallback_used: BTreeSet::new(),
            source_readbacks: BTreeMap::new(),
            next_readback_id: 1,
            readback_gate: ReadbackGate::new(),
            active_readbacks: Arc::new(AtomicUsize::new(0)),
            test_scratch_usage: Vec::new(),
            test_allocation_attempts: 0,
            test_allocation_trace: Vec::new(),
            test_readback_submissions: 0,
            test_clock_ns: Arc::new(AtomicU64::new(0)),
            pending_releases: Vec::new(),
            cancelled_readbacks: Vec::new(),
            base_readers: Vec::new(),
            cancelled_pbo_readbacks: Vec::new(),
            unproven_pbo_readbacks: Vec::new(),
            retired_worker_readbacks: Vec::new(),
            gpu_copy_count: 0,
            source_copy_count: 0,
            cpu_readback_count: 0,
            ops: Vec::new(),
        })
    }

    pub fn open_render_node(&self) -> Option<OwnedFd> {
        self.render_node
            .as_ref()
            .and_then(|fd| dup_cloexec(fd.as_raw_fd()).ok())
    }

    pub(crate) fn render_fd(&self) -> Option<RawFd> {
        self.render_node.as_ref().map(|fd| fd.as_raw_fd())
    }

    pub fn bytes_used(&self) -> u64 {
        self.ledger.borrow().used
    }

    pub fn bytes_reserved(&self) -> u64 {
        self.ledger.borrow().reserved
    }

    /// Test harness counters: snapshot copies, source copies and CPU readbacks.
    #[doc(hidden)]
    pub fn test_counters(&self) -> (u64, u64, u64) {
        (
            self.gpu_copy_count,
            self.source_copy_count,
            self.cpu_readback_count,
        )
    }

    /// Backend operations recorded since instance creation (test harness).
    #[doc(hidden)]
    pub fn test_gpu_ops(&self) -> Vec<GpuOp> {
        self.ops.clone()
    }

    /// Scratch allocations that actually participated in a compose/export,
    /// as `(allocation key, kernel length)` (test harness).
    #[doc(hidden)]
    pub fn test_scratch_usage(&self) -> Vec<((u64, u64), u64)> {
        self.test_scratch_usage.clone()
    }

    /// Live billed GPU allocations as `(allocation key, kernel length)`.
    #[doc(hidden)]
    pub fn test_allocations(&self) -> Vec<((u64, u64), u64)> {
        self.ledger
            .borrow()
            .allocations
            .iter()
            .filter_map(|(key, weak)| weak.upgrade().map(|allocation| (*key, allocation.len)))
            .collect()
    }

    /// Number of readbacks initiated but not yet complete (test harness).
    #[doc(hidden)]
    pub fn test_pending_readbacks(&self) -> usize {
        let on_demand = self
            .fallback_jobs
            .values()
            .filter(|job| matches!(job.state, FallbackState::Pending))
            .count();
        let source = self
            .source_readbacks
            .values()
            .filter(|job| matches!(job.state, SourceReadbackState::Initiated))
            .count();
        on_demand + source
    }

    /// Readback workers currently holding one of the bounded slots.
    #[doc(hidden)]
    pub fn test_active_readbacks(&self) -> usize {
        self.active_readbacks.load(Ordering::Acquire)
    }

    /// Number of kernel or scratch allocation entry calls (test harness).
    #[doc(hidden)]
    pub fn test_allocation_attempts(&self) -> u64 {
        self.test_allocation_attempts
    }

    /// Per-call entry state `(attempt, bytes_used, bytes_reserved)` captured
    /// before each backend allocation entry (test harness).
    #[doc(hidden)]
    pub fn test_allocation_trace(&self) -> Vec<(u64, u64, u64)> {
        self.test_allocation_trace.clone()
    }

    /// Verified target bound for an XRGB8888 snapshot of the given size, as
    /// reported to the budget admission path (test harness).
    #[doc(hidden)]
    pub fn test_snapshot_bound_bytes(&self, width: u32, height: u32) -> Option<u64> {
        let format = self.snapshot_format(FORMAT_XRGB8888)?;
        self.allocation_bound(
            GpuAllocationKind::Target,
            FORMAT_XRGB8888,
            format.modifier,
            format.plane_count,
            width,
            height,
        )
        .ok()
    }

    /// The frozen per-device bound basis and applicable domain for D
    /// evidence (test harness).
    #[doc(hidden)]
    pub fn test_bound_report(&self) -> Option<String> {
        let rule = self.bound_rule.as_ref()?;
        let paths = required_allocation_uses(&self.formats, self.render_argb)
            .into_iter()
            .map(|usage| {
                format!(
                    "{:?}:{:08x}:{:x}:{}",
                    usage.kind, usage.fourcc, usage.modifier, usage.plane_count
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        Some(format!(
            "device_id=0x{:x} generation={} {} paths=[{}]",
            self.device_id,
            self.device_generation,
            rule.report(),
            paths
        ))
    }

    /// Number of backend readbacks actually submitted (test harness).
    #[doc(hidden)]
    pub fn test_readback_submissions(&self) -> u64 {
        self.test_readback_submissions
    }

    pub(crate) fn set_test_clock_ns(&self, now_ns: u64) {
        self.test_clock_ns.store(now_ns, Ordering::Release);
    }

    fn try_acquire_readback_slot(&self) -> Option<ReadbackSlotGuard> {
        let mut current = self.active_readbacks.load(Ordering::Acquire);
        loop {
            if current >= readback_limit() {
                return None;
            }
            match self.active_readbacks.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(ReadbackSlotGuard(Arc::clone(&self.active_readbacks))),
                Err(observed) => current = observed,
            }
        }
    }

    fn allocation_use(
        &self,
        kind: GpuAllocationKind,
        fourcc: u32,
        modifier: u64,
        plane_count: u32,
    ) -> GpuAllocationUse {
        let alignment = match self.bound_rule {
            Some(AllocationBoundRule::Real(rule)) => rule.size_alignment(),
            _ => 0,
        };
        GpuAllocationUse {
            kind,
            fourcc,
            modifier,
            plane_count,
            alignment,
        }
    }

    fn allocation_bound(
        &self,
        kind: GpuAllocationKind,
        fourcc: u32,
        modifier: u64,
        plane_count: u32,
        width: u32,
        height: u32,
    ) -> Result<u64, GpuError> {
        let usage = self.allocation_use(kind, fourcc, modifier, plane_count);
        self.bound_rule
            .as_ref()
            .and_then(|rule| rule.bound(usage, width, height))
            .ok_or(GpuError::BadAlloc)
    }

    fn mock_padding(&self) -> u64 {
        match self.bound_rule {
            Some(AllocationBoundRule::Mock(rule)) => rule.padding,
            _ => 0,
        }
    }

    fn scratch_is_planned(&self, scratch_needed: bool) -> bool {
        scratch_needed
            || self
                .bound_rule
                .as_ref()
                .and_then(AllocationBoundRule::scratch_hint)
                .is_some()
    }

    fn record_op(&mut self, op: GpuOp) {
        if self.ops.len() >= 1024 {
            self.ops.remove(0);
        }
        self.ops.push(op);
    }

    pub fn reserve_snapshot_bytes(&self, bytes: u64) -> bool {
        self.ledger.borrow_mut().reserve_snapshot(bytes)
    }

    pub fn release_snapshot_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.ledger.borrow_mut().release_snapshot(bytes);
        }
    }

    pub(crate) fn has_real_device(&self) -> bool {
        self.real.is_some()
    }

    pub(crate) fn snapshot_cost(
        &self,
        width: u32,
        height: u32,
        depth: u8,
        bpp: u8,
        scratch_needed: bool,
    ) -> Result<(u64, u64), GpuError> {
        let fourcc = self
            .format_for_depth(depth, bpp)
            .ok_or(GpuError::BadMatch)?;
        let format = self.snapshot_format(fourcc).ok_or(GpuError::BadMatch)?;
        let snapshot = self.allocation_bound(
            GpuAllocationKind::Target,
            fourcc,
            format.modifier,
            format.plane_count,
            width,
            height,
        )?;
        let scratch = if self.scratch_is_planned(scratch_needed) {
            self.allocation_bound(
                GpuAllocationKind::Scratch,
                fourcc,
                MODIFIER_LINEAR,
                1,
                width,
                height,
            )?
        } else {
            0
        };
        Ok((snapshot, scratch))
    }

    pub(crate) fn format_for_depth(&self, depth: u8, bpp: u8) -> Option<u32> {
        match (depth, bpp) {
            (24, 32) => Some(FORMAT_XRGB8888),
            (32, 32) if self.render_argb => Some(FORMAT_ARGB8888),
            _ => None,
        }
    }

    pub(crate) fn supported_modifiers(&self, fourcc: u32) -> Vec<u64> {
        let mut modifiers: Vec<u64> = self
            .formats
            .iter()
            .filter(|format| {
                format.fourcc == fourcc
                    && format.modifier != MODIFIER_INVALID
                    && format.sync_modes & SYNC_MODE_SYNC_FILE != 0
            })
            .map(|format| format.modifier)
            .collect();
        modifiers.sort_unstable();
        modifiers.dedup();
        modifiers
    }

    pub(crate) fn matching_format(
        &self,
        fourcc: u32,
        modifier: u64,
        plane_count: u32,
    ) -> Option<GpuFormat> {
        self.formats.iter().copied().find(|format| {
            format.fourcc == fourcc
                && format.modifier == modifier
                && format.plane_count == plane_count
        })
    }

    /// Legacy single-plane imports may use the implicit layout or linear.
    pub(crate) fn legacy_format(&self, fourcc: u32, plane_count: u32) -> Option<GpuFormat> {
        let mut candidates: Vec<GpuFormat> = self
            .formats
            .iter()
            .copied()
            .filter(|format| {
                format.fourcc == fourcc
                    && format.plane_count == plane_count
                    && (format.modifier == MODIFIER_LINEAR || format.modifier == MODIFIER_INVALID)
            })
            .collect();
        candidates.sort_by_key(|format| (format.modifier != MODIFIER_LINEAR, format.modifier));
        candidates.into_iter().next()
    }

    pub(crate) fn snapshot_format(&self, fourcc: u32) -> Option<GpuFormat> {
        select_snapshot_format(&self.formats, fourcc)
    }

    pub(crate) fn export_format(&self, fourcc: u32) -> Option<GpuFormat> {
        select_export_format(&self.formats, fourcc)
    }

    /// Import one DMA-BUF fd set into a Pixmap backing.  Every unique kernel
    /// allocation is charged before any state commits.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn import_backing(
        &mut self,
        width: u16,
        height: u16,
        depth: u8,
        bpp: u8,
        modifier: u64,
        num_buffers: u8,
        strides: &[u32; 4],
        offsets: &[u32; 4],
        fds: Vec<OwnedFd>,
        legacy: bool,
    ) -> Result<GpuPixmapBacking, GpuError> {
        if !self.enabled {
            return Err(GpuError::BadMatch);
        }
        let Some(fourcc) = self.format_for_depth(depth, bpp) else {
            return Err(GpuError::BadMatch);
        };
        if width == 0 || height == 0 || num_buffers == 0 || num_buffers > 4 {
            return Err(GpuError::BadValue);
        }
        let plane_count = u32::from(num_buffers);
        if fds.len() != usize::from(num_buffers) {
            return Err(GpuError::BadValue);
        }
        let format = if legacy {
            if strides[0] == 0 || offsets[0] != 0 {
                return Err(GpuError::BadValue);
            }
            self.legacy_format(fourcc, plane_count)
        } else {
            self.matching_format(fourcc, modifier, plane_count)
        };
        let Some(format) = format else {
            return Err(GpuError::BadMatch);
        };
        let mut allocations: Vec<Rc<GpuAllocation>> = Vec::new();
        let mut plane_fds = Vec::with_capacity(fds.len());
        let mut distinct: Vec<((u64, u64), u64, usize)> = Vec::new();
        for (index, fd) in fds.into_iter().enumerate() {
            let metadata = descriptor_metadata(fd.as_raw_fd()).ok_or(GpuError::BadValue)?;
            let len = descriptor_length(fd.as_raw_fd()).ok_or(GpuError::BadValue)?;
            let stride = strides[index];
            let offset = offsets[index];
            if stride == 0 {
                return Err(GpuError::BadValue);
            }
            if index == 0 && u64::from(stride) < u64::from(width) * 4 {
                return Err(GpuError::BadValue);
            }
            let extent = u64::from(offset)
                .checked_add(u64::from(stride) * u64::from(height))
                .ok_or(GpuError::BadValue)?;
            if extent > len {
                return Err(GpuError::BadValue);
            }
            let key = (metadata.dev(), metadata.ino());
            if !distinct.iter().any(|(existing, _, _)| *existing == key) {
                distinct.push((key, len, index));
            }
            plane_fds.push(Rc::new(fd));
        }
        for (key, len, index) in &distinct {
            let source = plane_fds[*index].as_raw_fd();
            let dup = dup_cloexec(source).map_err(|_| GpuError::BadAlloc)?;
            let allocation = GpuLedger::reserve(&self.ledger, *key, *len, Some(dup))?;
            allocations.push(allocation);
        }
        let outcome = if let Some(hooked) = test_source_outcome() {
            hooked
        } else if let Some(real) = &self.real {
            self.classify_real_source(real, &plane_fds, &format, width, height, strides, offsets)
        } else {
            SourceOutcome::Native
        };
        let readable = outcome != SourceOutcome::Unreadable;
        Ok(GpuPixmapBacking {
            width,
            height,
            depth,
            bpp,
            modifier: format.modifier,
            plane_count,
            strides: *strides,
            offsets: *offsets,
            plane_fds,
            allocations,
            aux_allocations: Vec::new(),
            outcome,
            readable,
        })
    }

    /// Probe the authorized device with the real descriptor.  The chain is the
    /// same one Present commit walks: direct EGL import, then a GBM import
    /// suitable for one device-side copy, then CPU readability only for a
    /// verified linear/implicit layout.
    fn classify_real_source(
        &self,
        real: &RealDevice,
        plane_fds: &[Rc<OwnedFd>],
        format: &GpuFormat,
        width: u16,
        height: u16,
        strides: &[u32; 4],
        offsets: &[u32; 4],
    ) -> SourceOutcome {
        let (fail_direct, fail_gbm) = test_fail_gpu_imports();
        if let Some(egl) = real.egl.as_ref() {
            let raw: Vec<RawFd> = plane_fds.iter().map(|fd| fd.as_raw_fd()).collect();
            if !fail_direct {
                if let Some(image) = egl.import_image(
                    u32::from(width),
                    u32::from(height),
                    format.fourcc,
                    format.modifier,
                    raw.len(),
                    &raw,
                    strides,
                    offsets,
                ) {
                    egl.destroy_image(image);
                    return SourceOutcome::Native;
                }
            }
            if !fail_gbm {
                if let Some((image, bo)) = egl.import_gbm_image(
                    u32::from(width),
                    u32::from(height),
                    format.fourcc,
                    format.modifier,
                    raw.len(),
                    &raw,
                    strides,
                    offsets,
                ) {
                    egl.destroy_gbm_image(image, bo);
                    return SourceOutcome::GpuCopy;
                }
            }
        }
        if self.cpu_layout_readable(
            plane_fds.len(),
            format.modifier,
            strides,
            offsets,
            width,
            height,
        ) {
            SourceOutcome::CpuReadback
        } else {
            SourceOutcome::Unreadable
        }
    }

    /// Whether the declared layout can be synchronously read through a CPU
    /// mapping without guessing about explicit tiling or missing planes.
    fn cpu_layout_readable(
        &self,
        plane_count: usize,
        modifier: u64,
        strides: &[u32; 4],
        offsets: &[u32; 4],
        width: u16,
        height: u16,
    ) -> bool {
        // Only an explicit linear modifier proves the actual kernel layout is
        // CPU-readable; MODIFIER_INVALID is an implicit legacy layout whose
        // real tiling/stride is not established by the declared fields
        // (C-X03-FALLBACK).
        if plane_count != 1 || modifier != MODIFIER_LINEAR {
            return false;
        }
        if strides[0] < u32::from(width) * 4 {
            return false;
        }
        let Some(required) =
            u64::from(offsets[0]).checked_add(u64::from(strides[0]) * u64::from(height))
        else {
            return false;
        };
        // The backing allocation length is the kernel length of its plane fd;
        // `import_backing` has already verified extent <= len.
        required > 0
    }

    /// Export a software Pixmap to an authorized device allocation and charge
    /// the GPU budget.
    pub(crate) fn export_backing_from_pixels(
        &mut self,
        width: u16,
        height: u16,
        depth: u8,
        bpp: u8,
        pixels: &[u32],
    ) -> Result<GpuPixmapBacking, GpuError> {
        if !self.enabled {
            return Err(GpuError::BadMatch);
        }
        let Some(fourcc) = self.format_for_depth(depth, bpp) else {
            return Err(GpuError::BadMatch);
        };
        let Some(format) = self.export_format(fourcc) else {
            return Err(GpuError::BadMatch);
        };
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(GpuError::BadMatch)?;
        if pixels.len() * 4 != len {
            return Err(GpuError::BadMatch);
        }
        let mut bytes = Vec::with_capacity(len);
        for pixel in pixels {
            bytes.extend_from_slice(&pixel.to_le_bytes());
        }
        let target_bound = self.allocation_bound(
            GpuAllocationKind::Target,
            fourcc,
            format.modifier,
            format.plane_count,
            u32::from(width),
            u32::from(height),
        )?;
        let scratch_bytes = if self.scratch_is_planned(self.real.is_some()) {
            self.allocation_bound(
                GpuAllocationKind::Scratch,
                fourcc,
                MODIFIER_LINEAR,
                1,
                u32::from(width),
                u32::from(height),
            )?
        } else {
            0
        };
        let requested = target_bound
            .checked_add(scratch_bytes)
            .ok_or(GpuError::BadAlloc)?;
        if !self.reserve_snapshot_bytes(requested) {
            return Err(GpuError::BadAlloc);
        }
        let target = match self.allocate_kernel_backing(
            u32::from(width),
            u32::from(height),
            fourcc,
            format.modifier,
            &bytes,
        ) {
            Ok(backing) => backing,
            Err(error) => {
                self.release_snapshot_bytes(requested);
                return Err(error);
            }
        };
        let scratch = if scratch_bytes > 0 {
            match self.allocate_scratch_backing(
                u32::from(width),
                u32::from(height),
                fourcc,
                scratch_bytes,
            ) {
                Ok(backing) => Some(backing),
                Err(error) => {
                    drop(target.fd);
                    self.release_snapshot_bytes(requested);
                    return Err(error);
                }
            }
        } else {
            None
        };
        let target_len = target.len;
        let scratch_len = scratch.as_ref().map(|scratch| scratch.len).unwrap_or(0);
        let Some(total) = target_len.checked_add(scratch_len) else {
            drop(target.fd);
            if let Some(scratch) = scratch {
                drop(scratch.fd);
            }
            self.release_snapshot_bytes(requested);
            return Err(GpuError::BadAlloc);
        };
        let reserved = if total > requested {
            drop(target.fd);
            if let Some(scratch) = scratch {
                drop(scratch.fd);
            }
            self.release_snapshot_bytes(requested);
            return Err(GpuError::BadAlloc);
        } else if total == requested {
            requested
        } else if self.ledger.borrow_mut().adjust_snapshot(requested, total) {
            total
        } else {
            drop(target.fd);
            if let Some(scratch) = scratch {
                drop(scratch.fd);
            }
            self.release_snapshot_bytes(requested);
            return Err(GpuError::BadAlloc);
        };
        let Some(metadata) = descriptor_metadata(target.fd.as_raw_fd()) else {
            drop(target.fd);
            if let Some(scratch) = scratch {
                drop(scratch.fd);
            }
            self.release_snapshot_bytes(reserved);
            return Err(GpuError::BadValue);
        };
        let key = (metadata.dev(), metadata.ino());
        let AllocatedBacking {
            fd,
            stride,
            modifier: actual_modifier,
            len: actual_len,
        } = target;
        let mut requests = vec![(key, actual_len, Some(fd))];
        let mut scratch_record = None;
        if let Some(scratch) = scratch {
            let Some(scratch_meta) = descriptor_metadata(scratch.fd.as_raw_fd()) else {
                for (_, _, fd) in requests {
                    drop(fd);
                }
                drop(scratch.fd);
                self.release_snapshot_bytes(reserved);
                return Err(GpuError::BadValue);
            };
            let scratch_key = (scratch_meta.dev(), scratch_meta.ino());
            scratch_record = Some((
                scratch_key,
                scratch.len,
                scratch.fd.as_raw_fd(),
                scratch.stride,
            ));
            requests.push((scratch_key, scratch.len, Some(scratch.fd)));
        }
        let mut allocations = match GpuLedger::commit_reserved(&self.ledger, reserved, requests) {
            Ok(allocations) => allocations,
            Err(error) => {
                self.release_snapshot_bytes(reserved);
                return Err(error);
            }
        };
        if allocations.is_empty() {
            return Err(GpuError::BadAlloc);
        }
        let allocation = allocations.remove(0);
        let aux_allocations = allocations;
        let Some(raw_fd) = allocation.fd.as_ref().map(|fd| fd.as_raw_fd()) else {
            return Err(GpuError::BadAlloc);
        };
        if let Some((scratch_key, scratch_len, _scratch_fd, scratch_stride)) = scratch_record {
            let scratch_fd = aux_allocations
                .first()
                .and_then(|allocation| allocation.fd.as_ref())
                .map(|fd| fd.as_raw_fd())
                .ok_or(GpuError::BadAlloc)?;
            self.test_scratch_usage.push((scratch_key, scratch_len));
            if self.real.is_some() {
                if write_fd_linear(
                    scratch_fd,
                    scratch_stride as usize,
                    usize::from(height),
                    &bytes,
                )
                .is_none()
                {
                    return Err(GpuError::BadMatch);
                }
                let fence = self.materialize_sync(
                    u32::from(width),
                    u32::from(height),
                    fourcc,
                    format.modifier,
                    raw_fd,
                    stride,
                    scratch_fd,
                    scratch_stride,
                )?;
                // A submitted copy keeps the target and scratch allocations
                // retained until the completion fence settles; without a
                // fence, completion is unproven and they stay billed
                // (C-X03-BUDGET).
                let fence_unproven = fence.is_none();
                let unsettled = self.build_snapshot(
                    u32::from(width),
                    u32::from(height),
                    depth,
                    bpp,
                    0,
                    format,
                    actual_modifier,
                    stride,
                    Rc::clone(&allocation),
                    aux_allocations.clone(),
                    fence.map(Rc::new),
                    fence_unproven,
                )?;
                if !unsettled.acquire_ready() {
                    self.retain_unsettled_snapshot(unsettled, 0);
                }
                if fence_unproven {
                    return Err(GpuError::BadMatch);
                }
            } else {
                self.write_mock_backing(scratch_fd, &bytes)?;
                let staged = read_fd_range(scratch_fd, 0, len).ok_or(GpuError::BadMatch)?;
                self.write_mock_backing(raw_fd, &staged)?;
            }
        } else if self.real.is_some() {
            return Err(GpuError::BadMatch);
        } else {
            self.write_mock_backing(raw_fd, &bytes)?;
        }
        let plane_fds = allocation
            .fd
            .as_ref()
            .and_then(|fd| dup_cloexec(fd.as_raw_fd()).ok())
            .map(|dup| vec![Rc::new(dup)]);
        let Some(plane_fds) = plane_fds else {
            return Err(GpuError::BadAlloc);
        };
        Ok(GpuPixmapBacking {
            width,
            height,
            depth,
            bpp,
            modifier: actual_modifier,
            plane_count: 1,
            strides: [stride, 0, 0, 0],
            offsets: [0, 0, 0, 0],
            plane_fds,
            allocations: vec![allocation],
            aux_allocations,
            outcome: SourceOutcome::Native,
            readable: true,
        })
    }

    /// Materialize one visible Present as an immutable full-Surface GPU
    /// snapshot, or fall back to exactly one CPU readback.  The admission
    /// reservation is consumed atomically: either it becomes the exact
    /// snapshot + scratch charge before any write, or it is released.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn materialize_present(
        &mut self,
        width: u32,
        height: u32,
        depth: u8,
        bpp: u8,
        frame_sequence: u64,
        base_pixels: &[u8],
        overlay: &[Damage],
        placements: &[SnapshotPlacement],
        premultiply: bool,
        source: &GpuPixmapBacking,
        reserved: u64,
        scratch_bytes: u64,
        base_snapshot: Option<Rc<GpuSnapshot>>,
    ) -> PresentMaterialization {
        let paths = if !self.enabled {
            None
        } else {
            self.format_for_depth(depth, bpp)
                .and_then(|fourcc| self.snapshot_format(fourcc).map(|format| (fourcc, format)))
        };
        let Some((fourcc, format)) = paths else {
            self.release_snapshot_bytes(reserved);
            return PresentMaterialization::BadMatch;
        };
        let tight = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|value| value.checked_mul(4));
        if tight != Some(base_pixels.len() as u64) {
            self.release_snapshot_bytes(reserved);
            return PresentMaterialization::BadMatch;
        }
        // Resolve the backend chain once, in the order a real device walks
        // it: direct EGL import, GBM import for one device copy, then CPU
        // mapping.  The imported source is reused for the compose so a
        // candidate never performs more than one import attempt per path.
        let mut ops: Vec<GpuOp> = Vec::new();
        let (path, mut imported) = if self.real.is_none() {
            let hooked = test_source_outcome().unwrap_or(source.outcome);
            ops.push(GpuOp::DirectImport);
            match hooked {
                SourceOutcome::Native => (SourceOutcome::Native, None),
                SourceOutcome::GpuCopy => {
                    ops.push(GpuOp::GbmImport);
                    (SourceOutcome::GpuCopy, None)
                }
                SourceOutcome::CpuReadback => {
                    ops.push(GpuOp::GbmImport);
                    (SourceOutcome::CpuReadback, None)
                }
                SourceOutcome::Unreadable => {
                    ops.push(GpuOp::GbmImport);
                    (SourceOutcome::Unreadable, None)
                }
            }
        } else {
            let source_fourcc = self
                .format_for_depth(source.depth, source.bpp)
                .unwrap_or(fourcc);
            self.import_real_source(source, source_fourcc, &mut ops)
        };
        for op in ops {
            self.record_op(op);
        }
        match path {
            SourceOutcome::Unreadable => {
                self.release_snapshot_bytes(reserved);
                PresentMaterialization::BadMatch
            }
            SourceOutcome::CpuReadback => {
                self.record_op(GpuOp::CpuReadback);
                // The backend readback is initiated as bounded work by the
                // caller; the reservation stays booked until it settles
                // (C-X03-FALLBACK).
                PresentMaterialization::ReadbackPending {
                    cpu_only: true,
                    unproven: None,
                    release_reservation: true,
                }
            }
            SourceOutcome::Native | SourceOutcome::GpuCopy => {
                let mut base_hold = match base_snapshot.as_ref() {
                    Some(snapshot) => {
                        let usable = snapshot.width() == width
                            && snapshot.height() == height
                            && snapshot
                                .allocations
                                .first()
                                .is_some_and(|allocation| allocation.fd.is_some());
                        if !usable {
                            if let Some(source_image) = imported.take() {
                                self.release_imported_source(source_image);
                            }
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BaseReadUnavailable {
                                release_reservation: false,
                            };
                        }
                        let Some(slot) = self.try_acquire_readback_slot() else {
                            if let Some(source_image) = imported.take() {
                                self.release_imported_source(source_image);
                            }
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BaseReadUnavailable {
                                release_reservation: false,
                            };
                        };
                        let allocation = Rc::clone(
                            snapshot
                                .allocations
                                .first()
                                .expect("usable base has an allocation"),
                        );
                        Some((allocation, slot))
                    }
                    None => None,
                };
                let gpu_copy = path == SourceOutcome::GpuCopy;
                let allocated = match self.allocate_kernel_backing(
                    width,
                    height,
                    fourcc,
                    format.modifier,
                    base_pixels,
                ) {
                    Ok(allocated) => allocated,
                    Err(GpuError::BadAlloc) => {
                        self.release_snapshot_bytes(reserved);
                        return PresentMaterialization::BadAlloc;
                    }
                    Err(GpuError::BadValue) => {
                        self.release_snapshot_bytes(reserved);
                        return PresentMaterialization::BadValue;
                    }
                    Err(_) => {
                        self.release_snapshot_bytes(reserved);
                        return PresentMaterialization::BadMatch;
                    }
                };
                let AllocatedBacking {
                    fd,
                    stride,
                    modifier: actual_modifier,
                    len,
                } = allocated;
                // Allocate the real auxiliary scratch target before the atomic
                // budget commit, so the reservation covers the actual objects
                // and their kernel lengths, not an estimate (C-X03-BUDGET).
                let mut scratch_backing = if scratch_bytes > 0 {
                    match self.allocate_scratch_backing(width, height, fourcc, scratch_bytes) {
                        Ok(backing) => Some(backing),
                        Err(GpuError::BadAlloc) => {
                            drop(fd);
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BadAlloc;
                        }
                        Err(_) => {
                            drop(fd);
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BadMatch;
                        }
                    }
                } else {
                    None
                };
                let scratch_len = scratch_backing
                    .as_ref()
                    .map(|backing| backing.len)
                    .unwrap_or(0);
                let Some(total_cost) = len.checked_add(scratch_len) else {
                    drop(fd);
                    if let Some(backing) = scratch_backing.take() {
                        drop(backing.fd);
                    }
                    self.release_snapshot_bytes(reserved);
                    return PresentMaterialization::BadAlloc;
                };
                let reserved = if total_cost > reserved {
                    drop(fd);
                    if let Some(backing) = scratch_backing.take() {
                        drop(backing.fd);
                    }
                    self.release_snapshot_bytes(reserved);
                    return PresentMaterialization::BadAlloc;
                } else if total_cost == reserved {
                    reserved
                } else if self
                    .ledger
                    .borrow_mut()
                    .adjust_snapshot(reserved, total_cost)
                {
                    total_cost
                } else {
                    drop(fd);
                    if let Some(backing) = scratch_backing.take() {
                        drop(backing.fd);
                    }
                    self.release_snapshot_bytes(reserved);
                    return PresentMaterialization::BadAlloc;
                };
                let Some(metadata) = descriptor_metadata(fd.as_raw_fd()) else {
                    drop(fd);
                    if let Some(backing) = scratch_backing.take() {
                        drop(backing.fd);
                    }
                    self.release_snapshot_bytes(reserved);
                    return PresentMaterialization::BadValue;
                };
                let key = (metadata.dev(), metadata.ino());
                // Resolve the scratch object's identity before moving the snapshot
                // descriptor into the commit request.
                let mut scratch_request: Option<((u64, u64), u64, Option<OwnedFd>)> = None;
                let mut scratch_layout: Option<((u64, u64), u64, u32, u64)> = None;
                if let Some(backing) = scratch_backing.take() {
                    let Some(scratch_metadata) = descriptor_metadata(backing.fd.as_raw_fd()) else {
                        drop(fd);
                        drop(backing.fd);
                        self.release_snapshot_bytes(reserved);
                        return PresentMaterialization::BadValue;
                    };
                    let scratch_key = (scratch_metadata.dev(), scratch_metadata.ino());
                    let AllocatedBacking {
                        fd: scratch_fd,
                        len: scratch_len,
                        stride: scratch_stride,
                        modifier: scratch_modifier,
                        ..
                    } = backing;
                    scratch_layout =
                        Some((scratch_key, scratch_len, scratch_stride, scratch_modifier));
                    scratch_request = Some((scratch_key, scratch_len, Some(scratch_fd)));
                }
                let mut requests = vec![(key, len, Some(fd))];
                if let Some(request) = scratch_request {
                    requests.push(request);
                }
                let mut allocations =
                    match GpuLedger::commit_reserved(&self.ledger, reserved, requests) {
                        Ok(allocations) => allocations,
                        Err(GpuError::BadAlloc) => {
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BadAlloc;
                        }
                        Err(_) => {
                            self.release_snapshot_bytes(reserved);
                            return PresentMaterialization::BadMatch;
                        }
                    };
                let Some(allocation) = allocations.first().cloned() else {
                    self.release_snapshot_bytes(reserved);
                    return PresentMaterialization::BadAlloc;
                };
                let aux_allocations: Vec<Rc<GpuAllocation>> = if scratch_bytes > 0 {
                    allocations.drain(1..).collect()
                } else {
                    Vec::new()
                };
                // Stage the base content into the billed scratch allocation
                // that compose/export will actually import (C-X03-BUDGET).
                let mut scratch_image_info: Option<(RawFd, u32, u32, u64)> = None;
                if let (
                    Some((scratch_key, scratch_len, scratch_stride, scratch_modifier)),
                    Some(scratch_allocation),
                ) = (scratch_layout, aux_allocations.first())
                {
                    let Some(scratch_fd) = scratch_allocation.fd.as_ref().map(|fd| fd.as_raw_fd())
                    else {
                        return PresentMaterialization::BadValue;
                    };
                    let staged = if self.real.is_some() {
                        write_fd_linear(
                            scratch_fd,
                            scratch_stride as usize,
                            height as usize,
                            base_pixels,
                        )
                        .is_some()
                    } else {
                        self.write_mock_backing(scratch_fd, base_pixels).is_ok()
                    };
                    if !staged {
                        self.record_op(GpuOp::CpuReadback);
                        return PresentMaterialization::ReadbackPending {
                            cpu_only: false,
                            unproven: None,
                            release_reservation: false,
                        };
                    }
                    self.test_scratch_usage.push((scratch_key, scratch_len));
                    scratch_image_info =
                        Some((scratch_fd, scratch_stride, fourcc, scratch_modifier));
                }
                let Some(raw_fd) = allocation.fd.as_ref().map(|fd| fd.as_raw_fd()) else {
                    return PresentMaterialization::BadValue;
                };
                if self.real.is_some() {
                    let composed = imported.take().and_then(|source_image| {
                        self.real
                            .as_ref()
                            .and_then(|real| real.egl.as_ref())
                            .map(|egl| {
                                egl.compose_snapshot(
                                    width,
                                    height,
                                    fourcc,
                                    format.modifier,
                                    raw_fd,
                                    stride,
                                    scratch_image_info,
                                    overlay,
                                    placements,
                                    source_image,
                                    base_snapshot.as_ref().map(|snapshot| snapshot.as_ref()),
                                )
                            })
                    });
                    match composed {
                        Some(ComposeOutcome::Submitted { ok, fence }) => {
                            let unproven = fence.is_none();
                            let acquire_fd = fence.map(Rc::new);
                            let reader_completion =
                                Self::base_reader_completion(acquire_fd.as_ref(), unproven);
                            self.register_base_reader(base_hold.take(), reader_completion);
                            if ok {
                                self.gpu_copy_count += 1;
                                if gpu_copy {
                                    self.source_copy_count += 1;
                                    self.record_op(GpuOp::GpuCopy);
                                }
                                self.record_op(GpuOp::Compose);
                            }
                            let snapshot = match self.build_snapshot(
                                width,
                                height,
                                depth,
                                bpp,
                                frame_sequence,
                                format,
                                actual_modifier,
                                stride,
                                allocation,
                                aux_allocations,
                                acquire_fd,
                                unproven,
                            ) {
                                Ok(snapshot) => snapshot,
                                Err(GpuError::BadAlloc) => {
                                    return PresentMaterialization::BadAlloc;
                                }
                                Err(_) => return PresentMaterialization::BadMatch,
                            };
                            if !ok {
                                // A blit was already submitted before a later
                                // failure; its completion is unknown, so the
                                // storage and reader stay retained while one
                                // CPU fallback is attempted (C-X03-BUDGET,
                                // C-X03-FALLBACK).
                                self.retain_unsettled_snapshot(Rc::clone(&snapshot), 0);
                                self.record_op(GpuOp::CpuReadback);
                                return PresentMaterialization::ReadbackPending {
                                    cpu_only: false,
                                    unproven: Some(snapshot),
                                    release_reservation: false,
                                };
                            }
                            if unproven {
                                self.retain_unsettled_snapshot(Rc::clone(&snapshot), 0);
                                self.record_op(GpuOp::CpuReadback);
                                return PresentMaterialization::ReadbackPending {
                                    cpu_only: false,
                                    unproven: Some(snapshot),
                                    release_reservation: false,
                                };
                            }
                            return PresentMaterialization::Snapshot(snapshot, None);
                        }
                        Some(ComposeOutcome::BaseImportFailed) => {
                            drop(allocation);
                            drop(aux_allocations);
                            drop(base_hold);
                            self.record_op(GpuOp::CpuReadback);
                            return PresentMaterialization::BaseReadUnavailable {
                                release_reservation: false,
                            };
                        }
                        Some(ComposeOutcome::NotSubmitted) | None => {
                            // Nothing was submitted, so the target is still
                            // unmodified and the allocations can be returned.
                            drop(allocation);
                            drop(aux_allocations);
                            drop(base_hold);
                            self.record_op(GpuOp::CpuReadback);
                            return PresentMaterialization::ReadbackPending {
                                cpu_only: false,
                                unproven: None,
                                release_reservation: false,
                            };
                        }
                    }
                }
                // Mock backend: compose from the scratch allocation that was
                // actually staged and billed above, using the previous
                // snapshot as the authoritative base (C-X03-COMMIT).
                let staged_base = if let Some((scratch_fd, _, _, _)) = scratch_image_info {
                    match read_fd_range(scratch_fd, 0, base_pixels.len()) {
                        Some(bytes) => bytes,
                        None => {
                            drop(allocation);
                            drop(aux_allocations);
                            return PresentMaterialization::BadMatch;
                        }
                    }
                } else {
                    base_pixels.to_vec()
                };
                let authoritative_base = match base_snapshot.as_deref() {
                    Some(snapshot) => {
                        if TEST_FAIL_BASE_IMPORT.with(|cell| cell.get()) {
                            drop(allocation);
                            drop(aux_allocations);
                            drop(base_hold);
                            self.record_op(GpuOp::CpuReadback);
                            return PresentMaterialization::BaseReadUnavailable {
                                release_reservation: false,
                            };
                        }
                        match self.read_snapshot_bytes_pure(snapshot) {
                            Some(bytes) if bytes.len() == staged_base.len() => Some(bytes),
                            _ => {
                                drop(allocation);
                                drop(aux_allocations);
                                drop(base_hold);
                                self.record_op(GpuOp::CpuReadback);
                                return PresentMaterialization::BaseReadUnavailable {
                                    release_reservation: false,
                                };
                            }
                        }
                    }
                    None => None,
                };
                let source_pixels = match self.read_backing_pixels_pure(source) {
                    Some(pixels) => pixels,
                    None => {
                        drop(allocation);
                        drop(aux_allocations);
                        drop(base_hold);
                        return PresentMaterialization::ReadbackPending {
                            cpu_only: false,
                            unproven: None,
                            release_reservation: false,
                        };
                    }
                };
                let base_for_compose = authoritative_base.as_deref().unwrap_or(&staged_base);
                let composed = match Self::compose_pixels(
                    width,
                    height,
                    base_for_compose,
                    &staged_base,
                    overlay,
                    &source_pixels,
                    u32::from(source.width),
                    u32::from(source.height),
                    placements,
                ) {
                    Some(composed) => composed,
                    None => {
                        drop(allocation);
                        drop(aux_allocations);
                        drop(base_hold);
                        return PresentMaterialization::ReadbackPending {
                            cpu_only: false,
                            unproven: None,
                            release_reservation: false,
                        };
                    }
                };
                let partial_fail = TEST_PARTIAL_COMPOSE_FAIL.with(|cell| cell.get());
                if !partial_fail {
                    let written = if premultiply {
                        let mut exported = composed.clone();
                        crate::embed::premultiply_export(&mut exported);
                        self.write_mock_backing(raw_fd, &exported)
                    } else {
                        self.write_mock_backing(raw_fd, &composed)
                    };
                    if written.is_err() {
                        drop(allocation);
                        drop(aux_allocations);
                        drop(base_hold);
                        return PresentMaterialization::ReadbackPending {
                            cpu_only: false,
                            unproven: None,
                            release_reservation: false,
                        };
                    }
                }
                {
                    self.gpu_copy_count += 1;
                    if gpu_copy {
                        self.source_copy_count += 1;
                        self.record_op(GpuOp::GpuCopy);
                    }
                    self.record_op(GpuOp::Compose);
                }
                let fence_export_fail = TEST_FENCE_EXPORT_FAIL.with(|cell| cell.get());
                let block_acquire = TEST_BLOCK_SNAPSHOT_ACQUIRE.with(|cell| cell.get());
                let fence_unproven = fence_export_fail || (partial_fail && !block_acquire);
                let acquire_fd = if fence_unproven {
                    None
                } else {
                    blocked_snapshot_acquire().map(Rc::new)
                };
                let submitted_unsettled_failure = partial_fail || fence_unproven;
                let snapshot = match self.build_snapshot(
                    width,
                    height,
                    depth,
                    bpp,
                    frame_sequence,
                    format,
                    actual_modifier,
                    stride,
                    allocation,
                    aux_allocations,
                    acquire_fd.clone(),
                    fence_unproven,
                ) {
                    Ok(snapshot) => snapshot,
                    Err(GpuError::BadAlloc) => return PresentMaterialization::BadAlloc,
                    Err(_) => return PresentMaterialization::BadMatch,
                };
                let reader_completion =
                    Self::base_reader_completion(acquire_fd.as_ref(), fence_unproven);
                self.register_base_reader(base_hold.take(), reader_completion);
                if submitted_unsettled_failure {
                    // The blit was submitted but completion cannot be proven
                    // (or a later blit failed); retain the snapshot and take
                    // one CPU fallback without publishing it (C-X03-BUDGET).
                    self.retain_unsettled_snapshot(Rc::clone(&snapshot), 0);
                    self.record_op(GpuOp::CpuReadback);
                    return PresentMaterialization::ReadbackPending {
                        cpu_only: false,
                        unproven: Some(snapshot),
                        release_reservation: false,
                    };
                }
                let shadow = if TEST_NO_COMPOSE_SHADOW.with(|cell| cell.get()) {
                    None
                } else {
                    Some(composed)
                };
                PresentMaterialization::Snapshot(snapshot, shadow)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snapshot(
        &mut self,
        width: u32,
        height: u32,
        depth: u8,
        bpp: u8,
        frame_sequence: u64,
        format: GpuFormat,
        actual_modifier: u64,
        stride: u32,
        allocation: Rc<GpuAllocation>,
        aux_allocations: Vec<Rc<GpuAllocation>>,
        acquire_fd: Option<Rc<OwnedFd>>,
        fence_unproven: bool,
    ) -> Result<Rc<GpuSnapshot>, GpuError> {
        let buffer_id = self.next_buffer_id;
        self.next_buffer_id = self
            .next_buffer_id
            .checked_add(1)
            .ok_or(GpuError::BadAlloc)?;
        let (sync_mode, acquire_sync_fd_index) = match &acquire_fd {
            Some(_) => (SYNC_MODE_SYNC_FILE, 1u32),
            None => (SYNC_MODE_IMPLICIT, u32::MAX),
        };
        let reported_modifier = if format.modifier == MODIFIER_INVALID {
            MODIFIER_INVALID
        } else {
            actual_modifier
        };
        let format = GpuFormat {
            modifier: reported_modifier,
            ..format
        };
        Ok(Rc::new(GpuSnapshot {
            buffer_id,
            buffer_generation: 1,
            width,
            height,
            format,
            strides: [stride, 0, 0, 0],
            offsets: [0; 4],
            depth,
            bpp,
            plane_fd_index: [0; 4],
            allocations: vec![allocation],
            aux_allocations,
            render_device_id: self.device_id,
            device_generation: self.device_generation,
            sync_mode,
            acquire_sync_fd_index,
            acquire_sync_value: 0,
            acquire_fd,
            frame_sequence,
            fence_unproven,
        }))
    }

    /// Re-run the real backend chain at commit time, since a source's device
    /// readability can change between import and Present (C-X03-FALLBACK).
    /// The first successful import is returned for direct reuse by compose.
    fn release_imported_source(&self, imported: ImportedSource) {
        if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
            egl.destroy_imported_source(imported);
        }
    }

    fn import_real_source(
        &self,
        source: &GpuPixmapBacking,
        fourcc: u32,
        ops: &mut Vec<GpuOp>,
    ) -> (SourceOutcome, Option<ImportedSource>) {
        let Some(real) = self.real.as_ref() else {
            ops.push(GpuOp::DirectImport);
            ops.push(GpuOp::GbmImport);
            return (SourceOutcome::Unreadable, None);
        };
        let Some(egl) = real.egl.as_ref() else {
            ops.push(GpuOp::DirectImport);
            ops.push(GpuOp::GbmImport);
            return (SourceOutcome::Unreadable, None);
        };
        let raw: Vec<RawFd> = source.plane_fds.iter().map(|fd| fd.as_raw_fd()).collect();
        let width = u32::from(source.width);
        let height = u32::from(source.height);
        let (fail_direct, fail_gbm) = test_fail_gpu_imports();
        ops.push(GpuOp::DirectImport);
        if !fail_direct {
            if let Some(image) = egl.import_image(
                width,
                height,
                fourcc,
                source.modifier,
                raw.len(),
                &raw,
                &source.strides,
                &source.offsets,
            ) {
                return (
                    SourceOutcome::Native,
                    Some(ImportedSource {
                        image,
                        bo: std::ptr::null_mut(),
                        width,
                        height,
                    }),
                );
            }
        }
        ops.push(GpuOp::GbmImport);
        if !fail_gbm {
            if let Some((image, bo)) = egl.import_gbm_image(
                width,
                height,
                fourcc,
                source.modifier,
                raw.len(),
                &raw,
                &source.strides,
                &source.offsets,
            ) {
                return (
                    SourceOutcome::GpuCopy,
                    Some(ImportedSource {
                        image,
                        bo,
                        width,
                        height,
                    }),
                );
            }
        }
        if self.cpu_layout_readable(
            source.plane_fds.len(),
            source.modifier,
            &source.strides,
            &source.offsets,
            source.width,
            source.height,
        ) {
            return (SourceOutcome::CpuReadback, None);
        }
        (SourceOutcome::Unreadable, None)
    }

    /// Compose one full Surface from already-read authoritative base pixels,
    /// software-damaged overlay pixels and immutable source pixels.  Shared by
    /// the mock backend and the bounded Present base fallback (C-X03-COMMIT,
    /// C-X03-FALLBACK).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compose_pixels(
        width: u32,
        height: u32,
        base: &[u8],
        overlay_source: &[u8],
        overlay: &[Damage],
        source_pixels: &[u32],
        source_width: u32,
        source_height: u32,
        placements: &[SnapshotPlacement],
    ) -> Option<Vec<u8>> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if base.len() != expected || overlay_source.len() != expected {
            return None;
        }
        let source_len = (source_width as usize).checked_mul(source_height as usize)?;
        if source_pixels.len() < source_len {
            return None;
        }
        let mut composed = base.to_vec();
        let width_i = width as i32;
        let height_i = height as i32;
        for rect in overlay {
            let x0 = rect.x.clamp(0, width_i);
            let y0 = rect.y.clamp(0, height_i);
            let x1 = rect.x.saturating_add(rect.width as i32).clamp(x0, width_i);
            let y1 = rect
                .y
                .saturating_add(rect.height as i32)
                .clamp(y0, height_i);
            for y in y0..y1 {
                for x in x0..x1 {
                    let offset = (y as usize * width as usize + x as usize) * 4;
                    if offset + 4 <= composed.len() && offset + 4 <= overlay_source.len() {
                        composed[offset..offset + 4]
                            .copy_from_slice(&overlay_source[offset..offset + 4]);
                    }
                }
            }
        }
        for placement in placements {
            let x0 = placement.x.clamp(0, width_i);
            let y0 = placement.y.clamp(0, height_i);
            let x1 = placement
                .x
                .saturating_add(placement.width as i32)
                .clamp(x0, width_i);
            let y1 = placement
                .y
                .saturating_add(placement.height as i32)
                .clamp(y0, height_i);
            for y in y0..y1 {
                for x in x0..x1 {
                    let src_x = placement.source_x + (x - placement.x);
                    let src_y = placement.source_y + (y - placement.y);
                    if src_x < 0
                        || src_y < 0
                        || src_x >= source_width as i32
                        || src_y >= source_height as i32
                    {
                        continue;
                    }
                    let src_index = src_y as usize * source_width as usize + src_x as usize;
                    let Some(pixel) = source_pixels.get(src_index) else {
                        continue;
                    };
                    let offset = (y as usize * width as usize + x as usize) * 4;
                    if offset + 4 <= composed.len() {
                        composed[offset..offset + 4].copy_from_slice(&pixel.to_le_bytes());
                    }
                }
            }
        }
        Some(composed)
    }

    fn read_backing_pixels_pure(&self, backing: &GpuPixmapBacking) -> Option<Vec<u32>> {
        debug_assert!(self.real.is_none());
        if backing.modifier != MODIFIER_LINEAR && backing.modifier != MODIFIER_INVALID {
            return None;
        }
        if backing.plane_count != 1 {
            return None;
        }
        let width = usize::from(backing.width);
        let height = usize::from(backing.height);
        let fd = backing.plane_fds.first()?.as_raw_fd();
        let stride = backing.strides[0] as usize;
        let offset = backing.offsets[0] as usize;
        let bytes = read_fd_range(fd, offset, stride.checked_mul(height)?)?;
        let mut pixels = Vec::with_capacity(width * height);
        for y in 0..height {
            let row = y * stride;
            for x in 0..width {
                let start = row + x * 4;
                let raw = bytes.get(start..start + 4)?;
                let pixel = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                pixels.push(if backing.depth == 24 {
                    pixel & 0x00ff_ffff
                } else {
                    pixel
                });
            }
        }
        Some(pixels)
    }

    /// Materialize an exported software Pixmap synchronously before the
    /// DRI3 reply returns its descriptor.  The pixels were staged in the
    /// billed scratch allocation, which is imported and blitted to the
    /// target; no unbilled GL texture holds the upload (C-X03-BUDGET).
    #[allow(clippy::too_many_arguments)]
    fn materialize_sync(
        &self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        raw: RawFd,
        stride: u32,
        scratch_fd: RawFd,
        scratch_stride: u32,
    ) -> Result<Option<OwnedFd>, GpuError> {
        let real = self.real.as_ref().ok_or(GpuError::BadMatch)?;
        let egl = real.egl.as_ref().ok_or(GpuError::BadMatch)?;
        let destination = egl
            .import_image(
                width,
                height,
                fourcc,
                modifier,
                1,
                &[raw],
                &[stride, 0, 0, 0],
                &[0; 4],
            )
            .ok_or(GpuError::BadMatch)?;
        let source = match egl.import_image(
            width,
            height,
            fourcc,
            MODIFIER_LINEAR,
            1,
            &[scratch_fd],
            &[scratch_stride, 0, 0, 0],
            &[0; 4],
        ) {
            Some(image) => image,
            None => {
                egl.destroy_image(destination);
                return Err(GpuError::BadMatch);
            }
        };
        let copied = egl.copy_image_to_image(width, height, destination, source);
        egl.bind();
        let fence = if copied { egl.finish_fence() } else { None };
        egl.destroy_image(source);
        egl.destroy_image(destination);
        if copied {
            Ok(fence)
        } else {
            Err(GpuError::BadMatch)
        }
    }

    fn record_allocation_entry(&mut self) {
        self.test_allocation_attempts = self.test_allocation_attempts.saturating_add(1);
        let (used, reserved) = {
            let ledger = self.ledger.borrow();
            (ledger.used, ledger.reserved)
        };
        self.test_allocation_trace
            .push((self.test_allocation_attempts, used, reserved));
    }

    fn allocate_kernel_backing(
        &mut self,
        width: u32,
        height: u32,
        fourcc: u32,
        modifier: u64,
        pixels: &[u8],
    ) -> Result<AllocatedBacking, GpuError> {
        self.record_allocation_entry();
        if let Some(real) = &self.real {
            return real.allocate(width, height, fourcc, modifier);
        }
        // Headless/mock backing: an anonymous memfd with the kernel length the
        // budget and the host see.
        let raw = unsafe { memfd_create(c"libxserver-buffer".as_ptr(), MFD_CLOEXEC) };
        if raw < 0 {
            return Err(GpuError::BadAlloc);
        }
        // SAFETY: `raw` is a fresh memfd owned by the resulting descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
        let padding = self.mock_padding();
        let len = (pixels.len() as u64)
            .checked_add(padding)
            .ok_or(GpuError::BadAlloc)?;
        file.set_len(len).map_err(|_| GpuError::BadAlloc)?;
        Ok(AllocatedBacking {
            fd,
            stride: width.checked_mul(4).ok_or(GpuError::BadMatch)?,
            modifier,
            len,
        })
    }

    /// Allocate the real auxiliary scratch target billed as part of the
    /// snapshot/export reservation (C-X03-BUDGET).  The object spans the full
    /// surface so it is the storage actually staged and imported; the mock
    /// backend uses an anonymous memfd whose kernel length is the bill.
    fn allocate_scratch_backing(
        &mut self,
        width: u32,
        height: u32,
        fourcc: u32,
        bytes: u64,
    ) -> Result<AllocatedBacking, GpuError> {
        self.record_allocation_entry();
        if let Some(real) = &self.real {
            return real.allocate(width, height, fourcc, MODIFIER_LINEAR);
        }
        let raw = unsafe { memfd_create(c"libxserver-scratch".as_ptr(), MFD_CLOEXEC) };
        if raw < 0 {
            return Err(GpuError::BadAlloc);
        }
        // SAFETY: `raw` is a fresh memfd owned by the resulting descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
        file.set_len(bytes).map_err(|_| GpuError::BadAlloc)?;
        Ok(AllocatedBacking {
            fd,
            stride: width.checked_mul(4).ok_or(GpuError::BadMatch)?,
            modifier: MODIFIER_LINEAR,
            len: bytes,
        })
    }

    fn write_mock_backing(&self, fd: RawFd, pixels: &[u8]) -> Result<(), GpuError> {
        if self.real.is_some() {
            return Ok(());
        }
        // SAFETY: ManuallyDrop keeps the ledger-owned descriptor open.
        let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
        file.seek(SeekFrom::Start(0))
            .map_err(|_| GpuError::BadAlloc)?;
        file.write_all(pixels).map_err(|_| GpuError::BadAlloc)?;
        Ok(())
    }

    /// Read a snapshot's pixel bytes without billing a CPU fallback; used for
    /// an internal mock base read that is not a source fallback.
    pub(crate) fn read_snapshot_bytes_pure(&self, snapshot: &GpuSnapshot) -> Option<Vec<u8>> {
        debug_assert!(self.real.is_none());
        let allocation = snapshot.allocations.first()?;
        let fd = allocation.fd.as_ref()?.as_raw_fd();
        let width_bytes = snapshot.width as usize * 4;
        let stride = snapshot.strides[0] as usize;
        let height = snapshot.height as usize;
        let layout_ok = snapshot.format.plane_count == 1
            && (snapshot.modifier() == MODIFIER_LINEAR || snapshot.modifier() == MODIFIER_INVALID);
        if layout_ok {
            let required =
                (snapshot.offsets[0] as usize).checked_add(stride.checked_mul(height)?)? as u64;
            if let Some(kernel_len) = descriptor_length(fd) {
                if required <= kernel_len {
                    let mut bytes = read_fd_range(
                        fd,
                        snapshot.offsets[0] as usize,
                        stride.checked_mul(height)?,
                    )?;
                    if snapshot.depth == 24 {
                        for chunk in bytes.chunks_exact_mut(4) {
                            chunk[3] = 0;
                        }
                    }
                    if stride == width_bytes {
                        return Some(bytes);
                    }
                    let mut packed = Vec::with_capacity(width_bytes * height);
                    for row in 0..height {
                        packed.extend_from_slice(&bytes[row * stride..row * stride + width_bytes]);
                    }
                    return Some(packed);
                }
            }
        }
        None
    }

    pub(crate) fn import_syncobj_fd(&self, fd: OwnedFd) -> Result<(u64, u32, OwnedFd), GpuError> {
        if !self.enabled {
            return Err(GpuError::BadMatch);
        }
        if !is_drm_syncobj_fd(fd.as_raw_fd()) && !test_syncobj_fixture_fd(fd.as_raw_fd()) {
            return Err(GpuError::BadValue);
        }
        let dup = dup_cloexec(fd.as_raw_fd()).map_err(|_| GpuError::BadValue)?;
        if test_syncobj_foreign() {
            return Err(GpuError::BadMatch);
        }
        if mock_device_id().is_some() && self.real.is_none() {
            return Ok((self.device_id, 1, dup));
        }
        let Some(real) = &self.real else {
            return Err(GpuError::BadMatch);
        };
        let Some(device_fd) = self.render_fd() else {
            return Err(GpuError::BadMatch);
        };
        let mut handle = 0u32;
        // SAFETY: both descriptors are live and `handle` is writable.
        let rc =
            unsafe { (real.libs.drm_syncobj_fd_to_handle)(device_fd, fd.as_raw_fd(), &mut handle) };
        if rc != 0 {
            // A well-formed syncobj that the authorized device refuses belongs
            // to another device (C-X03-WIRE); anything else is an illegal fd.
            return Err(if is_drm_syncobj_fd(fd.as_raw_fd()) {
                GpuError::BadMatch
            } else {
                GpuError::BadValue
            });
        }
        Ok((self.device_id, handle, dup))
    }

    pub(crate) fn syncobj_query(
        &self,
        device_id: u64,
        handle: u32,
        mock_point: u64,
    ) -> Result<u64, GpuError> {
        if TEST_SYNCOBJ_QUERY_FAIL.with(|cell| cell.get()) {
            return Err(GpuError::BadValue);
        }
        let Some(real) = &self.real else {
            return Ok(mock_point);
        };
        if device_id != self.device_id {
            return Err(GpuError::BadMatch);
        }
        let Some(device_fd) = self.render_fd() else {
            return Err(GpuError::BadMatch);
        };
        let mut point = 0u64;
        // SAFETY: the handle came from the same authorized device.
        let rc = unsafe { (real.libs.drm_syncobj_query)(device_fd, &handle, &mut point, 1) };
        if rc != 0 {
            return Err(GpuError::BadValue);
        }
        Ok(point)
    }

    pub(crate) fn syncobj_signal(
        &self,
        device_id: u64,
        handle: u32,
        point: u64,
        mock_point: u64,
    ) -> Result<(), GpuError> {
        if TEST_SYNCOBJ_SIGNAL_FAIL.with(|cell| cell.get()) {
            return Err(GpuError::BadValue);
        }
        let Some(real) = &self.real else {
            debug_assert!(point >= mock_point);
            TEST_SYNCOBJ_SIGNAL_CALLS.with(|cell| cell.set(cell.get().saturating_add(1)));
            return Ok(());
        };
        if device_id != self.device_id {
            return Err(GpuError::BadMatch);
        }
        let Some(device_fd) = self.render_fd() else {
            return Err(GpuError::BadMatch);
        };
        // SAFETY: the handle came from the same authorized device.
        let rc = unsafe { (real.libs.drm_syncobj_timeline_signal)(device_fd, &handle, &point, 1) };
        if rc != 0 {
            return Err(GpuError::BadValue);
        }
        TEST_SYNCOBJ_SIGNAL_CALLS.with(|cell| cell.set(cell.get().saturating_add(1)));
        Ok(())
    }

    pub(crate) fn reap_pending_releases(&mut self) {
        let mut remaining = Vec::new();
        for mut release in self.pending_releases.drain(..) {
            let ready = match test_release_fence_entry(release.fd.as_raw_fd()) {
                Some(Some(ready)) => ready,
                Some(None) => false,
                // A real return is only settled when the kernel sync_file
                // itself reports signalled; an unknown result stays charged.
                None => sync_file_ready(release.fd.as_raw_fd()).unwrap_or(false),
            };
            if ready {
                // The release fence settles the ticket, but an acquire fence
                // that has not signalled keeps the snapshot charged until it
                // does (C-X03-BUDGET).
                if let Some(snapshot) = release.snapshot.take() {
                    if !snapshot.acquire_ready()
                        && !self
                            .cancelled_readbacks
                            .iter()
                            .any(|entry| Rc::ptr_eq(&entry.snapshot, &snapshot))
                    {
                        self.cancelled_readbacks
                            .push(CancelledReadback { snapshot });
                    }
                }
                drop(release);
            } else {
                remaining.push(release);
            }
        }
        self.pending_releases = remaining;
    }

    /// Share the submission's completion proof between the snapshot and the
    /// reader of the allocation it read.  A dup failure must not discard a
    /// fence the snapshot already holds (C-X03-BUDGET).
    fn base_reader_completion(
        acquire_fd: Option<&Rc<OwnedFd>>,
        unproven: bool,
    ) -> BaseReaderCompletion {
        if unproven {
            return BaseReaderCompletion::Unproven;
        }
        let Some(shared) = acquire_fd else {
            return BaseReaderCompletion::Proven;
        };
        let fail_dup = TEST_BASE_READER_DUP_FAIL.with(|cell| cell.get());
        let dup = if fail_dup {
            None
        } else {
            dup_cloexec(shared.as_raw_fd()).ok()
        };
        match dup {
            Some(fd) => BaseReaderCompletion::Pending(Rc::new(fd)),
            None => BaseReaderCompletion::Pending(Rc::clone(shared)),
        }
    }

    fn register_base_reader(
        &mut self,
        hold: Option<(Rc<GpuAllocation>, ReadbackSlotGuard)>,
        completion: BaseReaderCompletion,
    ) {
        let Some((allocation, slot)) = hold else {
            return;
        };
        match completion {
            BaseReaderCompletion::Proven => drop((allocation, slot)),
            BaseReaderCompletion::Pending(fence) => {
                self.base_readers.push(BaseReader {
                    allocation,
                    fence: Some(fence),
                    slot: Some(slot),
                });
            }
            BaseReaderCompletion::Unproven => {
                self.base_readers.push(BaseReader {
                    allocation,
                    fence: None,
                    slot: Some(slot),
                });
            }
        }
    }

    pub(crate) fn reap_base_readers(&mut self) {
        self.base_readers.retain(|reader| match &reader.fence {
            Some(fence) => !completion_fence_ready(fence.as_raw_fd()),
            None => true,
        });
    }

    pub(crate) fn base_readers_outstanding(&self) -> usize {
        self.base_readers.len()
    }

    pub(crate) fn base_reader_fences(&self) -> Vec<RawFd> {
        self.base_readers
            .iter()
            .filter_map(|reader| reader.fence.as_ref().map(|fence| fence.as_raw_fd()))
            .collect()
    }

    pub(crate) fn pending_release_fds(&self) -> Vec<RawFd> {
        self.pending_releases
            .iter()
            .filter(|release| test_release_fence_entry(release.fd.as_raw_fd()).is_none())
            .map(|release| release.fd.as_raw_fd())
            .collect()
    }

    pub(crate) fn next_fallback_delay(&self, now_ns: u64) -> Option<Duration> {
        let mut min: Option<u64> = None;
        for job in self
            .fallback_jobs
            .values()
            .filter(|job| matches!(job.state, FallbackState::Reading | FallbackState::Pending))
        {
            let remaining = job
                .registered_ns
                .saturating_add(crate::sync::WAIT_DEADLINE_NS)
                .saturating_sub(now_ns);
            min = Some(min.map_or(remaining, |current| current.min(remaining)));
        }
        for job in self
            .source_readbacks
            .values()
            .filter(|job| matches!(job.state, SourceReadbackState::Initiated))
        {
            let remaining = job
                .initiated_ns
                .saturating_add(crate::sync::WAIT_DEADLINE_NS)
                .saturating_sub(now_ns);
            min = Some(min.map_or(remaining, |current| current.min(remaining)));
        }
        min.map(Duration::from_nanos)
    }

    fn submit_queued_pbo(&mut self, queued: &QueuedReadback, hold: ReadbackHold) -> PboAttempt {
        let Some(guard) = self.try_acquire_readback_slot() else {
            return PboAttempt::NoSlot;
        };
        let outcome = match queued {
            QueuedReadback::PboSnapshot(snapshot) => self.submit_snapshot_pbo_readback(snapshot),
            QueuedReadback::PboBacking(backing) => self.submit_backing_pbo_readback(backing),
            QueuedReadback::Cpu(_, _) => PboSubmitOutcome::PreSubmitFailure,
        };
        match outcome {
            PboSubmitOutcome::Submitted(mut pbo) => {
                pbo.hold = hold;
                pbo._slot_guard = Some(guard);
                self.test_readback_submissions = self.test_readback_submissions.saturating_add(1);
                PboAttempt::Submitted(pbo)
            }
            PboSubmitOutcome::SubmittedUnproven { pbo, len, depth } => {
                self.test_readback_submissions = self.test_readback_submissions.saturating_add(1);
                PboAttempt::Unproven(EglPboReadback {
                    pbo,
                    len,
                    depth,
                    fence: None,
                    hold,
                    software_reservation: 0,
                    _slot_guard: Some(guard),
                })
            }
            PboSubmitOutcome::PreSubmitFailure => {
                drop(guard);
                PboAttempt::Failed
            }
        }
    }

    fn try_fallback_cpu(&mut self, token: u64, facts: ReadbackFacts, hold: ReadbackHold) {
        match self.start_readback(facts, hold) {
            CpuStart::NoSlot(facts, hold) => {
                if let Some(job) = self.fallback_jobs.get_mut(&token) {
                    job.state = FallbackState::Pending;
                    job.queued = Some(QueuedReadback::Cpu(facts, hold));
                }
            }
            CpuStart::Failed => {
                if let Some(job) = self.fallback_jobs.get_mut(&token) {
                    job.state = FallbackState::Invalid;
                }
            }
            CpuStart::Started(started) => {
                if let Some(job) = self.fallback_jobs.get_mut(&token) {
                    job.state = FallbackState::Pending;
                    job.completion = started.completion;
                    job.signal = started.signal;
                    job.cancel = started.cancel;
                    job.hold = started.hold;
                }
            }
        }
    }

    fn try_source_cpu(&mut self, id: u64, facts: ReadbackFacts, hold: ReadbackHold) {
        match self.start_readback(facts, hold) {
            CpuStart::NoSlot(facts, hold) => {
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.queued = Some(QueuedReadback::Cpu(facts, hold));
                }
            }
            CpuStart::Failed => {
                self.finish_source_job(id, SourceReadbackState::Ready(None));
            }
            CpuStart::Started(started) => {
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.completion = started.completion;
                    job.signal = started.signal;
                    job.cancel = started.cancel;
                    job.hold = started.hold;
                }
            }
        }
    }

    /// Terminate a fallback job's external result while keeping its read
    /// allocation and slot until the actual readback settles.
    fn terminate_fallback(&mut self, token: u64) {
        let (pbo, worker) = {
            let Some(job) = self.fallback_jobs.get_mut(&token) else {
                return;
            };
            if matches!(job.state, FallbackState::Invalid | FallbackState::Stale) {
                return;
            }
            job.state = FallbackState::Invalid;
            job.queued = None;
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            let pbo = job.pbo.take();
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            let worker = completion.and_then(|completion| {
                if completion.is_ready() {
                    None
                } else {
                    Some(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: 0,
                    })
                }
            });
            (pbo, worker)
        };
        if let Some(pbo) = pbo {
            self.retire_pbo_readback(pbo);
        }
        if let Some(worker) = worker {
            self.retired_worker_readbacks.push(worker);
        }
    }

    /// Terminate a source readback while keeping the read allocation until
    /// the submitted readback actually settles (C-X03-BUDGET).
    fn finish_source_job(&mut self, id: u64, state: SourceReadbackState) {
        if matches!(state, SourceReadbackState::TimedOut) {
            // The external result is over, but a submitted PBO or an
            // unobserved worker still reads the source.  Keep it attached to
            // the job so `source_readback_reader_settled` waits for its real
            // proof instead of releasing the source identity early.
            if let Some(job) = self.source_readbacks.get_mut(&id) {
                job.state = state;
                job.queued = None;
                cancel_worker_handle(&mut job.cancel, &self.readback_gate);
                if job
                    .completion
                    .as_ref()
                    .is_some_and(|completion| completion.is_ready())
                {
                    job.completion = None;
                    job.signal = None;
                    job.hold = ReadbackHold::default();
                }
                if job.pbo.is_none() && job.completion.is_none() {
                    job.software_reservation = 0;
                }
            }
            return;
        }
        let (pbo, worker) = {
            let Some(job) = self.source_readbacks.get_mut(&id) else {
                return;
            };
            job.state = state;
            job.queued = None;
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            let reservation = std::mem::take(&mut job.software_reservation);
            let pbo = job.pbo.take().map(|mut pbo| {
                pbo.software_reservation = reservation;
                pbo
            });
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            let worker = completion.and_then(|completion| {
                if completion.is_ready() {
                    None
                } else {
                    Some(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: reservation,
                    })
                }
            });
            (pbo, worker)
        };
        if let Some(pbo) = pbo {
            self.retire_pbo_readback(pbo);
        }
        if let Some(worker) = worker {
            self.retired_worker_readbacks.push(worker);
        }
    }

    fn advance_one_fallback(&mut self, token: u64, now_ns: u64) {
        let Some(job) = self.fallback_jobs.get(&token) else {
            return;
        };
        let registered_ns = job.registered_ns;
        let deadline_ns = registered_ns.saturating_add(crate::sync::WAIT_DEADLINE_NS);
        let expired = now_ns >= deadline_ns;
        match job.state {
            FallbackState::Reading => {
                let acquire_ready = job
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.acquire_ready());
                if !acquire_ready || expired {
                    if expired {
                        self.terminate_fallback(token);
                    }
                    return;
                }
                let snapshot = job.snapshot.clone();
                let Some(snapshot) = snapshot else {
                    self.terminate_fallback(token);
                    return;
                };
                if self.real.is_some() {
                    let hold = ReadbackHold::for_snapshot(&snapshot);
                    match self
                        .submit_queued_pbo(&QueuedReadback::PboSnapshot(Rc::clone(&snapshot)), hold)
                    {
                        PboAttempt::NoSlot => {
                            if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                job.state = FallbackState::Pending;
                                job.queued = Some(QueuedReadback::PboSnapshot(snapshot));
                            }
                        }
                        PboAttempt::Failed => {
                            if let Some(facts) = self.snapshot_read_facts(&snapshot) {
                                self.try_fallback_cpu(
                                    token,
                                    facts,
                                    ReadbackHold::for_snapshot(&snapshot),
                                );
                            } else if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                job.state = FallbackState::Invalid;
                            }
                        }
                        PboAttempt::Submitted(pbo) | PboAttempt::Unproven(pbo) => {
                            if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                job.state = FallbackState::Pending;
                                job.pbo = Some(pbo);
                            }
                        }
                    }
                } else {
                    match self.snapshot_read_facts(&snapshot) {
                        Some(facts) => self.try_fallback_cpu(
                            token,
                            facts,
                            ReadbackHold::for_snapshot(&snapshot),
                        ),
                        None => {
                            if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                job.state = FallbackState::Invalid;
                            }
                        }
                    }
                }
            }
            FallbackState::Pending => {
                // Submit queued readback work once a slot is available.
                let queued = self
                    .fallback_jobs
                    .get_mut(&token)
                    .and_then(|job| job.queued.take());
                if let Some(queued) = queued {
                    if expired {
                        self.terminate_fallback(token);
                        return;
                    }
                    match queued {
                        QueuedReadback::Cpu(facts, hold) => {
                            self.try_fallback_cpu(token, facts, hold)
                        }
                        QueuedReadback::PboSnapshot(snapshot) => {
                            let hold = ReadbackHold::for_snapshot(&snapshot);
                            match self.submit_queued_pbo(
                                &QueuedReadback::PboSnapshot(Rc::clone(&snapshot)),
                                hold,
                            ) {
                                PboAttempt::NoSlot => {
                                    if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                        job.queued = Some(QueuedReadback::PboSnapshot(snapshot));
                                    }
                                }
                                PboAttempt::Failed => {
                                    if let Some(facts) = self.snapshot_read_facts(&snapshot) {
                                        self.try_fallback_cpu(
                                            token,
                                            facts,
                                            ReadbackHold::for_snapshot(&snapshot),
                                        );
                                    } else if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                        job.state = FallbackState::Invalid;
                                    }
                                }
                                PboAttempt::Submitted(pbo) | PboAttempt::Unproven(pbo) => {
                                    if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                        job.pbo = Some(pbo);
                                    }
                                }
                            }
                        }
                        QueuedReadback::PboBacking(_) => {}
                    }
                    return;
                }
                // Poll an in-flight real PBO readback.
                let pbo_fence = self.fallback_jobs.get(&token).and_then(|job| {
                    job.pbo.as_ref().map(|pbo| {
                        pbo.fence.as_ref().map(|fence| {
                            !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                                && sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                        })
                    })
                });
                if let Some(fence) = pbo_fence {
                    match fence {
                        Some(true) => {
                            if expired {
                                self.terminate_fallback(token);
                                return;
                            }
                            let pbo = self
                                .fallback_jobs
                                .get_mut(&token)
                                .and_then(|job| job.pbo.take());
                            let result = pbo.and_then(|pbo| self.complete_pbo_readback(pbo));
                            self.cpu_readback_count = self.cpu_readback_count.saturating_add(1);
                            if let Some(job) = self.fallback_jobs.get_mut(&token) {
                                job.state = match result {
                                    Some(bytes) => FallbackState::Ready(bytes),
                                    None => FallbackState::Invalid,
                                };
                                job.queued = None;
                            }
                        }
                        Some(false) => {
                            if expired {
                                self.terminate_fallback(token);
                            }
                        }
                        // Unproven completion: only a device proof may settle it.
                        None => {
                            if expired {
                                self.terminate_fallback(token);
                            }
                        }
                    }
                    return;
                }
                // Poll an in-flight bounded CPU worker.
                let completion = self
                    .fallback_jobs
                    .get(&token)
                    .and_then(|job| job.completion.clone());
                if let Some(completion) = completion {
                    if let Some((bytes, completed_ns)) = completion.take() {
                        let timely = completed_ns < deadline_ns;
                        self.cpu_readback_count = self.cpu_readback_count.saturating_add(1);
                        if let Some(job) = self.fallback_jobs.get_mut(&token) {
                            job.state = if timely {
                                match bytes {
                                    Some(bytes) => FallbackState::Ready(bytes),
                                    None => FallbackState::Invalid,
                                }
                            } else {
                                FallbackState::Invalid
                            };
                            job.completion = None;
                            job.signal = None;
                            job.cancel = None;
                            job.queued = None;
                            job.hold = ReadbackHold::default();
                        }
                        return;
                    }
                }
                if expired {
                    self.terminate_fallback(token);
                }
            }
            _ => {}
        }
    }

    /// Advance registered on-demand readbacks: finish a ready snapshot or
    /// cache the 30-second invalid terminal (C-X03-FALLBACK).
    pub(crate) fn advance_fallbacks(&mut self, now_ns: u64) {
        self.sync_readback_gate();
        // A returned token, replacement or timeout cancels only the external
        // result; an unsettled GPU write keeps its storage charged until the
        // real acquire fence signals (C-X03-BUDGET, C-X03-FALLBACK).
        self.cancelled_readbacks
            .retain(|entry| !entry.snapshot.acquire_ready());
        self.reap_base_readers();
        self.reap_cancelled_pbo_readbacks();
        self.reap_retired_worker_readbacks();
        let tokens: Vec<u64> = self
            .fallback_jobs
            .iter()
            .filter(|(_, job)| matches!(job.state, FallbackState::Reading | FallbackState::Pending))
            .map(|(token, _)| *token)
            .collect();
        for token in tokens {
            self.advance_one_fallback(token, now_ns);
        }
        // Terminal fallbacks no longer need to read, but an acquire fence that
        // has not signalled keeps their snapshot charged (C-X03-BUDGET).
        let mut terminal = Vec::new();
        let mut retire_pbos = Vec::new();
        let mut retired_workers = Vec::new();
        for job in self.fallback_jobs.values_mut() {
            if !matches!(job.state, FallbackState::Invalid | FallbackState::Stale) {
                continue;
            }
            job.queued = None;
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            if let Some(pbo) = job.pbo.take() {
                retire_pbos.push(pbo);
            }
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            if let Some(completion) = completion {
                if !completion.is_ready() {
                    retired_workers.push(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: 0,
                    });
                }
            }
            if let Some(snapshot) = job.snapshot.take() {
                if !snapshot.acquire_ready()
                    && !self
                        .cancelled_readbacks
                        .iter()
                        .any(|entry| Rc::ptr_eq(&entry.snapshot, &snapshot))
                {
                    terminal.push(CancelledReadback { snapshot });
                }
            }
        }
        self.cancelled_readbacks.extend(terminal);
        for pbo in retire_pbos {
            self.retire_pbo_readback(pbo);
        }
        self.retired_worker_readbacks.extend(retired_workers);
    }

    fn advance_one_source(&mut self, id: u64, now_ns: u64) {
        let Some(job) = self.source_readbacks.get(&id) else {
            return;
        };
        let initiated_ns = job.initiated_ns;
        let deadline_ns = initiated_ns.saturating_add(crate::sync::WAIT_DEADLINE_NS);
        let expired = now_ns >= deadline_ns;
        match job.state {
            SourceReadbackState::SubmittedUnproven => {
                if TEST_UNPROVEN_PROOF.with(|cell| cell.get()) {
                    let pbo = self.source_readbacks.get_mut(&id).and_then(|job| {
                        job.state = SourceReadbackState::Ready(None);
                        job.unproven_reader = false;
                        job.software_reservation = 0;
                        job.pbo.take()
                    });
                    if let Some(pbo) = pbo {
                        self.delete_unproven_pbo(pbo);
                    }
                }
                return;
            }
            SourceReadbackState::Ready(_) => return,
            SourceReadbackState::TimedOut => {
                let blocked_source = self.source_readbacks.get(&id).is_some_and(|job| {
                    job.source && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get())
                });
                if TEST_UNPROVEN_PROOF.with(|cell| cell.get()) {
                    let unproven_pbo = self.source_readbacks.get_mut(&id).and_then(|job| {
                        let pbo = job.pbo.take()?;
                        pbo.fence.is_none().then_some(pbo)
                    });
                    if let Some(pbo) = unproven_pbo {
                        self.delete_unproven_pbo(pbo);
                    }
                }
                let pbo_ready = self.source_readbacks.get(&id).and_then(|job| {
                    job.pbo.as_ref().map(|pbo| {
                        !blocked_source
                            && !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                            && pbo.fence.as_ref().is_some_and(|fence| {
                                sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                            })
                    })
                });
                if pbo_ready == Some(true) {
                    if let Some(pbo) = self
                        .source_readbacks
                        .get_mut(&id)
                        .and_then(|job| job.pbo.take())
                    {
                        if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
                            egl.delete_pbo(pbo.pbo);
                        }
                    }
                }
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    if job.pbo.is_none()
                        && job
                            .completion
                            .as_ref()
                            .is_some_and(|completion| completion.is_ready())
                    {
                        job.completion = None;
                        job.signal = None;
                        job.hold = ReadbackHold::default();
                    }
                    if job.pbo.is_none() && job.completion.is_none() {
                        job.software_reservation = 0;
                    }
                }
                return;
            }
            SourceReadbackState::Initiated => {}
        }
        // Submit queued work once an in-flight slot is available.
        let queued = self
            .source_readbacks
            .get_mut(&id)
            .and_then(|job| job.queued.take());
        if let Some(queued) = queued {
            if expired {
                self.finish_source_job(id, SourceReadbackState::TimedOut);
                return;
            }
            match queued {
                QueuedReadback::Cpu(facts, hold) => self.try_source_cpu(id, facts, hold),
                QueuedReadback::PboSnapshot(snapshot) => {
                    let hold = ReadbackHold::for_snapshot(&snapshot);
                    match self
                        .submit_queued_pbo(&QueuedReadback::PboSnapshot(Rc::clone(&snapshot)), hold)
                    {
                        PboAttempt::NoSlot => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.queued = Some(QueuedReadback::PboSnapshot(snapshot));
                            }
                        }
                        PboAttempt::Failed => {
                            if let Some(facts) = self.snapshot_read_facts(&snapshot) {
                                self.try_source_cpu(
                                    id,
                                    facts,
                                    ReadbackHold::for_snapshot(&snapshot),
                                );
                            } else {
                                self.finish_source_job(id, SourceReadbackState::Ready(None));
                            }
                        }
                        PboAttempt::Submitted(pbo) => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.pbo = Some(pbo);
                            }
                        }
                        PboAttempt::Unproven(pbo) => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.pbo = Some(pbo);
                                job.state = SourceReadbackState::SubmittedUnproven;
                                job.unproven_reader = true;
                            }
                        }
                    }
                }
                QueuedReadback::PboBacking(backing) => {
                    let hold = ReadbackHold::for_backing(&backing);
                    match self.submit_queued_pbo(&QueuedReadback::PboBacking(backing.clone()), hold)
                    {
                        PboAttempt::NoSlot => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.queued = Some(QueuedReadback::PboBacking(backing));
                            }
                        }
                        PboAttempt::Failed => {
                            if let Some(facts) = self.backing_read_facts(&backing) {
                                self.try_source_cpu(id, facts, ReadbackHold::for_backing(&backing));
                            } else {
                                self.finish_source_job(id, SourceReadbackState::Ready(None));
                            }
                        }
                        PboAttempt::Submitted(pbo) => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.pbo = Some(pbo);
                            }
                        }
                        PboAttempt::Unproven(pbo) => {
                            if let Some(job) = self.source_readbacks.get_mut(&id) {
                                job.pbo = Some(pbo);
                                job.state = SourceReadbackState::SubmittedUnproven;
                                job.unproven_reader = true;
                            }
                        }
                    }
                }
            }
            return;
        }
        // Poll an in-flight real PBO readback.
        let pbo_fence = self.source_readbacks.get(&id).and_then(|job| {
            if job.source && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get()) {
                return None;
            }
            job.pbo.as_ref().map(|pbo| {
                pbo.fence.as_ref().map(|fence| {
                    !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                        && sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                })
            })
        });
        if let Some(fence) = pbo_fence {
            match fence {
                Some(true) => {
                    if expired {
                        self.finish_source_job(id, SourceReadbackState::TimedOut);
                        return;
                    }
                    let pbo = self
                        .source_readbacks
                        .get_mut(&id)
                        .and_then(|job| job.pbo.take());
                    let bytes = pbo.and_then(|pbo| self.complete_pbo_readback(pbo));
                    let count = self
                        .source_readbacks
                        .get(&id)
                        .is_some_and(|job| job.count_readback);
                    if count {
                        self.cpu_readback_count = self.cpu_readback_count.saturating_add(1);
                    }
                    if let Some(job) = self.source_readbacks.get_mut(&id) {
                        job.state = match bytes.as_deref().and_then(bytes_to_pixels) {
                            Some(pixels) => SourceReadbackState::Ready(Some(pixels)),
                            None => SourceReadbackState::Ready(None),
                        };
                        job.queued = None;
                        job.software_reservation = 0;
                    }
                }
                Some(false) => {
                    if expired {
                        self.finish_source_job(id, SourceReadbackState::TimedOut);
                    }
                }
                None => {
                    // Unproven completion: wait for a device proof instead of
                    // timing the reader out (C-X03-BUDGET).
                    let state = self.source_readbacks.get_mut(&id).and_then(|job| {
                        let mut pbo = job.pbo.take()?;
                        pbo.software_reservation = std::mem::take(&mut job.software_reservation);
                        job.state = SourceReadbackState::SubmittedUnproven;
                        job.unproven_reader = true;
                        Some(pbo)
                    });
                    if let Some(pbo) = state {
                        self.retire_unproven_pbo(pbo);
                    }
                }
            }
            return;
        }
        let completion = self
            .source_readbacks
            .get(&id)
            .and_then(|job| job.completion.clone());
        if let Some(completion) = completion {
            if let Some((bytes, completed_ns)) = completion.take() {
                let count = self
                    .source_readbacks
                    .get(&id)
                    .is_some_and(|job| job.count_readback);
                if count {
                    self.cpu_readback_count = self.cpu_readback_count.saturating_add(1);
                }
                let timely = completed_ns < deadline_ns;
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.state = if timely {
                        match bytes.as_deref().and_then(bytes_to_pixels) {
                            Some(pixels) => SourceReadbackState::Ready(Some(pixels)),
                            None => SourceReadbackState::Ready(None),
                        }
                    } else {
                        SourceReadbackState::TimedOut
                    };
                    job.completion = None;
                    job.signal = None;
                    job.cancel = None;
                    job.queued = None;
                    job.hold = ReadbackHold::default();
                    job.software_reservation = 0;
                }
                return;
            }
        }
        if expired {
            self.finish_source_job(id, SourceReadbackState::TimedOut);
        }
    }

    /// Advance source readbacks initiated for a Present fallback or a
    /// no-visible-write shadow copy (C-X03-FALLBACK).
    pub(crate) fn advance_source_readbacks(&mut self, now_ns: u64) {
        self.sync_readback_gate();
        self.reap_cancelled_pbo_readbacks();
        self.reap_retired_worker_readbacks();
        let ids: Vec<u64> = self.source_readbacks.keys().copied().collect();
        for id in ids {
            self.advance_one_source(id, now_ns);
        }
    }

    /// Begin one bounded backend source readback and return its job id.
    pub(crate) fn initiate_source_readback(
        &mut self,
        backing: &GpuPixmapBacking,
        now_ns: u64,
        count_readback: bool,
    ) -> u64 {
        if self.real.is_some() {
            let id = self.insert_source_readback(
                Some(QueuedReadback::PboBacking(backing.clone())),
                now_ns,
                count_readback,
            );
            self.advance_one_source(id, now_ns);
            return id;
        }
        match self.backing_read_facts(backing) {
            Some(facts) => {
                let id = self.insert_source_readback(
                    Some(QueuedReadback::Cpu(
                        facts,
                        ReadbackHold::for_backing(backing),
                    )),
                    now_ns,
                    count_readback,
                );
                self.advance_one_source(id, now_ns);
                id
            }
            None => {
                let id = self.insert_source_readback(None, now_ns, count_readback);
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.state = SourceReadbackState::Ready(None);
                }
                id
            }
        }
    }

    /// Begin a bounded CPU readback for a verified linear source even on a
    /// real device whose EGL/GBM imports failed (C-X03-FALLBACK).
    pub(crate) fn initiate_source_cpu_readback(
        &mut self,
        backing: &GpuPixmapBacking,
        now_ns: u64,
        count_readback: bool,
    ) -> u64 {
        match self.backing_read_facts(backing) {
            Some(facts) => {
                let id = self.insert_source_readback(
                    Some(QueuedReadback::Cpu(
                        facts,
                        ReadbackHold::for_backing(backing),
                    )),
                    now_ns,
                    count_readback,
                );
                self.advance_one_source(id, now_ns);
                id
            }
            None => {
                let id = self.insert_source_readback(None, now_ns, count_readback);
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.state = SourceReadbackState::Ready(None);
                }
                id
            }
        }
    }

    /// Begin one bounded CPU readback of an immutable snapshot (used to
    /// rebuild mixed software/GPU frame content without blocking dispatch).
    pub(crate) fn initiate_snapshot_readback(
        &mut self,
        snapshot: &Rc<GpuSnapshot>,
        now_ns: u64,
    ) -> u64 {
        if self.real.is_some() {
            let id = self.insert_source_readback(
                Some(QueuedReadback::PboSnapshot(Rc::clone(snapshot))),
                now_ns,
                false,
            );
            self.advance_one_source(id, now_ns);
            return id;
        }
        match self.snapshot_read_facts(snapshot) {
            Some(facts) => {
                let id = self.insert_source_readback(
                    Some(QueuedReadback::Cpu(
                        facts,
                        ReadbackHold::for_snapshot(snapshot),
                    )),
                    now_ns,
                    false,
                );
                self.advance_one_source(id, now_ns);
                id
            }
            None => {
                let id = self.insert_source_readback(None, now_ns, false);
                if let Some(job) = self.source_readbacks.get_mut(&id) {
                    job.state = SourceReadbackState::Ready(None);
                }
                id
            }
        }
    }

    fn insert_source_readback(
        &mut self,
        queued: Option<QueuedReadback>,
        now_ns: u64,
        count_readback: bool,
    ) -> u64 {
        let source = match &queued {
            Some(QueuedReadback::PboBacking(_)) => true,
            Some(QueuedReadback::Cpu(_, hold)) => hold.snapshot.is_none(),
            Some(QueuedReadback::PboSnapshot(_)) | None => false,
        };
        let id = self.next_readback_id;
        self.next_readback_id = self.next_readback_id.saturating_add(1);
        self.source_readbacks.insert(
            id,
            SourceReadbackJob {
                count_readback,
                source,
                initiated_ns: now_ns,
                state: SourceReadbackState::Initiated,
                unproven_reader: false,
                software_reservation: 0,
                completion: None,
                signal: None,
                cancel: None,
                hold: ReadbackHold::default(),
                pbo: None,
                queued,
            },
        );
        id
    }

    /// Poll one source readback's current state.
    pub(crate) fn poll_source_readback(&mut self, id: u64) -> SourceReadbackState {
        self.sync_readback_gate();
        match self.source_readbacks.get(&id) {
            Some(job) => match &job.state {
                SourceReadbackState::Initiated => SourceReadbackState::Initiated,
                SourceReadbackState::Ready(pixels) => SourceReadbackState::Ready(pixels.clone()),
                SourceReadbackState::TimedOut => SourceReadbackState::TimedOut,
                SourceReadbackState::SubmittedUnproven => SourceReadbackState::SubmittedUnproven,
            },
            None => SourceReadbackState::Ready(None),
        }
    }

    /// Whether a source readback job's reader has settled (or is gone).
    pub(crate) fn source_readback_reader_settled(&self, id: u64) -> bool {
        self.source_readbacks
            .get(&id)
            .is_none_or(|job| match job.state {
                SourceReadbackState::Ready(_) => true,
                SourceReadbackState::TimedOut => {
                    job.pbo.is_none() && job.completion.is_none() && job.queued.is_none()
                }
                _ => false,
            })
    }

    /// Unsettled source-readback readers (including timed-out work whose PBO
    /// or worker is still in flight) that keep the instance busy on destroy.
    pub(crate) fn source_readback_readers_pending(&self) -> usize {
        self.source_readbacks
            .values()
            .filter(|job| match job.state {
                SourceReadbackState::Initiated | SourceReadbackState::TimedOut => {
                    job.pbo.is_some() || job.completion.is_some()
                }
                SourceReadbackState::SubmittedUnproven => true,
                SourceReadbackState::Ready(_) => false,
            })
            .count()
    }

    /// Whether a source readback job was submitted without a completion fence.
    pub(crate) fn source_readback_unproven(&self, id: u64) -> bool {
        self.source_readbacks
            .get(&id)
            .is_some_and(|job| job.unproven_reader)
    }

    pub(crate) fn source_readbacks_queued(&self) -> usize {
        self.source_readbacks
            .values()
            .filter(|job| job.queued.is_some())
            .count()
    }

    /// Test harness hook: live source readbacks, cancelled PBOs awaiting a
    /// native fence, unproven PBOs, and unsettled retired workers.
    pub(crate) fn test_readback_holds(&self) -> (usize, usize, usize, usize) {
        (
            self.source_readbacks
                .values()
                .filter(|job| !matches!(job.state, SourceReadbackState::Ready(_)))
                .count(),
            self.cancelled_pbo_readbacks.len(),
            self.unproven_pbo_readbacks.len(),
            self.retired_worker_readbacks
                .iter()
                .filter(|worker| !worker.completion.is_ready())
                .count(),
        )
    }

    /// Bind one caller-owned software reservation to a submitted readback so
    /// its refund waits for the real completion hold (C-X03-BUDGET).
    pub(crate) fn attach_software_reservation(&mut self, id: u64, reservation: u64) {
        if let Some(job) = self.source_readbacks.get_mut(&id) {
            job.software_reservation = reservation;
        }
    }

    /// Whether any in-flight job or retired PBO/worker still pins this
    /// software reservation.
    pub(crate) fn software_reservation_pending(&self, reservation: u64) -> bool {
        reservation != 0
            && (TEST_EXTRA_RESERVATION_HOLD.with(|cell| cell.get()) == reservation
                || self
                    .source_readbacks
                    .values()
                    .any(|job| job.software_reservation == reservation)
                || self
                    .cancelled_pbo_readbacks
                    .iter()
                    .any(|pbo| pbo.software_reservation == reservation)
                || self
                    .unproven_pbo_readbacks
                    .iter()
                    .any(|pbo| pbo.software_reservation == reservation)
                || self
                    .retired_worker_readbacks
                    .iter()
                    .any(|worker| worker.software_reservation == reservation))
    }

    /// Remove a source readback job.
    pub(crate) fn cancel_source_readback(&mut self, id: u64) {
        if let Some(mut job) = self.source_readbacks.remove(&id) {
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            let reservation = std::mem::take(&mut job.software_reservation);
            let pbo = job.pbo.take().map(|mut pbo| {
                pbo.software_reservation = reservation;
                pbo
            });
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            if let Some(pbo) = pbo {
                self.retire_pbo_readback(pbo);
            }
            if let Some(completion) = completion {
                if !completion.is_ready() {
                    self.retired_worker_readbacks.push(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: reservation,
                    });
                }
            }
        }
    }

    /// Remove a source readback that never left the queue: it has no started
    /// worker, PBO, or unproven reader.  Returns false once the reader was
    /// submitted so the caller keeps waiting for its real completion proof.
    pub(crate) fn cancel_queued_source_readback(&mut self, id: u64) -> bool {
        let queued_only = self.source_readbacks.get(&id).is_some_and(|job| {
            job.queued.is_some()
                && job.pbo.is_none()
                && job.completion.is_none()
                && !job.unproven_reader
        });
        if queued_only {
            self.cancel_source_readback(id);
        }
        queued_only
    }

    /// Cancel any in-flight worker or PBO owned by one fallback token.
    pub(crate) fn cancel_fallback_worker(&mut self, token: u64) {
        let (pbo, worker) = {
            let Some(job) = self.fallback_jobs.get_mut(&token) else {
                return;
            };
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            job.queued = None;
            let pbo = job.pbo.take();
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            let worker = completion.and_then(|completion| {
                if completion.is_ready() {
                    None
                } else {
                    Some(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: 0,
                    })
                }
            });
            (pbo, worker)
        };
        if let Some(pbo) = pbo {
            self.retire_pbo_readback(pbo);
        }
        if let Some(worker) = worker {
            self.retired_worker_readbacks.push(worker);
        }
    }

    /// Mark every unresolved fallback of a surface stale after new content,
    /// retirement or instance stop (C-X03-FALLBACK).
    pub(crate) fn stale_fallbacks_for_surface(&mut self, surface: SurfaceId) {
        let tokens: Vec<u64> = self
            .fallback_jobs
            .iter()
            .filter(|(_, job)| {
                job.surface == surface
                    && matches!(
                        job.state,
                        FallbackState::Reading | FallbackState::Pending | FallbackState::Ready(_)
                    )
            })
            .map(|(token, _)| *token)
            .collect();
        for token in &tokens {
            self.terminate_fallback(*token);
            if let Some(job) = self.fallback_jobs.get_mut(token) {
                job.state = FallbackState::Stale;
            }
        }
    }

    /// Mark every unresolved fallback stale (instance stop/fatal).
    pub(crate) fn stale_all_fallbacks(&mut self) {
        let tokens: Vec<u64> = self
            .fallback_jobs
            .iter()
            .filter(|(_, job)| {
                matches!(
                    job.state,
                    FallbackState::Reading | FallbackState::Pending | FallbackState::Ready(_)
                )
            })
            .map(|(token, _)| *token)
            .collect();
        for token in &tokens {
            self.terminate_fallback(*token);
            if let Some(job) = self.fallback_jobs.get_mut(token) {
                job.state = FallbackState::Stale;
            }
        }
    }

    pub(crate) fn take_fallback(&mut self, token: u64) -> Option<FallbackJob> {
        let mut job = self.fallback_jobs.remove(&token)?;
        cancel_worker_handle(&mut job.cancel, &self.readback_gate);
        job.queued = None;
        let pbo = job.pbo.take();
        let completion = job.completion.take();
        let signal = job.signal.take();
        let hold = std::mem::take(&mut job.hold);
        if let Some(pbo) = pbo {
            self.retire_pbo_readback(pbo);
        }
        if let Some(completion) = completion {
            if !completion.is_ready() {
                self.retired_worker_readbacks.push(RetiredWorkerReadback {
                    completion,
                    signal,
                    _hold: hold,
                    software_reservation: 0,
                });
            }
        }
        Some(job)
    }

    /// Whether a registered fallback readback or cancelled readback has an
    /// expired deadline or a signalled acquire fence ready to advance.
    pub(crate) fn fallback_poll_ready(&self, now_ns: u64) -> bool {
        self.sync_readback_gate();
        let job_ready = self.fallback_jobs.values().any(|job| match job.state {
            FallbackState::Reading => {
                now_ns.saturating_sub(job.registered_ns) >= crate::sync::WAIT_DEADLINE_NS
                    || job
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.acquire_ready())
            }
            FallbackState::Pending => {
                now_ns.saturating_sub(job.registered_ns) >= crate::sync::WAIT_DEADLINE_NS
                    || job
                        .completion
                        .as_ref()
                        .is_some_and(|completion| completion.is_ready())
                    || job.pbo.as_ref().is_some_and(|pbo| {
                        pbo.fence.as_ref().is_some_and(|fence| {
                            !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                                && sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                        })
                    })
                    || (job.queued.is_some()
                        && self.active_readbacks.load(Ordering::Acquire) < readback_limit())
            }
            _ => false,
        });
        if job_ready {
            return true;
        }
        self.cancelled_readbacks
            .iter()
            .any(|entry| entry.snapshot.acquire_ready())
            || self.base_readers.iter().any(|reader| {
                reader
                    .fence
                    .as_ref()
                    .is_some_and(|fence| completion_fence_ready(fence.as_raw_fd()))
            })
            || self.cancelled_pbo_readbacks.iter().any(|pbo| {
                pbo.fence
                    .as_ref()
                    .is_some_and(|fence| sync_file_ready(fence.as_raw_fd()).unwrap_or(false))
            })
            || (!self.unproven_pbo_readbacks.is_empty()
                && TEST_UNPROVEN_PROOF.with(|cell| cell.get()))
            || self
                .retired_worker_readbacks
                .iter()
                .any(|worker| worker.completion.is_ready())
            || self.source_readbacks.values().any(|job| match job.state {
                SourceReadbackState::Initiated => {
                    let source_blocked =
                        job.source && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get());
                    now_ns.saturating_sub(job.initiated_ns) >= crate::sync::WAIT_DEADLINE_NS
                        || job
                            .completion
                            .as_ref()
                            .is_some_and(|completion| completion.is_ready())
                        || job.pbo.as_ref().is_some_and(|pbo| {
                            pbo.fence.as_ref().is_some_and(|fence| {
                                !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                                    && !source_blocked
                                    && sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                            })
                        })
                        || (job.queued.is_some()
                            && self.active_readbacks.load(Ordering::Acquire) < readback_limit())
                }
                SourceReadbackState::TimedOut => {
                    let source_blocked =
                        job.source && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get());
                    job.completion
                        .as_ref()
                        .is_some_and(|completion| completion.is_ready())
                        || job.pbo.as_ref().is_some_and(|pbo| {
                            (!TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                                && !source_blocked
                                && pbo.fence.as_ref().is_some_and(|fence| {
                                    sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                                }))
                                || (pbo.fence.is_none()
                                    && TEST_UNPROVEN_PROOF.with(|cell| cell.get()))
                        })
                }
                SourceReadbackState::SubmittedUnproven => {
                    TEST_UNPROVEN_PROOF.with(|cell| cell.get())
                }
                _ => false,
            })
    }

    /// Completion descriptors whose worker has not reported yet.
    pub(crate) fn pending_readback_fds(&self) -> Vec<RawFd> {
        let mut fds: Vec<RawFd> = self
            .fallback_jobs
            .values()
            .filter(|job| matches!(job.state, FallbackState::Pending))
            .filter_map(|job| {
                job.signal.as_ref().map(|fd| fd.as_raw_fd()).or_else(|| {
                    job.pbo
                        .as_ref()
                        .and_then(|pbo| pbo.fence.as_ref().map(|fd| fd.as_raw_fd()))
                })
            })
            .collect();
        fds.extend(
            self.source_readbacks
                .values()
                .filter(|job| {
                    matches!(
                        job.state,
                        SourceReadbackState::Initiated | SourceReadbackState::TimedOut
                    ) && !(job.source && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get()))
                })
                .filter_map(|job| {
                    job.signal.as_ref().map(|fd| fd.as_raw_fd()).or_else(|| {
                        job.pbo
                            .as_ref()
                            .and_then(|pbo| pbo.fence.as_ref().map(|fd| fd.as_raw_fd()))
                    })
                }),
        );
        fds.extend(
            self.cancelled_pbo_readbacks
                .iter()
                .filter_map(|pbo| pbo.fence.as_ref().map(|fence| fence.as_raw_fd())),
        );
        fds.extend(
            self.retired_worker_readbacks
                .iter()
                .filter_map(|worker| worker.signal.as_ref().map(|fd| fd.as_raw_fd())),
        );
        fds
    }

    pub(crate) fn sync_readback_gate(&self) {
        if !TEST_BLOCK_SNAPSHOT_READBACK.with(|cell| cell.get())
            && !TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get())
        {
            self.readback_gate.open();
        }
    }

    fn snapshot_read_facts(&self, snapshot: &Rc<GpuSnapshot>) -> Option<ReadbackFacts> {
        if snapshot.format.plane_count != 1 {
            return None;
        }
        let modifier = snapshot.modifier();
        if modifier != MODIFIER_LINEAR && modifier != MODIFIER_INVALID {
            return None;
        }
        let allocation = snapshot.allocations.first()?;
        let fd = allocation.fd.as_ref()?;
        let stride = snapshot.strides[0] as usize;
        let offset = snapshot.offsets[0] as usize;
        let width_bytes = snapshot.width as usize * 4;
        if stride < width_bytes {
            return None;
        }
        let height = snapshot.height as usize;
        let required = offset.checked_add(stride.checked_mul(height)?)?;
        let kernel_len = descriptor_length(fd.as_raw_fd())?;
        if required as u64 > kernel_len {
            return None;
        }
        let dup = dup_cloexec(fd.as_raw_fd()).ok()?;
        Some(ReadbackFacts {
            fd: dup,
            width: snapshot.width,
            height: snapshot.height,
            depth: snapshot.depth,
            stride,
            offset,
            sync_fail: false,
            blocked: false,
        })
    }

    fn backing_read_facts(&self, backing: &GpuPixmapBacking) -> Option<ReadbackFacts> {
        if !backing.readable || backing.plane_count != 1 || backing.modifier != MODIFIER_LINEAR {
            return None;
        }
        let fd = backing.plane_fds.first()?;
        let stride = backing.strides[0] as usize;
        let offset = backing.offsets[0] as usize;
        let width = u32::from(backing.width);
        let height = u32::from(backing.height);
        let width_bytes = width as usize * 4;
        if stride < width_bytes {
            return None;
        }
        let required = offset.checked_add(stride.checked_mul(height as usize)?)?;
        let kernel_len = descriptor_length(fd.as_raw_fd())?;
        if required as u64 > kernel_len {
            return None;
        }
        let dup = dup_cloexec(fd.as_raw_fd()).ok()?;
        Some(ReadbackFacts {
            fd: dup,
            width,
            height,
            depth: backing.depth,
            stride,
            offset,
            sync_fail: false,
            blocked: false,
        })
    }

    /// Spawn the bounded backend read and return its completion handle.
    fn start_readback(&mut self, mut facts: ReadbackFacts, hold: ReadbackHold) -> CpuStart {
        let Some(slot_guard) = self.try_acquire_readback_slot() else {
            return CpuStart::NoSlot(facts, hold);
        };
        let block_source =
            hold.snapshot.is_none() && TEST_BLOCK_SOURCE_READBACK.with(|cell| cell.get());
        let blocked = TEST_BLOCK_SNAPSHOT_READBACK.with(|cell| cell.get()) || block_source;
        if blocked {
            self.readback_gate.close();
        }
        facts.sync_fail = TEST_READBACK_SYNC_FAIL.with(|cell| cell.get());
        facts.blocked = blocked;
        // SAFETY: eventfd creates a fresh descriptor owned by the result.
        let raw = unsafe { eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC) };
        if raw < 0 {
            return CpuStart::Failed;
        }
        // SAFETY: `raw` is a fresh eventfd descriptor.
        let reader = unsafe { OwnedFd::from_raw_fd(raw) };
        let writer = match dup_cloexec(raw) {
            Ok(fd) => fd,
            Err(_) => {
                drop(reader);
                return CpuStart::Failed;
            }
        };
        let completion = ReadbackCompletion::new();
        let worker_completion = Arc::clone(&completion);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let gate = Arc::clone(&self.readback_gate);
        let clock = Arc::clone(&self.test_clock_ns);
        let hold_blocked = TEST_HOLD_BLOCKED_WORKER.with(|cell| cell.get());
        let spawned = std::thread::Builder::new()
            .name("xsv-readback".into())
            .spawn(move || {
                let _slot_guard = slot_guard;
                if facts.blocked {
                    if hold_blocked {
                        gate.wait_open();
                    } else {
                        gate.wait_open_or_cancel(&worker_cancel);
                    }
                }
                let bytes = if worker_cancel.load(Ordering::Acquire) || facts.sync_fail {
                    None
                } else {
                    read_linear_bytes(&facts)
                };
                let pinned = clock.load(Ordering::Acquire);
                let completed_ns = if pinned != 0 {
                    pinned
                } else {
                    crate::display::monotonic_now_ns()
                };
                worker_completion.complete(bytes, completed_ns);
                // Release the bounded slot before signalling the owner so a
                // queued readback can start on the same readiness tick.
                drop(_slot_guard);
                let value = 1u64;
                // SAFETY: `writer` is a live eventfd owned by this closure.
                unsafe {
                    write(
                        writer.as_raw_fd(),
                        &value as *const u64 as *const c_void,
                        std::mem::size_of::<u64>(),
                    );
                }
            });
        match spawned {
            Ok(_) => {
                self.test_readback_submissions = self.test_readback_submissions.saturating_add(1);
                CpuStart::Started(StartedReadback {
                    completion: Some(completion),
                    signal: Some(reader),
                    cancel: Some(cancel),
                    hold,
                })
            }
            Err(_) => {
                completion.complete(None, 0);
                CpuStart::Failed
            }
        }
    }

    fn submit_snapshot_pbo_readback(&self, snapshot: &GpuSnapshot) -> PboSubmitOutcome {
        let Some(real) = self.real.as_ref() else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(egl) = real.egl.as_ref() else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(allocation) = snapshot.allocations.first() else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(fd) = allocation.fd.as_ref().map(|fd| fd.as_raw_fd()) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(fourcc) = self.format_for_depth(snapshot.depth, snapshot.bpp) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(image) = egl.import_image(
            snapshot.width,
            snapshot.height,
            fourcc,
            snapshot.modifier(),
            1,
            &[fd],
            &snapshot.strides,
            &snapshot.offsets,
        ) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let outcome =
            egl.submit_pbo_readback(snapshot.width, snapshot.height, snapshot.depth, image);
        egl.destroy_image(image);
        outcome
    }

    fn submit_backing_pbo_readback(&self, backing: &GpuPixmapBacking) -> PboSubmitOutcome {
        let Some(real) = self.real.as_ref() else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(egl) = real.egl.as_ref() else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(fd) = backing.plane_fds.first().map(|fd| fd.as_raw_fd()) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(fourcc) = self.format_for_depth(backing.depth, backing.bpp) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let Some(image) = egl.import_image(
            u32::from(backing.width),
            u32::from(backing.height),
            fourcc,
            backing.modifier,
            backing.plane_count as usize,
            &[fd],
            &backing.strides,
            &backing.offsets,
        ) else {
            return PboSubmitOutcome::PreSubmitFailure;
        };
        let outcome = egl.submit_pbo_readback(
            u32::from(backing.width),
            u32::from(backing.height),
            backing.depth,
            image,
        );
        egl.destroy_image(image);
        if TEST_SOURCE_PBO_FENCE_EXPORT_FAIL.with(|cell| cell.get()) {
            if let PboSubmitOutcome::Submitted(pbo) = outcome {
                return PboSubmitOutcome::SubmittedUnproven {
                    pbo: pbo.pbo,
                    len: pbo.len,
                    depth: pbo.depth,
                };
            }
        }
        outcome
    }

    fn complete_pbo_readback(&self, readback: EglPboReadback) -> Option<Vec<u8>> {
        let egl = self.real.as_ref()?.egl.as_ref()?;
        egl.complete_pbo_readback(readback)
    }

    fn delete_unproven_pbo(&self, readback: EglPboReadback) {
        if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
            egl.delete_pbo(readback.pbo);
        }
    }

    fn retire_unproven_pbo(&mut self, readback: EglPboReadback) {
        self.unproven_pbo_readbacks.push(readback);
    }

    fn retire_pbo_readback(&mut self, readback: EglPboReadback) {
        match readback.fence.as_ref() {
            Some(fence) => {
                if !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                    && sync_file_ready(fence.as_raw_fd()).unwrap_or(false)
                {
                    if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
                        egl.delete_pbo(readback.pbo);
                    }
                } else {
                    self.cancelled_pbo_readbacks.push(readback);
                }
            }
            None => self.unproven_pbo_readbacks.push(readback),
        }
    }

    fn reap_cancelled_pbo_readbacks(&mut self) {
        let mut remaining = Vec::new();
        for pbo in self.cancelled_pbo_readbacks.drain(..) {
            let ready = !TEST_BLOCK_PBO_READBACK.with(|cell| cell.get())
                && pbo
                    .fence
                    .as_ref()
                    .is_some_and(|fence| sync_file_ready(fence.as_raw_fd()).unwrap_or(false));
            if ready {
                if let Some(egl) = self.real.as_ref().and_then(|real| real.egl.as_ref()) {
                    egl.delete_pbo(pbo.pbo);
                }
            } else {
                remaining.push(pbo);
            }
        }
        self.cancelled_pbo_readbacks = remaining;
        if TEST_UNPROVEN_PROOF.with(|cell| cell.get()) {
            let proven: Vec<EglPboReadback> = self.unproven_pbo_readbacks.drain(..).collect();
            for pbo in proven {
                self.delete_unproven_pbo(pbo);
            }
        }
    }

    fn reap_retired_worker_readbacks(&mut self) {
        self.retired_worker_readbacks
            .retain(|worker| !worker.completion.is_ready());
    }

    pub(crate) fn cancelled_readbacks_pending(&self) -> usize {
        self.cancelled_readbacks.len()
    }

    /// Cancelled PBO readbacks whose native fence has not been reaped yet.
    pub(crate) fn cancelled_pbo_readbacks_pending(&self) -> usize {
        self.cancelled_pbo_readbacks.len() + self.unproven_pbo_readbacks.len()
    }

    /// Retired CPU workers whose readback has not completed yet.
    pub(crate) fn retired_worker_readbacks_pending(&self) -> usize {
        self.retired_worker_readbacks
            .iter()
            .filter(|worker| !worker.completion.is_ready())
            .count()
    }

    /// Acquire descriptors a pending fallback or cancelled readback waits on.
    pub(crate) fn pending_acquire_fds(&self) -> Vec<RawFd> {
        let mut fds: Vec<RawFd> = self
            .fallback_jobs
            .values()
            .filter(|job| matches!(job.state, FallbackState::Reading))
            .filter_map(|job| {
                job.snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.acquire_fd_raw())
            })
            .collect();
        fds.extend(
            self.cancelled_readbacks
                .iter()
                .filter_map(|entry| entry.snapshot.acquire_fd_raw()),
        );
        fds.extend(
            self.base_readers
                .iter()
                .filter_map(|reader| reader.fence.as_ref().map(|fence| fence.as_raw_fd())),
        );
        fds
    }

    pub(crate) fn cancel_pending_work(&mut self) {
        let mut retired_pbos = Vec::new();
        let mut retired_workers = Vec::new();
        for job in self.fallback_jobs.values_mut() {
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            job.queued = None;
            if let Some(pbo) = job.pbo.take() {
                retired_pbos.push(pbo);
            }
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            if let Some(completion) = completion {
                if !completion.is_ready() {
                    retired_workers.push(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: 0,
                    });
                }
            }
        }
        for job in self.source_readbacks.values_mut() {
            cancel_worker_handle(&mut job.cancel, &self.readback_gate);
            job.queued = None;
            let reservation = std::mem::take(&mut job.software_reservation);
            if let Some(mut pbo) = job.pbo.take() {
                pbo.software_reservation = reservation;
                retired_pbos.push(pbo);
            }
            let completion = job.completion.take();
            let signal = job.signal.take();
            let hold = std::mem::take(&mut job.hold);
            if let Some(completion) = completion {
                if !completion.is_ready() {
                    retired_workers.push(RetiredWorkerReadback {
                        completion,
                        signal,
                        _hold: hold,
                        software_reservation: reservation,
                    });
                }
            }
        }
        self.fallback_jobs.clear();
        self.source_readbacks.clear();
        for pbo in retired_pbos {
            self.retire_pbo_readback(pbo);
        }
        self.retired_worker_readbacks.extend(retired_workers);
    }

    /// Retain an undelivered or cancelled snapshot while its GPU write has
    /// not settled; the charge is refunded only after the acquire fence
    /// signals (C-X03-BUDGET).
    pub(crate) fn retain_unsettled_snapshot(&mut self, snapshot: Rc<GpuSnapshot>, _now_ns: u64) {
        if !snapshot.acquire_ready()
            && !self
                .cancelled_readbacks
                .iter()
                .any(|entry| Rc::ptr_eq(&entry.snapshot, &snapshot))
        {
            self.cancelled_readbacks
                .push(CancelledReadback { snapshot });
        }
    }
}

enum PboAttempt {
    NoSlot,
    Failed,
    Submitted(EglPboReadback),
    Unproven(EglPboReadback),
}

struct StartedReadback {
    completion: Option<Arc<ReadbackCompletion>>,
    signal: Option<OwnedFd>,
    cancel: Option<Arc<AtomicBool>>,
    hold: ReadbackHold,
}

enum CpuStart {
    NoSlot(ReadbackFacts, ReadbackHold),
    Failed,
    Started(StartedReadback),
}

fn validate_format(
    format: &GpuFormat,
    render_argb: bool,
    timeline: bool,
) -> Result<(), GpuCreateError> {
    if format.color_model != COLOR_MODEL_RGB || format.color_range != COLOR_RANGE_FULL {
        return Err(GpuCreateError::Invalid);
    }
    if format.fourcc != FORMAT_XRGB8888 && !(format.fourcc == FORMAT_ARGB8888 && render_argb) {
        return Err(GpuCreateError::Invalid);
    }
    if !(1..=4).contains(&format.plane_count) {
        return Err(GpuCreateError::Invalid);
    }
    if format.sync_modes & !SYNC_MODES_KNOWN != 0 {
        return Err(GpuCreateError::Invalid);
    }
    if format.sync_modes & SYNC_MODE_SYNC_FILE == 0 {
        return Err(GpuCreateError::Invalid);
    }
    // DRM_FORMAT_MOD_INVALID marks the legacy implicit single-plane layout;
    // it cannot describe a multi-plane explicit modifier.
    if format.modifier == MODIFIER_INVALID && format.plane_count != 1 {
        return Err(GpuCreateError::Invalid);
    }
    if !timeline && format.sync_modes & SYNC_MODE_TIMELINE != 0 {
        return Err(GpuCreateError::Invalid);
    }
    if timeline && format.sync_modes & SYNC_MODE_TIMELINE == 0 {
        return Err(GpuCreateError::Invalid);
    }
    Ok(())
}

fn descriptor_metadata(fd: RawFd) -> Option<std::fs::Metadata> {
    if fd < 0 {
        return None;
    }
    // SAFETY: fcntl only checks descriptor validity.
    if unsafe { fcntl(fd, F_GETFD) } < 0 {
        return None;
    }
    // SAFETY: ManuallyDrop keeps the caller's descriptor open.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    file.metadata().ok()
}

fn descriptor_length(fd: RawFd) -> Option<u64> {
    if fd < 0 {
        return None;
    }
    // SAFETY: ManuallyDrop keeps the caller's descriptor open.
    let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    // DMA-BUF descriptors reject SEEK_CUR; the kernel length still comes from
    // SEEK_END and the saved position is restored only when it is seekable.
    let position = file.stream_position().ok();
    let length = file.seek(SeekFrom::End(0)).ok()?;
    if let Some(position) = position {
        let _ = file.seek(SeekFrom::Start(position));
    }
    (length > 0).then_some(length)
}

pub(crate) fn dup_cloexec(fd: RawFd) -> std::io::Result<OwnedFd> {
    if fd < 0 {
        return Err(std::io::Error::from_raw_os_error(9));
    }
    // SAFETY: the descriptor is live; the duplicate is owned by the result.
    let raw = unsafe { fcntl(fd, F_DUPFD_CLOEXEC, 0) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw` is a fresh descriptor returned above.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn read_fd_range(fd: RawFd, offset: usize, len: usize) -> Option<Vec<u8>> {
    if offset.checked_add(len)? > usize::MAX {
        return None;
    }
    // SAFETY: ManuallyDrop keeps the descriptor open for this call.
    let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    if let Ok(saved) = file.stream_position() {
        if file.seek(SeekFrom::Start(offset as u64)).is_ok() {
            let mut bytes = vec![0u8; len];
            let result = file.read_exact(&mut bytes).is_ok();
            let _ = file.seek(SeekFrom::Start(saved));
            if result {
                return Some(bytes);
            }
        }
    }
    if len == 0 {
        return Some(Vec::new());
    }
    // DMA-BUF descriptors do not support read(2); map the page-aligned range
    // instead and copy the requested bytes out.
    let page = 4096usize;
    let aligned = offset & !(page - 1);
    let delta = offset - aligned;
    let map_len = delta.checked_add(len)?;
    // SAFETY: the mapping is owned by this call and unmapped before return.
    let address = unsafe {
        mmap(
            std::ptr::null_mut(),
            map_len,
            PROT_READ,
            MAP_SHARED,
            fd,
            aligned as i64,
        )
    };
    if address.is_null() || address as isize == -1 {
        return None;
    }
    // Bracket the CPU mapping with DMA-BUF sync; non-DMA-BUF descriptors
    // (memfd or files) reject the ioctl with ENOTTY.  A DMA-BUF whose START
    // sync fails, or whose END sync fails, must not yield bytes that may be
    // torn (C-X03-FALLBACK).
    let mut start = DmaBufSync {
        flags: DMA_BUF_SYNC_READ,
    };
    // SAFETY: `start` is a live C-layout record for DMA_BUF_IOCTL_SYNC.
    let start_rc = unsafe { ioctl(fd, DMA_BUF_IOCTL_SYNC, &mut start) };
    let mut needs_end = false;
    if start_rc != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != ENOTTY {
            // SAFETY: `address` is the live mapping returned above.
            unsafe { munmap(address, map_len) };
            return None;
        }
    } else {
        needs_end = true;
    }
    let mut bytes = vec![0u8; len];
    // SAFETY: the mapping spans at least `map_len` readable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(address.cast::<u8>().add(delta), bytes.as_mut_ptr(), len);
        if needs_end {
            let mut end = DmaBufSync {
                flags: DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END,
            };
            if ioctl(fd, DMA_BUF_IOCTL_SYNC, &mut end) != 0 {
                munmap(address, map_len);
                return None;
            }
        }
        munmap(address, map_len);
    }
    Some(bytes)
}

fn bytes_to_pixels(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut pixels = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        pixels.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(pixels)
}

/// Worker-side CPU readback of one verified linear allocation.  The worker
/// owns the duplicated descriptor and the bytes, so the owner dispatch never
/// waits on DMA-BUF sync or `glReadPixels` (C-X03-FALLBACK).
fn read_linear_bytes(facts: &ReadbackFacts) -> Option<Vec<u8>> {
    let width_bytes = facts.width as usize * 4;
    let height = facts.height as usize;
    let stride_bytes = facts.stride.checked_mul(height)?;
    let required = facts.offset.checked_add(stride_bytes)?;
    let kernel_len = descriptor_length(facts.fd.as_raw_fd())?;
    if required as u64 > kernel_len {
        return None;
    }
    let mut bytes = read_fd_range(facts.fd.as_raw_fd(), facts.offset, stride_bytes)?;
    if facts.depth == 24 {
        for chunk in bytes.chunks_exact_mut(4) {
            chunk[3] = 0;
        }
    }
    if facts.stride == width_bytes {
        return Some(bytes);
    }
    let mut packed = Vec::with_capacity(width_bytes * height);
    for row in 0..height {
        let start = row.checked_mul(facts.stride)?;
        let end = start.checked_add(width_bytes)?;
        packed.extend_from_slice(bytes.get(start..end)?);
    }
    Some(packed)
}

/// Write packed little-endian X11 pixels into a linear scratch allocation,
/// bracketed with the DMA-BUF write sync required before a device reads it.
fn write_fd_linear(fd: RawFd, stride: usize, height: usize, pixels: &[u8]) -> Option<()> {
    let width_bytes = pixels.len() / height.max(1);
    if pixels.len() != width_bytes.checked_mul(height)? || width_bytes > stride {
        return None;
    }
    let map_len = stride.checked_mul(height)?;
    // SAFETY: the mapping is owned by this call and unmapped before return.
    let address = unsafe {
        mmap(
            std::ptr::null_mut(),
            map_len,
            PROT_READ_WRITE,
            MAP_SHARED,
            fd,
            0,
        )
    };
    if address.is_null() || address as isize == -1 {
        return None;
    }
    let mut start = DmaBufSync {
        flags: DMA_BUF_SYNC_WRITE,
    };
    // SAFETY: `start` is a live C-layout record for DMA_BUF_IOCTL_SYNC.
    let start_rc = unsafe { ioctl(fd, DMA_BUF_IOCTL_SYNC, &mut start) };
    let mut needs_end = false;
    if start_rc != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != ENOTTY {
            // SAFETY: `address` is the live mapping returned above.
            unsafe { munmap(address, map_len) };
            return None;
        }
    } else {
        needs_end = true;
    }
    let result = unsafe {
        for y in 0..height {
            let src = &pixels[y * width_bytes..(y + 1) * width_bytes];
            let dst = address.cast::<u8>().add(y * stride);
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst, width_bytes);
        }
        if needs_end {
            let mut end = DmaBufSync {
                flags: DMA_BUF_SYNC_WRITE | DMA_BUF_SYNC_END,
            };
            ioctl(fd, DMA_BUF_IOCTL_SYNC, &mut end) == 0
        } else {
            true
        }
    };
    // SAFETY: `address` is the live mapping returned above.
    unsafe { munmap(address, map_len) };
    if result {
        Some(())
    } else {
        None
    }
}

/// Canonical non-overlapping damage union for BUFFER descriptors
/// (C-X03-COMMIT).  Bands merge overlapping/adjacent x intervals, vertical
/// neighbours with identical intervals merge, and more than 256 rectangles
/// collapse to the bounding box.
pub(crate) fn canonical_damage(rects: &[Damage], width: u32, height: u32) -> Vec<Damage> {
    let width = i64::from(width);
    let height = i64::from(height);
    let mut clipped: Vec<(i64, i64, i64, i64)> = Vec::new();
    for rect in rects {
        let x0 = i64::from(rect.x).clamp(0, width);
        let y0 = i64::from(rect.y).clamp(0, height);
        let x1 = (i64::from(rect.x) + i64::from(rect.width)).clamp(0, width);
        let y1 = (i64::from(rect.y) + i64::from(rect.height)).clamp(0, height);
        if x1 > x0 && y1 > y0 {
            clipped.push((x0, y0, x1, y1));
        }
    }
    if clipped.is_empty() {
        return Vec::new();
    }
    let mut boundaries: Vec<i64> = Vec::new();
    for (_, y0, _, y1) in &clipped {
        boundaries.push(*y0);
        boundaries.push(*y1);
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut bands: Vec<(i64, i64, Vec<(i64, i64)>)> = Vec::new();
    for pair in boundaries.windows(2) {
        let (y0, y1) = (pair[0], pair[1]);
        if y1 <= y0 {
            continue;
        }
        let mut intervals: Vec<(i64, i64)> = clipped
            .iter()
            .filter(|(_, ry0, _, ry1)| *ry0 <= y0 && *ry1 >= y1)
            .map(|(rx0, _, rx1, _)| (*rx0, *rx1))
            .collect();
        intervals.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (x0, x1) in intervals {
            if let Some(last) = merged.last_mut() {
                if x0 <= last.1 {
                    last.1 = last.1.max(x1);
                    continue;
                }
            }
            merged.push((x0, x1));
        }
        if merged.is_empty() {
            continue;
        }
        if let Some(last) = bands.last_mut() {
            if last.1 == y0 && last.2 == merged {
                last.1 = y1;
                continue;
            }
        }
        bands.push((y0, y1, merged));
    }
    let mut output: Vec<Damage> = Vec::new();
    for (y0, y1, intervals) in bands {
        for (x0, x1) in intervals {
            output.push(Damage {
                x: x0 as i32,
                y: y0 as i32,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            });
        }
    }
    if output.len() > 256 {
        let x0 = output.iter().map(|r| i64::from(r.x)).min().unwrap_or(0);
        let y0 = output.iter().map(|r| i64::from(r.y)).min().unwrap_or(0);
        let x1 = output
            .iter()
            .map(|r| i64::from(r.x) + i64::from(r.width))
            .max()
            .unwrap_or(x0);
        let y1 = output
            .iter()
            .map(|r| i64::from(r.y) + i64::from(r.height))
            .max()
            .unwrap_or(y0);
        return vec![Damage {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        }];
    }
    output.sort_by_key(|rect| (rect.y, rect.x, rect.height, rect.width));
    output
}
