//! Explicit extension registration and advertisement (C-9, C-10).
//!
//! Registration is complete before any client is accepted. Major opcodes and
//! ordinary-event/error ranges are allocated in bytewise name order; holes
//! inside a declared relative range stay reserved so two extensions never
//! overlap.

use core::fmt;

/// How the server dispatches a registered extension's requests.  The core
/// session ships the `LIBXSERVER-TEST` handler and the standard XC-MISC handler; a
/// metadata-only descriptor names an extension without a handler and cannot
/// be served (C-9, C-33).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtensionKind {
    MetadataOnly,
    TestEcho32,
    XcMisc,
    Shape,
    Render,
    XFixes,
    Damage,
    GenericEvent,
    Present,
    Dri3,
    Sync,
    Xkb,
    Randr,
    Xinerama,
    Shm,
    XInput,
    XTest,
    BigRequests,
    XResource,
}

impl ExtensionKind {
    /// Whether this handler set covers every declared request minor.  A
    /// metadata-only descriptor has no handler at all.
    pub fn handles_all(&self, minors: &[u8]) -> bool {
        match self {
            Self::MetadataOnly => false,
            Self::TestEcho32 => minors.iter().all(|minor| *minor == 1),
            Self::XcMisc => minors.iter().all(|minor| *minor <= 2),
            Self::Shape => minors.iter().all(|minor| *minor <= 8),
            // The declared RENDER set is all-or-nothing: a handler missing
            // one minor cannot serve the selection (C-9, C-33, AC-210).
            Self::Render => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                // The full `render` profile additionally adopts the bounded
                // transform and gradient requests (ADR-016, ADR-017); the
                // `render_argb` profile does not (C-X04 RENDER boundary).
                declared
                    == [
                        0, 1, 4, 5, 6, 7, 8, 10, 17, 19, 20, 22, 23, 24, 25, 26, 27, 28, 30, 33, 34,
                    ]
                    || declared
                        == [
                            0, 1, 4, 5, 6, 7, 8, 10, 17, 19, 20, 22, 23, 24, 26, 27, 30, 33,
                        ]
            }
            Self::XFixes => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 2, 5, 10, 12, 13, 14, 15, 17, 18, 19, 20, 23]
            }
            Self::Damage => minors.iter().all(|minor| *minor <= 4),
            Self::GenericEvent => minors.iter().all(|minor| *minor == 0),
            Self::Present => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 1, 2, 3, 4] || declared == [0, 1, 2, 3, 4, 5]
            }
            // DRI3 1.2 advertises minors 0-8; the 1.4 tier also admits the
            // always-refused SetDRMDeviceInUse (9) plus Import/FreeSyncobj.
            Self::Dri3 => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == (0..=8).collect::<Vec<u8>>()
                    || declared == (0..=11).collect::<Vec<u8>>()
            }
            // SYNC 3.1 counter/fence subset; alarm and priority requests stay
            // outside the admitted set.
            Self::Sync => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 1, 2, 3, 4, 5, 6, 7, 14, 15, 16, 17, 18, 19]
            }
            // The selection is all-or-nothing: a gap in the admitted requests
            // refuses the profile (C-85, C-86, C-186, C-114, C-115).  Minor 5
            // joins it only when XTEST is selected too.
            Self::Xkb => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 1, 4, 6, 8, 10, 12, 13, 15, 17, 21, 24]
                    || declared == [0, 1, 4, 5, 6, 8, 10, 12, 13, 15, 17, 21, 24]
            }
            Self::Randr => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                // C-115 static read subset and the logical-display superset, which
                // adds the three host-mediated write requests (C-X06-QUERY).
                declared == [0, 4, 5, 6, 8, 9, 10, 11, 15, 20, 22, 23, 25, 27, 28, 31, 42]
                    || declared
                        == [
                            0, 4, 5, 6, 7, 8, 9, 10, 11, 15, 20, 21, 22, 23, 25, 27, 28, 30, 31, 42,
                        ]
            }
            // Xinerama 1.1's complete six-request snapshot (C-X06-QUERY).
            Self::Xinerama => minors.iter().all(|minor| *minor <= 5),
            // The SysV request set is all-or-nothing (C-128, C-129); the
            // `shm_fd` profile's descriptor adds the two FD minors.
            Self::Shm => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 1, 2, 3, 4, 5] || declared == [0, 1, 2, 3, 4, 5, 6, 7]
            }
            // The XI2 subset declares exactly its admitted minors (C-173);
            // the `xi2_modern` profile adds the grab and allow-event requests.
            Self::XInput => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [1, 40, 42, 45, 46, 47, 48, 51, 52, 59]
                    || declared == [1, 40, 42, 45, 46, 47, 48, 51, 52, 53, 54, 55, 59]
            }
            // XTEST declares exactly its two admitted requests (C-181, C-182).
            Self::XTest => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 2]
            }
            // BIG-REQUESTS 1.0 declares only `Enable` (minor 0).
            Self::BigRequests => minors == [0],
            // XRes 1.2 admits only the read-only QueryVersion, QueryClients
            // and QueryClientResources requests; the remaining minors are
            // refused before their payloads are parsed (C-X08-XRES).
            Self::XResource => {
                let mut declared = minors.to_vec();
                declared.sort_unstable();
                declared == [0, 1, 2]
            }
        }
    }
}

