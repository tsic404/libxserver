# libxserver

An embeddable X11 server for Linux compositors, written in Rust and exposed to
the host through a C ABI. The default profile serves the X11 core protocol
without depending on Xorg, Xwayland, libxcb, or a Wayland runtime.

This repository contains the reproducible generator and its wire-byte proof,
the minimal X11 core session and the native `xeyes` 1.3.1 startup subset. The
core session runs over local Unix streams: two client byte orders, one root,
resources and window tree, software fills and read-back, disconnect cleanup,
and explicit extension registration. The `libxserver.so` C ABI provides host
surfaces and CPU frame leases, popup input and seat cancellation, and a
headless C test host, while a real wlroots compositor example embeds the
library through the C ABI and runs native Wayland clients together with X11
clients in one scene inside a clean nested session. Version 2 of `xsv_config`
lets a host select extension profiles per instance; the default stays
core-only, and the standard XC-MISC 1.1 profile provides its XID grants over
the same artifact. Depth-1 bitmaps support `XYBitmap` read-back and arc fills,
plus the standard SHAPE 1.1 profile with client regions, effective
clip/input, notifications, and shape-aware frames. The standard RENDER 0.11
subset covers picture formats, per-owner pictures with clips, software
compositing and trapezoid coverage, depth-8/32 pixmaps, and RENDER writes in
host frames. The standard XFIXES 2.0 subset with `SelectSelectionInput`,
`SetGCClipRegion` and DAMAGE 1.1 on one paired profile makes selection
ownership changes and retirement reach subscribing windows as
`SelectionNotify`, installs region-defined GC clip snapshots that restrict
covered destination drawing, and produces owner-scoped `DamageNotify` reports
at four levels from committed writes. The restricted Generic Event envelope
and the Present 1.0 software copy subset on the paired profile provide
version negotiation, `SelectInput`, `PresentPixmap`, `NotifyMSC`,
`QueryCapabilities`, the four Present events, software MSC/UST, and
XFIXES/DAMAGE-linked pixel commits with no display feedback. The XKEYBOARD
1.0 read subset provides one static single-group
keyboard, map, name, control, compatibility and indicator reads, committed
`GetState` snapshots, and `StateNotify` for clients that select it.
The input tooling addendum adds the fixed core keyboard reads
(`GetModifierMapping` and `GetKeyboardMapping`), the opt-in XTEST 2.1 input
tooling subset, and the combined XKEYBOARD group lock the tooling needs. The
default-map color addendum adds bounded `AllocColor`/`AllocNamedColor` over
the C-60 TrueColor visual and the XKB `KTLevelNames` read.

The startup subset adds atom and property requests, the depth-1 `XYPixmap`
upload, startup window attributes, `ClearArea`, `MapSubwindows`, default-map
color queries, the `Expose`/`PropertyNotify` timing an unchanged Xt
application needs, and the core pixmap depths 4, 8 and 32 those clients probe.

## Status

- One locked upstream `xcb-proto` release is the only protocol description.
- A generator owned by this project emits server codecs and dispatch metadata.
- Generated codecs are checked against independent X11 wire records in both
  client byte orders.
- The acceptance crate runs real local clients through setup, framing, selected core
  requests, `InputOnly`/`InputOutput` window behavior, software drawing and
  `GetImage` read-back, and default close-down cleanup.
- Extension registration is explicit and sealed before service, and only
  complete handlers are served. `xsv_config` version 2 selects a profile with
  `enabled_extensions`: `0` is core-only, unknown bits and selections this
  artifact does not link return `XSV_INVALID`. Version 1 records keep their v0
  behavior. The default profile advertises no extension; the test build
  registers `LIBXSERVER-TEST` with its `Echo32` request.
- The `xc-misc` profile registers the standard `XC-MISC` extension:
  `GetVersion` reports 1.1, `GetXIDRange` and `GetXIDList` return IDs from the
  connection's setup allocation, and grants are bounded per connection and by
  the configured output size.
- Every profile advertises depths 1, 4, 8 and 32 alongside the depth-24 root,
  one format each and no extra visuals. Depth-1 pixmaps accept
  `PolyFillRectangle`/`PolyFillArc` and read back as `XYBitmap`; depths 4, 8
  and 32 accept solid `PolyFillRectangle` and read back as `ZPixmap`, which
  also stays available at depth 24.
