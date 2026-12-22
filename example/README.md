# Real compositor example

`example/` is a small but real Wayland compositor used as the real compositor host. It is a
genuine compositor built on wlroots 0.20.2, not a test double:

- run nested inside another Wayland session (a real Wayland client itself),
- with a real output, real scene graph, real seat/cursor input path,
- embedding `libxserver.so` in-process through the public C ABI,
- presenting native Wayland clients and X11 clients in one scene.

The window-management scaffolding is adapted from wlroots' `tinywl` example
(MIT); see [`UPSTREAM.md`](UPSTREAM.md) for the pinned source revision and
license. Everything X11-specific, plus the UAT clients and instrumentation, is
original to this repository. The library itself gains no Xorg, Xwayland,
libxcb or Wayland build/runtime dependency: the example is a separate build
that only links `-lxserver`.

## What it does

- Owns a Unix listening socket and adopts connected X11 clients with
  `xsv_adopt_client` (the default ABI v1 host).  With `--profiles` it creates
  an ABI major 2 instance through `xsv_create_v2`, adopts with
  `xsv_adopt_client_v2` and polls the v2 event stream.  With
  `xwm_icccm_ewmh` its host connection is a real `XSV_CLIENT_XWM` role client
  (empty-auth Setup) that owns `WM_S0`, `_NET_WM_CM_S0`, the seven protected
  root properties and root `SubstructureRedirect`; the v2 pump accepts every
  delivered `WINDOW_REQUEST` through `xsv_resolve_window_v2`, parking a
  `XSV_V2_LIMIT` decision until the queue drains and retrying it with the
  original request ID.
