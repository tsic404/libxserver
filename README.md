# libxserver

An embeddable X11 server for Linux compositors, written in Rust and exposed to
the host through a C ABI. The default profile serves the X11 core protocol
without depending on Xorg, Xwayland, libxcb, or a Wayland runtime.

This repository currently contains **G1 only**: the reproducible generator and
its wire-byte proof. It does not yet run an X11 session; connection handling,
core state, the C ABI, and compositor integration are later gates.

## Status

G1 proves the layer everything else will build on:

- One locked upstream `xcb-proto` release is the only protocol description.
- A generator owned by this project emits server codecs and dispatch metadata.
- Generated codecs are checked against independent X11 wire records in both
  client byte orders.

The frozen design is
[`tsic/libxserver-design`](https://gitea.tsic.top/tsic/libxserver-design) at
commit `12caf1df061affab8c1f07a95901afa9412570f2` (`01-scope`, `02-contracts`,
`03-acceptance`, and `ADR-001`). G1 covers C-1–C-3 and AC-1–AC-5 (TC-1–TC-10).
Extensions are registered only by a later gate; this repository proves the
codec and metadata side.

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
```

## Regenerating the codecs

`crates/xserver-wire/src/generated/` is checked in so consumers do not need the
generator at build time. Regenerate it with:

```sh
cargo run --offline -p xcbproto-gen
```

TC-01 regenerates twice in separate clean locations, compares the artifacts
byte for byte, and checks them against the checked-in copy.

## Layout

```text
crates/xcbproto-gen/     upstream XML reader, validator, deterministic emitter
crates/xserver-wire/     generated codecs plus hand-written framing/envelopes
crates/acceptance/       TC-1..TC-10 assertions with independent wire records
tests/acceptance/        one executable carrier per TC
vendor/                  unmodified locked xcb-proto 1.17.0 input
extensions/              separate extension XML input
codegen/selection.txt    selected definitions and stream policy
```

Generated codecs validate lengths, alignment, counts, and switch layout. They
do not authorize requests: resource lookup, value rules, and state changes stay
in later hand-written layers, as required by C-3.

## License

Not selected yet. The project owner decides; upstream `xcb-proto` licensing is
preserved in `vendor/xcb-proto-1.17.0/COPYING`.