- The startup subset serves atoms, window properties with `PropertyNotify`,
  `GetProperty`, the depth-1 `XYPixmap` upload, the `ClearArea` /
  `MapSubwindows` / `Expose` visibility sequence, and default-map color
  queries; the unit cases live in `tests/native_startup.rs`.
- The core startup requests are served in every profile:
  `GetWindowAttributes`, `DeleteProperty` with `Deleted` notifications, and
  the void `GrabServer`/`UngrabServer` pair; the unit cases live in
  `tests/core_startup_requests.rs`.
- Selection ownership is served in every profile: `SetSelectionOwner` applies
  the timestamp rule, sends `SelectionClear` to a replaced or cleared owner
  and retires ownership with the owner window or its connection;
  `GetSelectionOwner` reports the committed owner, and `ConvertSelection`
  routes a `SelectionRequest` to the live owner or answers property `None`
  when unowned. Payloads stay opaque: the server neither transcodes nor
  persists them. The unit cases live in `tests/selection_ownership.rs` and
  `tests/selection_conversion.rs`.
- `QueryBestSize` (97) is served in every profile: `LargestCursor` caps
  each axis at the setup screen size, while `FastestTile` and
  `FastestStipple` echo the requested dimensions; the unit cases live in
  `tests/query_best_size.rs`.
- `QueryTree` (15) is served in every profile: the reply carries the root,
  the window's parent (`None` on the root) and its immediate children in
  bottom-to-top order, with unmapped and `InputOnly` windows listed and
  host surfaces absent; a non-window XID is `BadWindow`; the unit cases
  live in `tests/query_tree.rs`.
- `CreateWindow` accepts the `CWSaveUnder` hint with either X11 boolean and
  `GetWindowAttributes` reports it, defaulting to `False`; the hint saves no
  pixels, and an invalid boolean is `BadValue` and creates no window; the unit
  cases live in `tests/save_under.rs`.
- The glyph requests draw A8 glyph sets uploaded with padded rows and
  metrics-only advances; an empty set, `FreeGlyphSet` and owner disconnect
  retire the storage charge. The isolated codec and placement rules are unit
  tests beside `crates/xserver-wire/src/glyph.rs` and
  `crates/xserver-core/src/glyph.rs`; the headless technical cases live in
  `tests/glyph_requests.rs`.
- The GTK4 software presentation and close-time seat and window errors
  hold on the `render` profile: packed depth-24 uploads reach a live host
  frame, an inactive seat refuses `SetInputFocus` with `BadImplementation`,
  and a retired window answers `ChangeWindowAttributes` with `BadWindow`; the
  headless technical cases live in `tests/cairo_seat.rs`.
- The core font requests are served in every profile: `OpenFont`,
  `CloseFont` and `QueryFont` over a shipped public-domain bitmap catalog
  (`fixed`, `8x13`, `7x13bold`, `cursor` and XLFD `*`/`?` patterns),
  `ListFonts`, glyph cursors, and `PolyText8`/`ImageText8` with glyph
  advances and image-text backgrounds; the unit cases live in
  `tests/core_fonts.rs`.
- Core bitmap `CreateCursor` (93) is served in every profile: a live depth-1
  source pixmap and an optional same-size depth-1 mask (the source may mask
  itself) become one retained cursor image, colors are ignored, and hotspots
  are unsigned inclusive `CARD16` offsets, so a 1×1 source takes `(1,1)`.
  `BadPixmap`, `BadMatch`, `BadIDChoice` and `BadAlloc` follow C-215 and leave
  the ID free; the wire cases live in `tests/drawing_requests.rs` and the
  image, hotspot and budget observations in the module fixtures.
- `GetPointerMapping` (117) is served in every profile and reports the
  single seat's identity button map, buttons 1 through 5 to themselves;
  the read changes no state and emits no event; the unit cases live in
  `tests/pointer_mapping.rs`.