- With `randr_logical` the host owns the logical-display policy for the
  nested output: it submits a two-output topology through
  `xsv_submit_topology_v2`, answers `DISPLAY_CONFIG_REQUEST` through
  `xsv_resolve_display_config_v2` (reject or accept the client's candidate),
  and re-places a fullscreen X11 window when the active output changes.  A
  primary-only change keeps the window on its still-active output; removing
  or reshaping an active output invalidates pending frames so they settle as
  `DROPPED` instead of `PRESENTED`.  The `--control-fifo` commands let the UAT
  operator drive the host side.  When no output is active the host drops
  frames and refuses ordinary input while preserving the root and the window
  mapping.
- Polls the borrowed `xsv_poll_fd()` descriptor together with the Wayland event
  loop (never reads or closes it), dispatches a bounded budget and drains the
  versioned events.
- Turns `UPSERT`/`FRAME`/`HIDE`/`DESTROY` (v1) or
  `SURFACE_UPSERT`/`FRAME=9`/`SURFACE_HIDE`/`SURFACE_DESTROY` (v2) into
  `wlr_scene` nodes. Frame pixels are wrapped in a read-only `wlr_buffer`
  backed directly by the immutable lease; the ARGB profile frame is reported
  to the scene as `DRM_FORMAT_ARGB8888` so premultiplied alpha blends. When
  the scene drops the buffer the lease is returned with `xsv_frame_done` (v1)
  or `xsv_buffer_done_v2(token, outcome, -1)` (v2; a retired surface reports
  `STALE` on its first return). A `BUFFER=8` event on a GPU-less v2 instance is
  recorded as a host error and never presented.
- Routes real seat input: pointer motion/buttons over an X surface activate the
  X seat (`ACTIVATE`), are injected as root-space coordinates, and hand back to
  native surfaces with `DEACTIVATE`. Compositor-global shortcuts are handled
  before any routing and their keys are never injected into X11.
- With `xi2_modern` (ABI v2 profile bit 6) the host resolves
  `xsv_submit_host_input_v2` and `xsv_set_host_keymap_v2` from the loaded
  library, installs a two-group keymap (revision 1, group 0 `a/A` with Shift
  at keycode 50, group 1 `q` at keycode 38) and drives host input kinds 1–12 from the
  real wlroots seat: pointer motion/button, keyboard keys, smooth scroll
  quantized to 32.32 ticks, direct touch begin/update/end, device
  grant/revoke and host group changes. `--profiles` advertises `xi2_modern`
  and refuses it when the linked library lacks the host input symbols
  (`modern input unsupported`, trace `host_input_capability` `UNSUPPORTED`,
  non-zero exit)
  instead of publishing a fake host-input-ready profile. Hosts that still
  resolve the retired `xsv_submit_x05_input_v2` and `xsv_set_x05_keymap_v2`
  names see the same `UNSUPPORTED` result and must be rebuilt against the
  current header. Without `xi2_modern` the v1
  path and the other ABI v2 profiles are unchanged.
- Writes a JSON-lines trace (`--trace`) of surface/stacking/seat/routing
  transitions and, on `SIGUSR1`, captures the rendered output frame to
  `frame-N.ppm` through the compositor's normal render path.
- Provides the nested session's XSettings service from a host-owned X client:
  a live `_XSETTINGS_S0` manager selection whose settings window carries a
  readable `_XSETTINGS_SETTINGS` property (an empty settings list), which GTK
  and Qt resolve before reading any setting (C-166). `SIGUSR2` stops that
  owner; its selection then clears through the ordinary client-disconnect
  cleanup (C-163).

`--present-delay-ms N` holds presented X frames for N ms, including after the
surface is retired, which is what TC-35 exercises.

## Build

The library must already be built (`cargo build -p xserver-abi`), or the
`xserver-abi` package must be installed. Then:

```sh
make -C example check-deps
make -C example
# or build/link against the installed package paths:
make -C example clean all \
    XSV_INCLUDE=/usr/include/libxserver XSV_LIB=/usr/lib
```

`check-deps` requires exactly `wlroots-0.20` **0.20.2** and the pkg-config
modules listed in [`deps.lock`](deps.lock). Protocol bindings are generated by
`wayland-scanner` from the pinned XML in `protocol/`.

## Run

```sh
# inside an existing Wayland session
./example/xsv-compositor --socket=xsv-example --x11-socket=/tmp/xsv-X11 \
    --cookie=00112233445566778899aabbccddeeff --width=1024 --height=600 \
    --trace=trace.jsonl --capture-dir=frames
```

`--extensions` selects the advertised profile at runtime: `core` (default) or a
comma-separated list of `xc-misc`, `shape`, `render`, `xfixes-damage`, `present`,
`xkb`, `randr`, `shm`, `xi2`.  `present` also requires `xfixes-damage`.  The real-client
UAT carriers use it to run the same library with different extension sets.

`--profiles` selects the ABI major 2 host instead of v1.  The example hosts
`core_modern`, `xwm_icccm_ewmh`, `render_argb`, `xi2_modern`, `randr_logical`
and `shm_fd`
(for example `--profiles=core_modern,xwm_icccm_ewmh` or
`--profiles=core_modern,render_argb`; the GPU profiles are refused because this
host has no device for them).  `--max-pending-events` and `--max-windows` set
the v2 instance quotas and default to 128 and 64, matching previous carriers;
when `max_windows` is below 3 the host skips its one-window XSettings client
so small quotas stay available to X11 clients.  The v2 event trace uses
`"abi":2` records: `upsert` carries Surface ID, generation, XID and geometry;
`frame_v2` carries Surface ID, generation, XID, `frame_sequence`, format,
dimensions, stride, damage and the token; `window_request` and
`window_decision` carry the policy request ID, window identity, geometry and
decision status.  The default v1 path (`--extensions`, no `--profiles`) is
unchanged, and the two ABI versions never share events or leases.

With `randr_logical`, `--control-fifo PATH` creates a FIFO driven by the host
operator (`status`, `reject-next`, `remove-a`, `remove-b`, `restore-a`,
`primary-a`).  It refuses an existing path and only removes the FIFO this
instance created.  The host splits the nested output into logical output A
(primary) and B (secondary), submits that initial topology gen 2 before
serving clients, and traces `host_submit_topology`/`host_submit_result`,
`topology_changed`, `display_config_request`/`display_config_decision` and
`fullscreen_place`.  A rejected primary change leaves the committed layout
untouched; removing A moves a fullscreen window to B, removing B enters the
no-active state (root and mapping preserved, frames dropped, input `BUSY`) and
restoring A puts the same window back fullscreen on A.

With `xi2_modern`, `--control-fifo PATH` adds host-side input operator commands
for the UAT carrier: `input-status` prints the keymap revision and current
grants (with an optional tag), `input-reload-keymap` installs revision N+1
with the same two groups and resets the group state, `input-set-group <n> [latch]` submits a lock or latch
`SET_GROUP`, `input-grant` grants any missing slave roles, `input-revoke <role>`
`[grant-id]` and `input-regrant <role> [ordinal]` retire and re-grant a role
(or one source of a role) with a strictly larger device ID, and
`lock`/`unlock`/`seat-switch` retire the active seat and its
slaves, then re-grant fresh IDs on unlock or the next seat activation.  Each
command traces a `host_control` record with its status.  This example host has
no real lock screen or seat manager: `lock`, `unlock` and `seat-switch` model
the same seat barrier the library applies to host deactivate/activate, so the
UAT can prove that held and late input from a retired generation is not
replayed.

`--x11-above-native` is a UAT stacking policy: an X top-level mapping raises
the X tree above native toplevels, so a native window can sit behind an X
client (used by the ARGB transparency carriers).

`--test-input` exposes the UAT virtual input protocols (`xsv-virtual-pointer`,
`xsv-virtual-keyboard`, `xsv-virtual-touch`); without it the host never
publishes those Wayland globals, and the host input virtual touch slave is not
created.  `HOST_PROFILE_MASK` includes ABI v2 profile bit 6 (`xi2_modern`),
and `--profiles` help text and rejection messages list it alongside the other
supported profiles.

Then connect clients: native Wayland clients to `WAYLAND_DISPLAY=xsv-example`,
X11 clients to the X socket with the `MIT-MAGIC-COOKIE-1` cookie above (this
subset intentionally has no toolkit compatibility beyond the declared core
protocol).

## UAT clients

| Binary | Role |
| --- | --- |
| `native-app` | real Wayland client: xdg-shell toplevel, wl_shm buffer, focus/key log; `--width/--height/--color` for a flat-colour UAT surface and `--move-on-press` to request an interactive move |
| `x11-app` | real X11 client speaking the declared subset directly over the socket: windows, override-redirect popup, event masks, focus, pointer grab; `--argb-view 1\|2` (with optional `--argb-second X,Y,W,H`) opens depth-32 ARGB Window Visual top-levels (`--profiles=core_modern,render_argb`) |
| `batch-map-client` | independent X11 client for the batch-map UAT: one authenticated connection, two distinguishable managed top-levels A/B, a single `MapSubwindows(root)` write, then waits for both `MapNotify` events before querying tree, geometry and attributes; `--allow-other-children` keeps the relative A-below-B stack check for the retry-backfill UAT |
| `batch-map-client --oversized-configure` | limit-settlement mode: sends ConfigureWindow(A, 65535x65535) and MapWindow(B) in one write, then asserts ConfigureNotify(A) keeps the old geometry, MapNotify(B) arrives, and both windows remain queryable |
| `ppm-check` | asserts one pixel in a captured frame |
| `uat/clients/gtk-probe.c` | real GTK3 client on the X11 backend, built on demand: reports map, draw, focus and key events |
| `uat/clients/cairo-probe.c` | real Xlib + cairo client, built on demand: paints the cairo scene through RENDER/SHM or the core fallback |
| `uat/clients/shape-inspect.c` | second X11 connection for the xeyes UAT: reads the Bounding region of a shaped window |
| `uat/clients/present-probe.c` | real Xlib/XFIXES/DAMAGE/Present client, built on demand: presents pixmap damage, reuses the pixmap and issues NotifyMSC |
| `uat/clients/logical-display-client.c` | real Xlib/Xrandr/Xinerama client for the logical-display UAT, built on demand: one connection and one window, paired RANDR/Xinerama queries, window moves, primary-output requests, fullscreen and input-driven repaints |
| `uat/clients/host-input-client.c` | real Xlib/XInput2 2.3 client for the host-input UAT, built on demand: opens windows A and B, selects one or two granted host pointer slaves plus keyboard/touch, logs XI2 events, XKB state, keyboard mapping and core key symbols, and accepts `select`/`select2`/`devices`/`query-keys`/`query-state`/`quit` commands |

`x11-app --shape-demo` is a separate mode used by the headless SHAPE 1.1 UAT carrier
(`tests/acceptance/shape-demo/run.sh`): two overlapping windows select motion, and
an `apply` line on stdin draws an inset ellipse into a depth-1 pixmap and sets
the front window's SHAPE bounding mask.

## UAT

Each journey script listed below (all under `example/uat/`; `lib.sh` is the
shared helper those scripts source, not a carrier of its own) starts weston
15.0.1 headless as the outer session, runs this compositor nested inside it,
drives real clients and asserts the observable evidence:

| Carrier | Cases |
| --- | --- |
| `native-and-x11-scene.sh`, `delayed-presentation-recovery.sh` | real-compositor scene, popup/grab and delayed present |
| `xeyes-shape-outline.sh` | native xeyes with the default SHAPE outline: mask offsets, Expose order, Bounding read-back, pupils and retirement |
| `present-pixmap-damage.sh` | Present with pixmap DAMAGE, pixmap reuse and NotifyMSC while the frame is leased |
| `gtk3-keys-under-xkb.sh` | GTK3 probe with only `xkb`: key negotiation, frame, keys, retirement, core-only restart |
| `xrandr-screen-inspection.sh` | RANDR `xrandr --query` with `randr`, the core-only failure and a dimension change |
| `gtk3-randr-read-path.sh` | GTK3 over the RANDR 1.6 read path |
| `gtk3-content-shm-toggle.sh` | GTK3 content with and without MIT-SHM |
| `cairo-render-and-core-fallback.sh` | cairo RENDER/SHM comparison and the packed core fallback |
| `transparency-live-composition.sh` | ARGB U: ABI v2 host with `render_argb`; blue native background, two transparency views, native cover moved aside (plus invalid/stale move probes and an unmap cancel), host resize, close and same-geometry replacement, public v2 `FRAME`/Surface trace |
| `transparency-multi-window-exit.sh` | ARGB multi-window exit U: one X11 connection opens two transparent top-levels, exits normally, both full footprints restored without restarting the host, replacement window shows only its own content |
| `window-request-batch-mapping.sh` | XWM batch mapping U: `core_modern,xwm_icccm_ewmh`, N=1 W=2, role-XWM ownership; one client `MapSubwindows(root)` delivers two ordered requests, exercises `XSV_V2_LIMIT` retry with the same request ID, accepts both, emits both `UPSERT`, and queries both windows |
| `window-request-limit-settlement.sh` | drained `XSV_V2_LIMIT` retry settles the oversized ConfigureWindow(A) as `REJECT` with the same request ID, then accepts and `UPSERT`s the following MapWindow(B); A stays unmapped, B is viewable, connection stays open |
| `host-roundtrip-policy-overlap.sh` | shared XWM connection regression: while a host focus round trip awaits its reply, another client's `MapWindow` policy event arrives; event draining is deferred during the round trip, both replies are consumed, the new window is accepted, and the same connection still focuses it later |
| `window-request-retry-backfill.sh` | retry-readback backfill: N=1 W=4 with an already-mapped C connection; C closes during the pending head's `window_pre_state` readback pump, `DESTROY(C)` is drained before the FIFO retry so A and B are accepted in request order and both `UPSERT` |
| `logical-display.sh` | Logical-display U: `randr_logical` host with logical outputs A/B over the nested surface; a real X11 client queries both extensions, moves across outputs, gets a rejected then accepted primary change, and the host restores A; fullscreen on A migrates to B when A is removed, degrades to no-active when B is removed without dropping the connection or mapping, then re-fullscreens the same window when A is restored |
| `logical-display-delayed.sh` | Logical-display delayed presentation: with `--present-delay-ms`, a frame still held for A when A is removed is returned once as `DROPPED`/`mapping_changed` and never attached or settled as `PRESENTED`; B's fresh frame is held and then attached at its own size |
| `logical-display-isolation.sh` | Logical-display profile isolation: with `core_modern,xwm_icccm_ewmh` but no `randr_logical`, a fullscreen request follows the ordinary window-policy path without hiding the host frame/close chrome, moving the window, or emitting any logical-display policy/placement trace |
| `host-input.sh` | Host-input U: `core_modern,xi2_modern` ABI v2 host over the nested wlroots seat; smooth scroll on both axes and reverse with exact 32.32 deltas and emulated button pair, direct touch A→B not leaking to B, host group switch and latch with the same key producing `a` then `q`, keymap revision replacement including rejected unrepresentable layouts, two interleaved pointer sources with per-source revoke/regrant, pointer/keyboard/touch revoke with late-input drop, lock/unlock and seat-switch barriers with fresh grant IDs, and clean instance teardown |

The batch-map carrier checks its host trace and client log with
`uat/check-batch-map.py`; its evidence stays under
`example/build/xwm-batch-mapping/`.  The limit-settlement carrier checks the
ordered `LIMIT` -> `REJECT` settlement and the following `MapWindow` with
`uat/check-limit-settlement.py`; its evidence stays under
`example/build/xwm-limit-settlement/`.  The host-roundtrip carrier checks the
overlap window and shared-connection reuse with `uat/check-host-roundtrip.py`;
its evidence stays under `example/build/host-roundtrip-policy-overlap/`.  The
retry-backfill carrier checks the readback/drain ordering with
`uat/check-request-retry-backfill.py`; its evidence stays under
`example/build/xwm-retry-backfill/`.  The transparency carriers compare whole
frames.  The logical-display carrier checks the committed topology
generations, display decisions, fullscreen migration, no-active degradation
and restore evidence across the host trace, client log and wire log with
`uat/check-logical-display.py`; its evidence stays under
`example/build/logical-display/`.  The delayed carrier checks token
settlement and fresh-frame delivery with `uat/check-logical-delayed.py`
(`example/build/logical-display-delayed/`); the isolation carrier checks the
non-logical-display trace and unchanged chrome pixels with `uat/check-logical-isolation.py`
(`example/build/logical-display-isolation/`).
The host-input carrier checks the host ABI trace, client log, driver log and wire log
with `uat/check-host-input.py`; its evidence stays under
`example/build/host-input/`.
Because the server reports `XInputExtension` `first_event=0` (C-174), libXi
installs its XI1 wire converter over core event types on any connection that
negotiates XI2; `host-input-client.c` therefore observes XI2 on one connection
and core key events on a second connection that never queries
XInputExtension.  The library's core `KeyPress` state currently carries only
button/modifier bits (no XKB group bits), so the client takes the
pre-consumption effective group from the matching XI2 key event (same server
time and keycode) before resolving the core symbol.

The GTK3, RANDR and cairo carriers route the unmodified Xlib clients through
`uat/xwire.py`, which records both directions of every connection.  The wire
log is checked by `uat/check-wire.py` against the frozen GTK3 Xvfb traces under
`docs/probes/`.  They are invoked through the executable acceptance carriers:

```sh
tests/acceptance/native-and-x11-scene/run.sh
tests/acceptance/gtk3-keys-under-xkb/run.sh
tests/acceptance/xrandr-screen-inspection/run.sh
tests/acceptance/run-uat.sh
example/uat/transparency-live-composition.sh
example/uat/transparency-multi-window-exit.sh
example/uat/window-request-batch-mapping.sh
example/uat/window-request-limit-settlement.sh
example/uat/host-roundtrip-policy-overlap.sh
example/uat/window-request-retry-backfill.sh
example/uat/logical-display.sh
example/uat/logical-display-delayed.sh
example/uat/logical-display-isolation.sh
example/uat/host-input.sh
```


The real-client carriers need `gtk+-3.0`, `cairo-xlib`, `libXext`,
`libXfixes`, `libXdamage`, `libXpresent`, `xeyes`, `xrandr` and `xdpyinfo` on the
host.  The headless suite (`tests/acceptance/run-all.sh`) does not run
the UAT cases.