/// One complete extension implementation offered before service starts.
#[derive(Clone, Debug)]
pub struct ExtensionDescriptor {
    pub name: String,
    pub major_version: u16,
    pub minor_version: u16,
    /// Request minor opcodes this implementation handles. Sparse sets are
    /// valid; duplicates are not.
    pub request_minors: Vec<u8>,
    /// Highest relative event code plus one. Holes below it stay reserved.
    pub event_range: u8,
    /// Highest relative error code plus one. Holes below it stay reserved.
    pub error_range: u8,
    pub kind: ExtensionKind,
}

impl ExtensionDescriptor {
    pub fn new(name: &str, request_minors: &[u8], kind: ExtensionKind) -> Self {
        Self {
            name: name.to_owned(),
            major_version: 1,
            minor_version: 0,
            request_minors: request_minors.to_vec(),
            event_range: 0,
            error_range: 0,
            kind,
        }
    }

    /// A complete implementation reports a handler for its declared requests.
    /// Advertising an incomplete descriptor is forbidden (C-9, C-33).
    pub fn is_complete(&self) -> bool {
        self.kind.handles_all(&self.request_minors)
    }
}

/// The `render_argb` subset: the baseline RENDER requests without
/// `CompositeGlyphs32` (25), `SetPictureTransform` (28) and
/// `CreateLinearGradient` (34).  Those forms belong to the full `render`
/// profile only, so a `render_argb` instance never advertises or accepts them
/// (C-X04 RENDER boundary).
pub fn render_extension_argb() -> ExtensionDescriptor {
    let mut descriptor = render_extension();
    descriptor
        .request_minors
        .retain(|minor| !matches!(minor, 25 | 28 | 34));
    descriptor
}

/// The `LIBXSERVER-TEST` extension. `Echo32` is request minor 1 (C-10).
pub fn test_extension() -> ExtensionDescriptor {
    ExtensionDescriptor::new("LIBXSERVER-TEST", &[1], ExtensionKind::TestEcho32)
}
/// BIG-REQUESTS 1.0: `Enable` (minor 0) negotiates the 4 MiB request cap.
/// The extension has no events or errors.
pub fn big_requests_extension() -> ExtensionDescriptor {
    ExtensionDescriptor::new("BIG-REQUESTS", &[0], ExtensionKind::BigRequests)
}

/// The XRes 1.2 read-only subset selected explicitly by the host flag
/// (C-X08-DISCOVERY, C-X08-XRES).  Event and error bases stay zero because
/// the admitted requests emit neither events nor extension errors.
pub fn xresource_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("X-Resource", &[0, 1, 2], ExtensionKind::XResource);
    descriptor.major_version = 1;
    descriptor.minor_version = 2;
    descriptor
}

/// The standard XC-MISC 1.1 extension (C-34).  `GetVersion`, `GetXIDRange`,
/// and `GetXIDList` are minors 0, 1, and 2.
pub fn xc_misc_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new("XC-MISC", &[0, 1, 2], ExtensionKind::XcMisc);
    descriptor.minor_version = 1;
    descriptor
}

/// The standard SHAPE 1.1 extension (C-38).  `QueryVersion`, `Rectangles`,
/// `Mask`, `Combine`, `Offset`, `QueryExtents`, `SelectInput`,
/// `InputSelected`, and `GetRectangles` are minors 0-8.
pub fn shape_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("SHAPE", &[0, 1, 2, 3, 4, 5, 6, 7, 8], ExtensionKind::Shape);
    descriptor.minor_version = 1;
    // ShapeNotify is relative event 0; SHAPE declares no error codes.
    descriptor.event_range = 1;
    descriptor
}