- `GetKeyboardMapping` (101) and `GetModifierMapping` (119) are served in
  every profile: the keyboard read reports two core levels per keycode over
  the fixed 8-255 range with `NoSymbol` for absent slots, and the modifier
  read reports the eight fixed rows with two keycodes per modifier; both
  reads change no state and emit no event, and the corresponding writes stay
  out; the unit cases live in `tests/keyboard_mapping.rs`.
- The GTK3 probe closure is served in every profile: `GetAtomName`,
  `SendEvent` for `ClientMessage` formats 8/16/32 and the ICCCM withdrawal
  notice, `TranslateCoordinates`, `CopyArea` with window sources, exposure
  and DAMAGE reporting, and client colormaps with `CreateColormap`,
  `QueryColors`, `CWColormap` window binding and `FreeColormap` retirement;
  the unit cases live in `tests/probe_core_requests.rs`.
- The `render` profile registers the standard `RENDER` 0.11 subset:
  `QueryVersion`, `QueryPictFormats`, `CreatePicture`, `ChangePicture`,
  `SetPictureClipRectangles`, `FreePicture`, `Composite`, `Trapezoids`,
  `CreateGlyphSet`, `FreeGlyphSet`, `AddGlyphs`, `FreeGlyphs`,
  `CompositeGlyphs8`, `CompositeGlyphs16`, `FillRectangles`, `CreateCursor`,
  `SetPictureTransform`, `SetPictureFilter`, `CreateSolidFill` and
  `CreateLinearGradient`, with A1/A8/XRGB24/ARGB32 formats, depth-8/32
  pixmaps, bounded Picture transforms, the two-stop gradient source,
  `Src`/`Over` compositing, and owner-scoped A8 glyph sets drawn with `Over`.
- The `shape` profile registers the standard `SHAPE` 1.1 extension: client
  bounding/clip/input regions, effective clipping of frames and pointer hits,
  per-connection `ShapeNotify`, and protocol-ordered rejection of invalid
  edits.
- The `xfixes_damage` profile registers XFIXES and DAMAGE together: owned
  region values, pixman-domain geometry, snapshot GC clips, and DAMAGE
  monitors whose reports follow committed writes rather than host frames.
- The `present` profile requires `xfixes_damage` and registers the Generic
  Event Extension and Present 1.0 together: both version queries cap at 1.0,
  the three live event selections drive `ConfigureNotify`, `CompleteNotify`
  and `IdleNotify` at type 35, and `PresentPixmap` commits the admitted
  pixmap through XFIXES regions and child/SHAPE clipping on the synthetic
  60 Hz clock. Completions never wait for host frames or lease returns, and
  other Generic Event users stay absent.
- The GPU tiers (`dri3_dmabuf` and `present_timeline`) are created only
  through `xsv_create_gpu_v2` with an explicit render-node authorization:
  DRI3 1.2/1.4 and Present 1.2/1.4 wire subsets, `BUFFER=8` immutable GPU
  snapshots with canonical damage, SYNC 3.1 parked `Await`/`AwaitFence`,
  kernel-length GPU budget accounting, and on-demand full-damage CPU `FRAME`
  fallback. Physical flip and vblank evidence stays with the host; software
  `FRAME=9` remains the fallback when no GPU profile is selected.
- The `xkb` profile registers the XKEYBOARD 1.0 read subset: twelve admitted
  requests over one fixed device 3, the core-keyboard identity read, a static
  group-1 map and modifier table, names in the shared atom table, committed
  state reads, and selected `StateNotify`; write requests and other excluded
  minors return `BadRequest`.
- `GetModifierMapping` (119) and `GetKeyboardMapping` (101) are served in
  every profile: the fixed eight-pair modifier map and two level-ordered
  symbols per keycode over 8–255, readable before the seat is active, with the
  setters still `BadRequest`; the unit cases live in
  `tests/keyboard_mapping.rs`.
- `AllocColor` (84) and `AllocNamedColor` (85) are served in every profile on
  the setup default map: numeric components round to the nearest eight-bit
  channel and named colors come from the locked X.Org rgb 1.1.0 table with
  ASCII case folding; neither request reserves a cell or XID, and the default
  map's `QueryColors` still rejects an allocated pixel; the unit cases live in
  `tests/color_allocation.rs`.
