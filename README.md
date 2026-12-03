# libxserver

An embeddable X11 server for Linux compositors, written in Rust and exposed to
the host through a C ABI. The default profile serves the X11 core protocol
without depending on Xorg, Xwayland, libxcb, or a Wayland runtime.

This repository currently contains **G1 and G2**. G1 is the reproducible
generator and its wire-byte proof. G2 adds a minimal X11 core session over
local Unix streams: two client byte orders, one root, resources and window
tree, software fills and read-back, disconnect cleanup, and explicit extension
registration. The host C ABI, frame leases, and compositor integration remain
later gates.

## Status

- One locked upstream `xcb-proto` release is the only protocol description.
- A generator owned by this project emits server codecs and dispatch metadata.
- Generated codecs are checked against independent X11 wire records in both
  client byte orders.
- The G2 crate runs real local clients through setup, framing, selected core
  requests, `InputOnly`/`InputOutput` window behavior, software drawing and
  `GetImage` read-back, and default close-down cleanup.
- Extension registration is explicit and sealed before service. The default
  profile advertises no extension; the test profile registers
  `LIBXSERVER-TEST` with its `Echo32` request.

The frozen design is
[`tsic/libxserver-design`](https://gitea.tsic.top/tsic/libxserver-design) at
commit `12caf1df061affab8c1f07a95901afa9412570f2` (`01-scope`, `02-contracts`,
`03-acceptance`, and `ADR-001`). G1 covers C-1–C-3 and AC-1–AC-5
(TC-1–TC-10); G2 covers C-4–C-13 and AC-6–AC-11 (TC-11–TC-19). The declared
and locked wire subset is [`docs/protocol-subset.md`](docs/protocol-subset.md).

## Locked protocol input

The build input is the unmodified upstream release **xcb-proto 1.17.0**:

- Source: <https://xcb.freedesktop.org/dist/xcb-proto-1.17.0.tar.xz>
- Tarball SHA-256:
  `2c1bacd2110f4799f74de6ebb714b94cf6f80fb112316b1219480fd22562148c`
- Vendored files: `vendor/xcb-proto-1.17.0/`
- Per-file integrity lock: `lock/xcb-proto-1.17.0.sha256`

The generator verifies every locked file before reading it and fails on any
mismatch. `<import>` elements resolve only inside the locked release, so
generation is offline and independent of the build location. Upstream XML is
never modified.

The separate extension input lives in `extensions/` and uses the same upstream
schema. `codegen/selection.txt` names the core and extension requests to emit
plus the explicit multi-reply terminator policy.

## Build and test

Requirements: a Rust toolchain and `cargo`. There are no external crates and no
system X11, XCB, Xorg, or Wayland development packages.

```sh
cargo build --workspace
tests/acceptance/run-all.sh
```

Each case is executable on its own:

```sh
tests/acceptance/TC-03/run.sh
tests/acceptance/TC-11/run.sh
```

## Regenerating the codecs

`crates/xserver-wire/src/generated/` is checked in so consumers do not need the
generator at build time. Regenerate it with:

```sh
cargo run --offline -p xcbproto-gen
```

TC-01 regenerates twice in separate clean locations, compares the artifacts
byte for byte, and checks them against the checked-in copy. The G2
`ListExtensions` reply is written by the extension registry because the
upstream schema expresses it as a list of variable-length `STR` records; the
`GetImage` reply data is a rest-of-frame byte list from the same schema.

## Layout

```text
crates/xcbproto-gen/     upstream XML reader, validator, deterministic emitter
crates/xserver-wire/     generated codecs plus hand-written framing/envelopes
crates/xserver-core/     G2 sessions, resources, drawing, extension registry
crates/acceptance/       TC-1..TC-19 assertions with independent wire records
tests/acceptance/        one executable carrier per TC
docs/                    declared protocol subset and behavior notes
vendor/                  unmodified locked xcb-proto 1.17.0 input
extensions/              separate extension XML input
codegen/selection.txt    selected definitions and stream policy
```

Generated codecs validate lengths, alignment, counts, and switch layout. They
do not authorize requests: resource lookup, value rules, and state changes stay
in hand-written layers, as required by C-3. G2 has no callbacks, threads, or
host ABI: the owner adopts local streams and drives `run_until_idle`.

## License

Not selected yet. The project owner decides; upstream `xcb-proto` licensing is
preserved in `vendor/xcb-proto-1.17.0/COPYING`.