/// The standard RENDER 0.11 subset (C-62). `QueryVersion`, `QueryPictFormats`,
/// `CreatePicture`, `ChangePicture`, `SetPictureClipRectangles`, `FreePicture`,
/// `Composite`, `Trapezoids`, `FillRectangles`, `CreateCursor`,
/// `SetPictureTransform`, `SetPictureFilter`, `CreateSolidFill` and
/// `CreateLinearGradient` are minors 0, 1, 4-8, 10, 26, 27, 28, 30, 33 and
/// 34; the glyph requests are minors 17, 19, 20, 22, 23, 24 and 25 (C-208).
pub fn render_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "RENDER",
        &[
            0, 1, 4, 5, 6, 7, 8, 10, 17, 19, 20, 22, 23, 24, 25, 26, 27, 28, 30, 33, 34,
        ],
        ExtensionKind::Render,
    );
    descriptor.major_version = 0;
    descriptor.minor_version = 11;
    // PictFormat, Picture, PictOp, GlyphSet and Glyph occupy offsets 0-4
    // (C-62, C-70).
    descriptor.error_range = 5;
    descriptor
}

/// The XFIXES 2.0 subset: `SelectSelectionInput` (C-165), the region minor
/// set, `SetGCClipRegion` and `SetCursorName` (C-72, C-207).
/// `SelectionNotify` is relative event 0 and `BadRegion` is relative error 0.
/// The protocol also assigns `CursorNotify` at relative event 1; both event
/// slots stay reserved even though this subset emits only `SelectionNotify`
/// (C-9, C-72).
pub fn xfixes_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "XFIXES",
        &[0, 2, 5, 10, 12, 13, 14, 15, 17, 18, 19, 20, 23],
        ExtensionKind::XFixes,
    );
    descriptor.major_version = 2;
    descriptor.minor_version = 0;
    descriptor.event_range = 2;
    descriptor.error_range = 1;
    descriptor
}

/// The standard DAMAGE 1.1 request set (C-77).  `DamageNotify` is relative
/// event 0 and `BadDamage` is relative error 0.
pub fn damage_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("DAMAGE", &[0, 1, 2, 3, 4], ExtensionKind::Damage);
    descriptor.minor_version = 1;
    descriptor.event_range = 1;
    descriptor.error_range = 1;
    descriptor
}

/// The Generic Event Extension 1.0 envelope (C-101).  It declares one
/// request and no ordinary events or errors; Present records travel as type
/// 35 with this extension's major opcode (C-102).
pub fn generic_event_extension() -> ExtensionDescriptor {
    ExtensionDescriptor::new("Generic Event Extension", &[0], ExtensionKind::GenericEvent)
}

/// The Present 1.0 software-copy request set (C-103).  `QueryVersion` and
/// minors 1-4 are the whole declared set; no ordinary events or errors exist.
pub fn present_extension() -> ExtensionDescriptor {
    ExtensionDescriptor::new("Present", &[0, 1, 2, 3, 4], ExtensionKind::Present)
}

/// Present 1.2 (`dri3_dmabuf`, no timeline): same request set with the 1.2
/// version cap (C-X03-WIRE).
pub fn present_extension_v12() -> ExtensionDescriptor {
    let mut descriptor = present_extension();
    descriptor.minor_version = 2;
    descriptor
}

/// Present 1.4 (`present_timeline`): adds `PixmapSynced` (minor 5).
pub fn present_extension_v14() -> ExtensionDescriptor {
    let mut descriptor = present_extension();
    descriptor.minor_version = 4;
    descriptor.request_minors.push(5);
    descriptor
}

/// DRI3 1.2 (without timeline) or 1.4 (with timeline).  The 1.4 tier includes
/// minor 9 so the handler can answer `BadWindow`/`BadAccess` at a negotiated
/// 1.3 instead of treating it as an unlisted request (C-X03-WIRE).
pub fn dri3_extension(timeline: bool) -> ExtensionDescriptor {
    let minors: Vec<u8> = if timeline {
        (0..=11).collect()
    } else {
        (0..=8).collect()
    };
    let mut descriptor = ExtensionDescriptor::new("DRI3", &minors, ExtensionKind::Dri3);
    descriptor.major_version = 1;
    descriptor.minor_version = if timeline { 4 } else { 2 };
    descriptor
}