- The `xtest` profile registers the XTEST 2.1 subset: `GetVersion` reports 2.1
  and `FakeInput` commits one immediate core key, button or clamped motion
  event through the same seat authority, focus, grabs and state as host input,
  with duplicate presses and unmatched releases ignored; with `xkb` also
  selected the fixed-group `LatchLockState` is admitted as a void no-op. The
  unit cases live in `tests/xtest_extension.rs`.
- The `randr` profile registers the RANDR 1.6 static read subset: seventeen
  admitted requests over one fixed output, CRTC, mode and monitor derived from
  the configured root, `X11-1` in the shared atom table, negotiated framing up
  to 1.6, and no display control or events; the other 28 minors return
  `BadRequest`.
- The `shm` profile registers MIT-SHM 1.2 over SysV segments shared with the
  server UID: `QueryVersion`, `Attach`, `Detach`, `PutImage`, `GetImage` and
  `CreatePixmap`, one `Completion` event, owned segment lifetime across detach
  and disconnect, and packed core `PutImage` at depths 4, 8, 24 and 32;
  `AttachFd`, `CreateSegment` and unknown minors return `BadRequest`.
- The library exports the ten C ABI entry points from `libxserver.so`. A compositor
  adopts connected nonblocking Unix streams, polls the borrowed descriptor,
  dispatches a bounded work budget, and drains versioned surface and frame
  events. Mapped root children get opaque surface identities; frames are
  immutable B, G, R, X CPU leases returned with `xsv_frame_done`.
- The example in `example/` is a real small compositor (wlroots 0.20.2, adapted from
  upstream `tinywl`, MIT) that embeds `libxserver.so`, presents native and X11
  surfaces in one scene, routes real seat input, and produces the real-compositor
  UAT evidence (TC-34, TC-35: presented frames, focus/stacking trace, lease reclamation).

