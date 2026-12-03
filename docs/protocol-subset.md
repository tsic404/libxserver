# Declared protocol subset (G2)

This document locks the observable X11 subset served by libxserver G2 against
`tsic/libxserver-design@12caf1df061affab8c1f07a95901afa9412570f2`
(C-4–C-13, AC-6–AC-11, TC-11–TC-19). Codecs come from the locked upstream
`xcb-proto` release through `codegen/selection.txt`; requests outside both the
selection and this document are intentionally absent. Changing this subset is a
design-contract change, not an implementation detail.

## Connection

- Setup reads `l`/`B`, accepts X11 11.0, and requires `MIT-MAGIC-COOKIE-1` with
  the configured cookie. Each authentication field is padded independently.
- Setup failure uses the setup failure envelope; setup never advances the
  request sequence. The advertised request cap is 4,096 four-byte units.
- One depth-24 TrueColor root (`0x25`) at 640x480, one screen, one pixmap
  format (24/32/32), and one visual (`0x21`). Image and bitmap orders are
  fixed `LSBFirst`, independent of the connection order.
- Each client receives a disjoint XID base and the 18-bit mask `0x3FFFF`.

## Core requests

| Request | Opcode | Supported behavior |
|---|---|---|
| `CreateWindow` | 1 | Root or existing window parent; `InputOutput` depth 24 or `CopyFromParent`; `InputOnly` depth 0, border 0, no render backing |
| `ChangeWindowAttributes` | 2 | `BackPixel`, `BorderPixel`, `OverrideRedirect`, `EventMask` |
| `DestroyWindow` | 4 | Recursive child destruction with `DestroyNotify` |
| `MapWindow` | 8 | Idempotent map state and `MapNotify` |
| `GetGeometry` | 14 | Windows and pixmaps; `InputOnly` reports depth 0 and border 0 |
| `ListFontsWithInfo` | 50 | No fonts: exactly one 60-byte terminator with `name_len = 0` |
| `CreatePixmap` | 53 | Depth 24, pixel storage initialized to zero |
| `FreePixmap` | 54 | Release the resource |
| `CreateGC` | 55 | `Function`, `PlaneMask`, `Foreground`, `Background` |
| `ChangeGC` | 56 | Same four values |
| `FreeGC` | 60 | Release the resource |
| `PolyFillRectangle` | 70 | Clipped fills in request order, all 16 GX functions, plane mask, mapped `InputOutput` children clip the parent |
| `GetImage` | 73 | Viewable windows and pixmaps, `ZPixmap` depth 24, rectangle fully on screen for windows, `plane_mask` applied, child subtree and border bands composed, pixmap visual `None`, data always LSBFirst |
| `QueryExtension` | 98 | Exact name bytes; miss reports zero opcode and bases |
| `ListExtensions` | 99 | Registered names in bytewise name order |

`ListExtensions` replies are written by the extension registry because the
upstream schema describes the reply as a list of variable-length `STR`
records. All other selected replies are generated.

## Events

Only `CreateNotify` (16), `DestroyNotify` (17), and `MapNotify` (19) are
emitted. Recipients are selected per client with `StructureNotify` (1<<17) on
the window or `SubstructureNotify` (1<<19) on its parent. Events use the
recipient's byte order and last processed sequence; self-caused events use the
currently committing sequence.

## Errors and exclusions

- Unsupported opcodes or extension minors -> `BadRequest`.
- Oversized or misshaped frames and wrong value-slot counts -> `BadLength`.
- Undefined mask bits, invalid classes/values, bad GX functions -> `BadValue`.
- Unknown windows/drawables/GCs and cross-client creation -> `BadWindow`,
  `BadDrawable`, `BadGC`, or `BadIDChoice` as applicable.
- `InputOnly` draw destinations, depth/class mismatches, out-of-bounds
  `GetImage`, and unsupported `XYBitmap` -> `BadMatch`/`BadImplementation`.
- No input/keyboard/pointer routing, grabs, focus, properties, atoms,
  colormaps, visuals beyond the root visual, configuration, reparenting,
  unmap, or font loading. No host C ABI, frames, or surfaces (G3).

## Extensions

- The default registry is empty: `ListExtensions` is empty, a missing
  `QueryExtension` reports `present = 0` with zero bases, and extension-range
  opcodes yield `BadRequest`.
- Registration is complete before the first client. Major opcodes use 128–255;
  ordinary-event ranges use 64–127; error ranges use 128–255. Bytewise name
  order fixes allocation, sparse ranges reserve their holes, and duplicates,
  invalid descriptors, or exhausted ranges prevent service.
- The test profile registers `LIBXSERVER-TEST` (major 1, minor 0). Its
  `Echo32` request (minor 1) returns its `CARD32` argument. The profile is
  opt-in; builds that do not register it advertise no extension.