/// The SYNC 3.1 counter/fence subset (C-X03-WIRE).  `CounterNotify` and
/// `AlarmNotify` reserve relative events 0-1; `Counter` and `Alarm` reserve
/// relative errors 0-1.
pub fn sync_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "SYNC",
        &[0, 1, 2, 3, 4, 5, 6, 7, 14, 15, 16, 17, 18, 19],
        ExtensionKind::Sync,
    );
    descriptor.major_version = 3;
    descriptor.minor_version = 1;
    descriptor.event_range = 2;
    descriptor.error_range = 2;
    descriptor
}

/// The XKEYBOARD 1.0 read subset (C-86).  One ordinary event code carries the
/// `StateNotify` subtype and one error code is `Keyboard`.
pub fn xkb_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "XKEYBOARD",
        &[0, 1, 4, 6, 8, 10, 12, 13, 15, 17, 21, 24],
        ExtensionKind::Xkb,
    );
    descriptor.major_version = 1;
    descriptor.minor_version = 0;
    descriptor.event_range = 1;
    descriptor.error_range = 1;
    descriptor
}

/// The same read subset plus `LatchLockState` (minor 5), which only the
/// combined `xkb` + `xtest` selection admits (C-186).
pub fn xkb_extension_with_latch_lock_state() -> ExtensionDescriptor {
    let mut descriptor = xkb_extension();
    descriptor.request_minors.push(5);
    descriptor
}

/// The XTEST 2.1 subset (C-181, C-182): `GetVersion` (0) and `FakeInput` (2).
/// It adds no ordinary event or error codes and reports 2.1 even though the
/// locked XML declares 2.2, because only the 2.1 core-event layout is served.
pub fn xtest_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new("XTEST", &[0, 2], ExtensionKind::XTest);
    descriptor.major_version = 2;
    descriptor.minor_version = 1;
    descriptor
}

/// The RANDR 1.6 static read subset (C-115).  Ordinary event offsets 0-1 stay
/// reserved for `ScreenChangeNotify` and `Notify`; only `BadOutput` and
/// `BadCrtc` exist under the four reserved error offsets (C-116).
pub fn randr_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "RANDR",
        &[0, 4, 5, 6, 8, 9, 10, 11, 15, 20, 22, 23, 25, 27, 28, 31, 42],
        ExtensionKind::Randr,
    );
    descriptor.major_version = 1;
    descriptor.minor_version = 6;
    descriptor.event_range = 2;
    descriptor.error_range = 4;
    descriptor
}

/// The logical-display RANDR superset (C-X06-QUERY): C-115's read and
/// selection requests plus the host-mediated `SetScreenSize` (7),
/// `SetCrtcConfig` (21) and `SetOutputPrimary` (30).
pub fn randr_logical_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "RANDR",
        &[
            0, 4, 5, 6, 7, 8, 9, 10, 11, 15, 20, 21, 22, 23, 25, 27, 28, 30, 31, 42,
        ],
        ExtensionKind::Randr,
    );
    descriptor.major_version = 1;
    descriptor.minor_version = 6;
    descriptor.event_range = 2;
    descriptor.error_range = 4;
    descriptor
}

/// Xinerama 1.1, advertised only by the logical-display profile
/// (C-X06-QUERY).  It has no events or error codes.
pub fn xinerama_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("XINERAMA", &[0, 1, 2, 3, 4, 5], ExtensionKind::Xinerama);
    descriptor.major_version = 1;
    descriptor.minor_version = 1;
    descriptor
}

/// The standard MIT-SHM 1.2 SysV subset (C-128, C-129).  `Completion` is
/// relative event 0 and `BadSeg` relative error 0; `AttachFd` and
/// `CreateSegment` stay outside the admitted set.
pub fn shm_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("MIT-SHM", &[0, 1, 2, 3, 4, 5], ExtensionKind::Shm);
    descriptor.major_version = 1;
    descriptor.minor_version = 2;
    descriptor.event_range = 1;
    descriptor.error_range = 1;
    descriptor
}

/// MIT-SHM with the `shm_fd` tier's `AttachFd` (6) and `CreateSegment` (7)
/// minors.  The version reply stays 1.2: the FD tier is not advertised
/// through it.
pub fn shm_fd_extension() -> ExtensionDescriptor {
    let mut descriptor =
        ExtensionDescriptor::new("MIT-SHM", &[0, 1, 2, 3, 4, 5, 6, 7], ExtensionKind::Shm);
    descriptor.major_version = 1;
    descriptor.minor_version = 2;
    descriptor.event_range = 1;
    descriptor.error_range = 1;
    descriptor
}