The frozen v0 design is
[`tsic/libxserver-design`](https://gitea.tsic.top/tsic/libxserver-design) at
commit `12caf1df061affab8c1f07a95901afa9412570f2` (`01-scope`, `02-contracts`,
`03-acceptance`, and `ADR-001`). Its generator proof covers C-1–C-3 and
AC-1–AC-5 (TC-1–TC-10); the minimal core session covers C-4–C-13 and
AC-6–AC-11 (TC-11–TC-19); the headless C host covers C-14–C-27 and
AC-12–AC-19 (TC-20–TC-33); and the real-compositor example covers
AC-20–AC-21 (TC-34, TC-35). The profile-selection and XC-MISC addenda are
pinned to the same repository at
`10844118a97ec01be3ec9016714d5e82c8173d3a` (C-32–C-35; AC-22–AC-31;
ADR-002). The bitmap and SHAPE 1.1 addendum is pinned at
`186f107c2042c2cd523e1f7795ddcef7c1d6a021`
(C-36–C-46; AC-32–AC-42, AC-44–AC-49; TC-54–TC-78). The XFIXES and DAMAGE
addendum is pinned at
`d7db6e81491f9d8d5061ca698218f126d934ce02` (C-72–C-84; AC-73–AC-84;
TC-121–TC-142). The native `xeyes` startup addendum is pinned at
`536cd848ddf887a233808458c093331e43ed34f4` (C-47–C-57; AC-43,
AC-50–AC-55; TC-70, TC-79–TC-86), ADR-003 landed at
`6aed8215a645762276f75bb0717f2c4740eca8eb` (C-13, C-36–C-37, C-60–C-61;
AC-62, AC-85–AC-86; TC-104, TC-143–TC-144), and the core startup addendum
is pinned at `806d9e61c70badf542ec70393ab7722d22823776` (C-138–C-141;
AC-138–AC-142). The RANDR 1.6 addendum is pinned at
`9180b0d3d1cb800dd37004ef54394b36321ee271` (C-114–C-125; AC-113–AC-124). The
core keyboard and XTEST addendum is pinned at
`0407d9ffd73e874a681c9a8425161d6811108366` (C-179–C-186; AC-187–AC-193;
TC-294–TC-304), and the default-map color addendum at
`91236c74769d21b317abb4e2830a84175a6d06c2` (C-93, C-187–C-189;
AC-194–AC-196; TC-305–TC-307), and the calculator core addendum at
`55d1b24d1ceaf770a5d3807b1eb017051391eb55` (C-190–C-197; AC-197–AC-202;
TC-308–TC-314), and ADR-011 wide DAMAGE (accepted) at
`5bf9e3da8452df2fb8db383c9249f46805728a32` (C-73, C-74, C-76, C-79–C-83,
C-195; AC-76, AC-78–AC-79, AC-201; TC-313, TC-326–TC-328). The
declared and locked wire subset is
[`docs/protocol-subset.md`](docs/protocol-subset.md); the public C header is
[`include/libxserver.h`](include/libxserver.h).

## Locked protocol input

The build input is the unmodified upstream release **xcb-proto 1.17.0**:

- Source: <https://xcb.freedesktop.org/dist/xcb-proto-1.17.0.tar.xz>
- Tarball SHA-256:
  `2c1bacd2110f4799f74de6ebb714b94cf6f80fb112316b1219480fd22562148c`
- Vendored files: `vendor/xcb-proto-1.17.0/`
- Per-file integrity lock: `lock/xcb-proto-1.17.0.sha256`

Default-map color names come from the unmodified X.Org **rgb 1.1.0** release
(<https://www.x.org/releases/individual/app/rgb-1.1.0.tar.xz>), vendored under
`vendor/rgb-1.1.0/` with `lock/rgb-1.1.0.sha256`. The binary embeds that table,
so neither host files nor locale affect a lookup.

The shipped Symbol face is `symb12.bdf` from the unmodified X.Org
**font-adobe-75dpi 1.0.4** release
(<https://www.x.org/releases/individual/font/font-adobe-75dpi-1.0.4.tar.xz>),
vendored with its notices under `vendor/font-adobe-75dpi-1.0.4/` and
`lock/font-adobe-75dpi-1.0.4.sha256`. The catalog embeds its metrics and ink
rows, so no host font or scaling participates.

The generator verifies every locked file before reading it and fails on any
mismatch. `<import>` elements resolve only inside the locked release, so
generation is offline and independent of the build location. Upstream XML is
never modified.

The separate extension inputs are `extensions/libxserver-test.xml` and the
vendored `vendor/xcb-proto-1.17.0/src/xc_misc.xml`, `shape.xml`, `render.xml`,
`xfixes.xml`, `damage.xml`, `ge.xml`, `present.xml`, `xkb.xml`, `randr.xml`,
and `shm.xml`; all use the same
upstream schema, and selection entries are qualified by extension name when a
request name appears in more than one input.
`codegen/selection.txt` names the core and extension requests to emit plus the
explicit multi-reply terminator policy.

## Build and test

Requirements: a Rust toolchain, `cargo`, and a C compiler (`cc`) for the
host. The XFIXES/DAMAGE acceptance tests also use the pixman development
package as an independent region oracle; pixman is never linked into the
library. The library itself has no external crates and no system X11, XCB, Xorg,
or Wayland development packages. The example compositor separately needs wlroots 0.20.2
plus Wayland, xkbcommon and pixman development packages, and the UAT needs
weston 15.0.1 as the nested-session parent; see `example/deps.lock`.

The XCB grant fixture (TC-47) additionally needs the libxcb development headers; they
are client-side test inputs, not runtime dependencies of the library.

```sh
cargo build --workspace
cargo test --workspace      # framework tests
tests/acceptance/run-all.sh # build + framework tests + headless C-host carriers
```

Two kinds of checks cover the same contracts and are reported separately.
Isolated unit tests live in `#[cfg(test)]` modules beside the code — request
codecs in `crates/xserver-wire` and pure placement, coverage and clipping rules
in `crates/xserver-core` — and need no server, socket or host. Shipped C host
modules keep the synchronous reply wait's policy in `example/src/host-wait.h`;
`tests/unit/run.sh` checks that policy and runs the shipped wait loop with
supplied poll and pump rounds, again without a library, host loop or
application.
The acceptance cases under `crates/acceptance/tests/` are headless technical
tests: each opens a real `UnixStream`, completes setup and drives the dispatch
loop (some also drive the embedded host) to observe wire results. Passing one
does not stand in for the other, and both run in `cargo test --workspace`.

Framework assertions are under `crates/acceptance/tests/`.
Each test is named for its observable result and keeps the design TC in a
comment. Filter one case with, for example:

```sh
cargo test -p acceptance get_geometry_request_reply
```

The headless C-host cases remain per-case executable carriers because they
install the built `libxserver.so`, compile `tests/c/xsv_host.c` independently
against the public header, and run one scenario per case with no Wayland
session. The SHAPE 1.1 UAT carrier (`TC-78`) additionally builds `x11-app` and its
`xsv_shape_demo` host to drive the SHAPE demo end to end. The RENDER 0.11 UAT carrier
(`TC-119`) builds `x11-app --render-demo` and its `xsv_render_demo` host to
compare the blue and drawn frames with X11 read-back, then restarts the demo on
the default profile. `run-abi.sh` runs them all; each case is also executable
on its own:

```sh
tests/acceptance/core-session/run.sh
```

The real-compositor UAT runs separately because it needs a nested Wayland
session:

```sh
make -C example check-deps
tests/acceptance/native-and-x11-scene/run.sh
tests/acceptance/delayed-presentation-recovery/run.sh
```

See `example/README.md` for the architecture and the pinned upstream inputs.

## Packaging

`PKGBUILD` builds the installable `xserver-abi` Arch Linux package (shared
library and public C header) with `makepkg` from the same release build;
`scripts/build-package.sh` builds it with a signed provenance record and
`scripts/build-signed-repo.sh` publishes the signed repository with release
metadata. The release version comes from `crates/xserver-abi/Cargo.toml`, and
`PKGBUILD` refuses to build while the two disagree. Building, signing,
installing from the repository, in-place upgrade from the 0.1.0 compatibility
base and rollback are described in [`docs/packaging.md`](docs/packaging.md);
the ABI v2 D host fixture lives in
[`verification/x11-modern-d-host/`](verification/x11-modern-d-host/); the
standalone bare DRM/KMS host for X03 physical output evidence lives in
[`verification/x11-modern-gpu-host/`](verification/x11-modern-gpu-host/); the
standalone host driving two real X11 applications through local `PRIMARY` and
`CLIPBOARD` copy/paste for X07 U evidence lives in
[`verification/x11-modern-x07-host/`](verification/x11-modern-x07-host/). The
standalone connection-origin host for TC-V2-ORIGIN D/U evidence lives in
[`verification/x11-modern-origin-host/`](verification/x11-modern-origin-host/).

## Regenerating the codecs

`crates/xserver-wire/src/generated/` is checked in so consumers do not need the
generator at build time. Regenerate it with:

```sh
cargo run --offline -p xcbproto-gen
```

The generator test regenerates twice in separate clean locations, compares the
artifacts byte for byte, and checks them against the checked-in copy. The
`ListExtensions` reply is written by the extension registry because the
upstream schema expresses it as a list of variable-length `STR` records; the
`GetImage` reply data is a rest-of-frame byte list from the same schema.

## Layout

```text
crates/xcbproto-gen/     upstream XML reader, validator, deterministic emitter
crates/xserver-wire/     generated codecs plus hand-written framing/envelopes
crates/xserver-core/     sessions, resources, drawing, extension registry,
                         embedded surfaces, frames, and seat input
crates/xserver-abi/      the `libxserver.so` C ABI
include/libxserver.h     public declarations, records, and numeric values
crates/acceptance/       headless framework tests and the C-host driver
tests/c/xsv_host.c       headless C host for abort, frames, and input
example/                 real wlroots compositor host and its UAT clients
tests/acceptance/        headless per-case carriers and real-compositor UAT carriers
docs/                    declared protocol subset and behavior notes
vendor/                  unmodified locked xcb-proto 1.17.0 input
extensions/              separate extension XML input
codegen/selection.txt    selected definitions and stream policy
```

Generated codecs validate lengths, alignment, counts, and switch layout. They
do not authorize requests: resource lookup, value rules, and state changes stay
in hand-written layers, as required by C-3. Instance calls use one owner thread
without callbacks or re-entry; no call waits for peer I/O, a host acknowledgment,
or GPU work.

## License

Not selected yet. The project owner decides; upstream `xcb-proto` licensing is
preserved in `vendor/xcb-proto-1.17.0/COPYING`.