/// The XInput 2.0 single-seat subset (C-173, C-174).  It reports 2.0 rather
/// than the locked XML's 2.4, reserves no ordinary event codes because every
/// record travels as a Generic Event, and claims the five contiguous errors
/// `BadDevice` through `BadClass`.
pub fn xinput_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "XInputExtension",
        &[1, 40, 42, 45, 46, 47, 48, 51, 52, 59],
        ExtensionKind::XInput,
    );
    descriptor.major_version = 2;
    descriptor.minor_version = 0;
    descriptor.event_range = 0;
    descriptor.error_range = 5;
    descriptor
}

/// The XInput 2.3 cooked-input subset for the ABI v2 `xi2_modern` profile.
/// `xi2_modern` adds the touch/scroll classes, passive grabs and `XIAllowEvents`;
/// Raw event masks remain refused.
pub fn xinput_modern_extension() -> ExtensionDescriptor {
    let mut descriptor = ExtensionDescriptor::new(
        "XInputExtension",
        &[1, 40, 42, 45, 46, 47, 48, 51, 52, 53, 54, 55, 59],
        ExtensionKind::XInput,
    );
    descriptor.major_version = 2;
    descriptor.minor_version = 3;
    descriptor.event_range = 0;
    descriptor.error_range = 5;
    descriptor
}

/// A descriptor with its allocated wire identity.
#[derive(Clone, Debug)]
pub struct RegisteredExtension {
    pub descriptor: ExtensionDescriptor,
    pub major_opcode: u8,
    /// First ordinary event code (64-127), or `None` when the extension has no
    /// event range.
    pub event_base: Option<u8>,
    /// First error code (128-255), or `None` when the extension has no error
    /// range.
    pub error_base: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    Sealed,
    EmptyName,
    DuplicateName(String),
    DuplicateRequestMinor { name: String, minor: u8 },
    EventRangeTooLarge { name: String, range: u8 },
    ErrorRangeTooLarge { name: String, range: u8 },
    IncompleteImplementation { name: String },
    MajorOpcodesExhausted,
    EventRangesExhausted { name: String },
    ErrorRangesExhausted { name: String },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sealed => write!(f, "extension registry is sealed"),
            Self::EmptyName => write!(f, "extension name is empty"),
            Self::DuplicateName(name) => write!(f, "duplicate extension name `{name}`"),
            Self::DuplicateRequestMinor { name, minor } => {
                write!(f, "extension `{name}` repeats request minor {minor}")
            }
            Self::EventRangeTooLarge { name, range } => {
                write!(f, "extension `{name}` event range {range} exceeds 64")
            }
            Self::ErrorRangeTooLarge { name, range } => {
                write!(f, "extension `{name}` error range {range} exceeds 128")
            }
            Self::MajorOpcodesExhausted => write!(f, "major opcodes 128-255 are exhausted"),
            Self::EventRangesExhausted { name } => {
                write!(f, "ordinary event range 64-127 is exhausted for `{name}`")
            }
            Self::ErrorRangesExhausted { name } => {
                write!(f, "error range 128-255 is exhausted for `{name}`")
            }
            Self::IncompleteImplementation { name } => {
                write!(f, "extension `{name}` has no complete request handler")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// Registration table. `seal` fixes every allocation; a sealed table accepts
/// no further registration, so live connections never see a changed layout.
#[derive(Clone, Debug, Default)]
pub struct ExtensionRegistry {
    entries: Vec<RegisteredExtension>,
    sealed: bool,
}

impl ExtensionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_sealed(&self) -> bool {
        self.sealed
    }

    /// Register one complete implementation. Name and request-minor validity
    /// are checked immediately; range capacity is checked by `seal`.
    pub fn register(&mut self, descriptor: ExtensionDescriptor) -> Result<(), RegistryError> {
        if self.sealed {
            return Err(RegistryError::Sealed);
        }
        if descriptor.name.is_empty() {
            return Err(RegistryError::EmptyName);
        }
        if self
            .entries
            .iter()
            .any(|entry| entry.descriptor.name == descriptor.name)
        {
            return Err(RegistryError::DuplicateName(descriptor.name));
        }
        let mut minors = descriptor.request_minors.clone();
        minors.sort_unstable();
        if let Some(window) = minors.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(RegistryError::DuplicateRequestMinor {
                name: descriptor.name,
                minor: window[0],
            });
        }
        if descriptor.event_range > 64 {
            return Err(RegistryError::EventRangeTooLarge {
                name: descriptor.name,
                range: descriptor.event_range,
            });
        }
        if descriptor.error_range > 128 {
            return Err(RegistryError::ErrorRangeTooLarge {
                name: descriptor.name,
                range: descriptor.error_range,
            });
        }
        self.entries.push(RegisteredExtension {
            descriptor,
            major_opcode: 0,
            event_base: None,
            error_base: None,
        });
        Ok(())
    }

    /// Fix bytewise name order and every wire allocation. This is the only
    /// point where allocation can fail for capacity.
    pub fn seal(&mut self) -> Result<(), RegistryError> {
        if self.sealed {
            return Err(RegistryError::Sealed);
        }
        self.entries.sort_by(|left, right| {
            left.descriptor
                .name
                .as_bytes()
                .cmp(right.descriptor.name.as_bytes())
        });
        let mut event_cursor = 64u16;
        let mut error_cursor = 128u16;
        for (index, entry) in self.entries.iter_mut().enumerate() {
            let major = 128u16 + index as u16;
            if major > 255 {
                return Err(RegistryError::MajorOpcodesExhausted);
            }
            entry.major_opcode = major as u8;
            if entry.descriptor.event_range > 0 {
                let end = event_cursor + entry.descriptor.event_range as u16;
                if end > 128 {
                    return Err(RegistryError::EventRangesExhausted {
                        name: entry.descriptor.name.clone(),
                    });
                }
                entry.event_base = Some(event_cursor as u8);
                event_cursor = end;
            }
            if entry.descriptor.error_range > 0 {
                let end = error_cursor + entry.descriptor.error_range as u16;
                if end > 256 {
                    return Err(RegistryError::ErrorRangesExhausted {
                        name: entry.descriptor.name.clone(),
                    });
                }
                entry.error_base = Some(error_cursor as u8);
                error_cursor = end;
            }
        }
        self.sealed = true;
        Ok(())
    }

    pub fn extensions(&self) -> &[RegisteredExtension] {
        &self.entries
    }

    /// Exact name-byte match (C-10).
    pub fn find_name(&self, name: &[u8]) -> Option<&RegisteredExtension> {
        self.entries
            .iter()
            .find(|entry| entry.descriptor.name.as_bytes() == name)
    }

    pub fn find_opcode(&self, opcode: u8) -> Option<&RegisteredExtension> {
        self.entries
            .iter()
            .find(|entry| entry.major_opcode == opcode)
    }
}

/// A sealed registry carrying only `LIBXSERVER-TEST`.
pub fn test_registry() -> ExtensionRegistry {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(test_extension())
        .expect("test descriptor is valid");
    registry.seal().expect("test registry fits");
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    /// XFIXES assigns ordinary event codes 0 (`SelectionNotify`) and 1
    /// (`CursorNotify`); the registry must reserve both slots (C-9, C-72).
    const XFIXES_PROTOCOL_EVENT_CODES: u8 = 2;

    fn sealed(enabled: u32) -> ExtensionRegistry {
        let mut registry = ExtensionRegistry::new();
        for descriptor in crate::profile::select(enabled).expect("selection is linked") {
            registry
                .register(descriptor)
                .expect("descriptor is complete");
        }
        registry.seal().expect("profile ranges fit");
        registry
    }

    #[test]
    fn xfixes_extension__reserves_both_protocol_event_codes() {
        assert_eq!(xfixes_extension().event_range, XFIXES_PROTOCOL_EVENT_CODES);
    }

    #[test]
    fn sealed_profile__starts_xkeyboard_after_both_xfixes_codes() {
        let registry = sealed(crate::profile::ENABLED_XFIXES_DAMAGE | crate::profile::ENABLED_XKB);
        let xfixes_base = u16::from(
            registry
                .find_name(b"XFIXES")
                .and_then(|extension| extension.event_base)
                .expect("XFIXES reserves an event slot"),
        );
        let xkb_base = u16::from(
            registry
                .find_name(b"XKEYBOARD")
                .and_then(|extension| extension.event_base)
                .expect("XKEYBOARD reserves an event slot"),
        );
        assert_eq!(
            xkb_base,
            xfixes_base + u16::from(XFIXES_PROTOCOL_EVENT_CODES),
            "XKEYBOARD must start after both XFIXES event codes"
        );
    }
}
