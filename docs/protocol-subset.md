# Declared protocol subset

This document locks the observable X11 subset and host ABI served by libxserver
against `tsic/libxserver-design@12caf1df061affab8c1f07a95901afa9412570f2`
(C-4–C-27, AC-6–AC-19, TC-11–TC-33), the profile-selection and XC-MISC
addenda, the second at
`tsic/libxserver-design@10844118a97ec01be3ec9016714d5e82c8173d3a`
(C-32–C-35; AC-22–AC-31), and the bitmap and SHAPE 1.1 addendum at
`tsic/libxserver-design@186f107c2042c2cd523e1f7795ddcef7c1d6a021`
(C-36–C-46; AC-32–AC-42, AC-44–AC-49; TC-54–TC-78), the XFIXES/DAMAGE
addendum at
`tsic/libxserver-design@d7db6e81491f9d8d5061ca698218f126d934ce02`
(C-72–C-84; AC-73–AC-84; TC-121–TC-142), the native xeyes 1.3.1 startup
addendum at
`tsic/libxserver-design@536cd848ddf887a233808458c093331e43ed34f4`
(C-47–C-57; AC-43, AC-50–AC-55; TC-70, TC-79–TC-86), the ADR-003 landing at
`tsic/libxserver-design@6aed8215a645762276f75bb0717f2c4740eca8eb`
(C-13, C-36–C-37, C-60–C-61; AC-62, AC-85–AC-86; TC-104, TC-143–TC-144), and
the core startup addendum at
`tsic/libxserver-design@806d9e61c70badf542ec70393ab7722d22823776`
(C-138–C-141; AC-138–AC-142), and the GTK3 probe core-closure addendum at
`tsic/libxserver-design@9180b0d3d1cb800dd37004ef54394b36321ee271`
(C-142–C-153; AC-143–AC-154; TC-237–TC-255), and the XKEYBOARD addendum at
`tsic/libxserver-design@fa7cbf68de0995d587daefbabcc7a3a415b1762a`
(C-85–C-99; AC-87–AC-98; TC-145–TC-161), and the MIT-SHM 1.2 addendum at
`tsic/libxserver-design@fcdefb981d9c1171a0f2eb378088fac847e59069`
(C-126–C-137; AC-125–AC-137; TC-206–TC-229), and the `CreateWindow` class
resolution addendum at
`tsic/libxserver-design@528616aed8f07a7e6c92fdbf1419c825d183333c`
(C-154; AC-155–AC-156; TC-256–TC-257), and the window picture `Repeat`
addendum at
`tsic/libxserver-design@307adf7a8e5cf2ce6512cfd653a514ef91c9b4c6`
(C-65; AC-135–AC-136; TC-116, TC-258), and the picture polygon-mode addendum
at
`tsic/libxserver-design@84797a00eb963d7c1c89cc414750258520231cff`
(C-65; AC-135–AC-136; TC-116, TC-259), the RENDER `Clear` addendum at
`tsic/libxserver-design@e4f6f675bef78f61743ee65350ecc945c4909198`
(C-67/C-70; AC-135; TC-120, TC-260), the core size query addendum at
`tsic/libxserver-design@4b00a1cf91efcb702f7d7cbd453077cb9d7548bd`
(C-32, C-155–C-156; AC-157–AC-160; TC-261–TC-264), the application-compatibility
addendum at
`tsic/libxserver-design@f01e22f536c7b6637b0d186f1dab0334a0db0f29`
(C-72, C-84, C-140, C-161, C-162, C-163–C-165, C-171, C-172; AC-140, AC-165,
AC-166, AC-167–AC-169, AC-171; TC-234, TC-270, TC-271, TC-272–TC-274,
TC-277, TC-278), including the core font addendum at the same commit
(C-157; AC-161; TC-265–TC-266), and the ADR-007
same-depth `CopyArea` landing at
`tsic/libxserver-design@5134bd419acd1f7413d17807fca24a83d514cc9a`
(C-13, C-146–C-148; AC-147, AC-186; TC-246, TC-293), the ADR-010 fixed
application request coverage at
`tsic/libxserver-design@6dd3de4ef78e6fb6898ad548e002f993ae485abe`
(C-13, C-51, C-53, C-62, C-72, C-76, C-126–C-127, C-138, C-147, C-157, C-178;
C-198–C-207; AC-203–AC-210, TC-315–TC-325), and the input tooling addendum at
`tsic/libxserver-design@0407d9ffd73e874a681c9a8425161d6811108366`
(C-179–C-186; AC-187–AC-193; TC-294–TC-304) for the fixed core keyboard
reads, the opt-in XTEST 2.1 subset and the combined group lock, the
default-map color addendum at
`tsic/libxserver-design@91236c74769d21b317abb4e2830a84175a6d06c2`
(C-93, C-187–C-189; AC-194–AC-196; TC-305–TC-307), and the calculator core
addendum at
`tsic/libxserver-design@55d1b24d1ceaf770a5d3807b1eb017051391eb55`
(C-190–C-197; AC-197–AC-202; TC-308–TC-314) for the `XYBitmap` upload, the
bounded tile and line-pair GC forms, `PolyRectangle` and the shipped Symbol
face, and ADR-011 wide DAMAGE (accepted) at
`tsic/libxserver-design@5bf9e3da8452df2fb8db383c9249f46805728a32`
(C-73, C-74, C-76, C-79–C-83, C-195; AC-76, AC-78–AC-79, AC-201; TC-313,
TC-326–TC-328).

The glyph, GTK4 software-presentation and close-accounting landing is
declared at
`tsic/lume-design@7ff8c5087000f929881d2f9226ebbb386cb130e3`
(ADR-012; C-62, C-70, C-208–C-215; AC-210–AC-215, TC-326–TC-333).

`CompositeGlyphs32` (minor 25) is declared at
`tsic/lume-design@ece671e89cce59d5c3c5e3961ef5830f1779cd87`
(ADR-020; C-62, C-208–C-210; AC-211–AC-212; TC-327–TC-329). It is admitted
only in the full `render` profile; a `render_argb` instance excludes it.

The bounded RENDER Picture transform and two-stop gradient source are declared
at `tsic/lume-design@026637b54fcd691fe75b479fc1cbe579964a04b3`
(ADR-016, ADR-017; C-62, C-64–C-71, C-204; AC-63, AC-66, AC-68, AC-69,
AC-72; TC-106, TC-116, TC-343–TC-347).

The solid polygon fill contract is declared separately, on the same application-compatibility
design commit:
`tsic/libxserver-design@f01e22f536c7b6637b0d186f1dab0334a0db0f29`
(C-159; AC-163; TC-268).
Codecs come from the locked upstream
`xcb-proto` release through `codegen/selection.txt`; requests outside both the
selection and this document are intentionally absent. Changing this subset is a
design-contract change, not an implementation detail.

## Connection

- Setup reads `l`/`B`, accepts X11 11.0, and requires `MIT-MAGIC-COOKIE-1` with
  the configured cookie. Each authentication field is padded independently.
- Setup failure uses the setup failure envelope; setup never advances the
  request sequence. The advertised request cap is 4,096 four-byte units.
- One depth-24 TrueColor root (`0x25`), one screen, and one visual (`0x21`) at
  depth 24. The screen lists depths 24, 1, 4, 8 and 32; only depth 24 carries
  the visual. Each depth has exactly one format: 24/32/32, 1/1/32, 4/8/32,
  8/8/32 and 32/32/32, all with 32-bit scanline padding (C-36, C-61). Image
  and bitmap orders are fixed `LSBFirst`, independent of the connection
  order. Root size comes from the host configuration.
- The screen names the default colormap `0x20` for the root visual with black
  pixel `0` and white pixel `0x00FFFFFF` (C-52).
- Each client receives a disjoint XID base and the 18-bit mask `0x3FFFF`.

## Core requests

| Request | Opcode | Supported behavior |
|---|---|---|
| `CreateWindow` | 1 | Root or existing window parent; `InputOutput` depth 24 or `CopyFromParent`, with `CopyFromParent` class inheriting the parent's class and an undefined class a `BadValue` with the supplied value and no window; `InputOnly` depth 0, border 0, no render backing; `BackgroundPixmap=None` or a solid `BackgroundPixel`, `Colormap` naming the setup default, a live matching client map, or `CopyFromParent` inheriting the parent's live map (`BadMatch` when that map is gone or the window is `InputOnly`), `BitGravity=NorthWest`, borders, event masks, a `SaveUnder` hint accepting either X11 boolean, and a live glyph cursor or `None` (C-53, C-151, C-154, C-157, C-161, C-162) |
| `ChangeWindowAttributes` | 2 | `BackPixmap=None`, `BackPixel`, `BorderPixel`, `OverrideRedirect`, `EventMask`, `Cursor=None` or a live cursor, and `BitGravity=NorthWest` or `Forget` on a live depth-24 `InputOutput` window (C-203): on resize `NorthWest` keeps the upper-left overlap and `Forget` discards the old interior, with newly uncovered pixels taking the window background; an unknown ID is `BadCursor`, a nonzero bitmap background and a well-framed `CWColormap` slot report `BadImplementation`, `InputOnly` is `BadMatch`, the root and other defined gravities are `BadImplementation`, and an undefined gravity is `BadValue`, all without changing any attribute (C-151, C-148, C-157, C-203) |
| `GetWindowAttributes` | 3 | 44-byte reply with the committed class, setup visual `0x21`, `BitGravity` (omitted is `Forget`), `WinGravity=NorthWest`, the bound colormap and installed status (a client map is bound but never installed), the save-under hint (omitted is `False`), backing defaults, map state, the event-mask union and the caller's mask; `None` or a non-window XID is `BadWindow` (C-138, C-151, C-161) |
| `DestroyWindow` | 4 | Recursive child destruction with `DestroyNotify` |
| `MapWindow` | 8 | Idempotent map state and `MapNotify`; a window that becomes viewable, and its newly viewable children, receive `Expose` after the map notifications (C-56); `BadAlloc` when pixel storage or surface identities are exhausted |
| `MapSubwindows` | 9 | Maps unmapped immediate children from the top of the stacking order without mapping the parent or already mapped children; children under an unmapped parent stay unviewable (C-55) |
| `UnmapWindow` | 10 | Idempotent unmap with `UnmapNotify`; an active grab on the window ends |
| `ConfigureWindow` | 12 | Interior position, nonzero size and border width; sibling/stack-mode restacking (`Above`, `Below`; `TopIf`, `BottomIf`, `Opposite` by any or the given sibling's occlusion, computed from the final geometry) with the resulting `above` in `ConfigureNotify`; undefined mask bits, zero size or stack-mode above 4 are `BadValue`, while root, a foreign or self sibling, or a sibling without a stack-mode are `BadMatch` (C-12, C-13) |
| `GetGeometry` | 14 | Windows and pixmaps; `InputOnly` reports depth 0 and border 0 |
| `QueryTree` | 15 | The instance root, the window's parent (`None` on the root) and its immediate children in bottom-to-top stacking order; unmapped and `InputOnly` children stay listed, host surfaces are presentation records rather than tree nodes, a non-window XID is `BadWindow`, and the read changes no tree, focus, pixels or notifications (C-171) |
| `InternAtom` | 16 | Exact-name lookup; `only-if-exists` returns `None` without creating; predefined names keep their X11 IDs and interned names keep one ID per instance (C-47) |
| `GetAtomName` | 17 | Exact name bytes for any predefined or interned atom, without a terminator, padded to four bytes; `None` or an undefined ID is `BadAtom` (C-142) |
| `ChangeProperty` | 18 | `Replace` only: stores the type, format 8/16/32 and payload, preserving `STRING` bytes and decoding format 32 in client order; each commit sends one `PropertyNotify` to `PropertyChange` subscribers (C-49, C-50) |
| `DeleteProperty` | 19 | Removes one committed property without a reply and keeps the atom defined; each `PropertyChange` subscriber gets one `PropertyNotify` with `state = Deleted` only for an actual removal, while an absent property is a successful no-op; a non-window XID is `BadWindow`, `None` or an undefined atom is `BadAtom` (C-139) |
| `GetProperty` | 20 | `delete=False`; `long-offset`/`long-length` window, empty reply with type `None` and format 0 for an absent property, and no allocation from the read limit (C-48) |
| `SetSelectionOwner` | 22 | Records the owner window for a defined selection atom, or clears it for `None`; `CurrentTime` uses server time, and a stamp before the recorded last change or after server time is ignored. A replacement or clear sends `SelectionClear` to the previous owner connection, and each committed change notifies matching XFIXES selection-input subscribers; an unknown atom or missing window is `BadAtom` or `BadWindow` without change; destroying the owner window or closing its connection retires ownership (C-140, C-163, C-165) |
| `GetSelectionOwner` | 23 | Reports the recorded owner window, or `None` when unowned, in a 32-byte reply without creating atom or ownership state; `None` or an undefined atom is `BadAtom` (C-140, C-163) |
| `ConvertSelection` | 24 | Routes one standard `SelectionRequest` to the live owner with the requestor, selection, target and property; without an owner the requestor receives `SelectionNotify` with property `None` instead of an X error; an undefined selection or target atom is `BadAtom`, a non-window requestor is `BadWindow`; the server never reads or rewrites the payload (C-164) |
| `SendEvent` | 25 | One 32-byte event delivered once to each connection whose selection intersects the mask, or to the destination window's creator when the mask is zero; `propagate=True` ascends to the first matching ancestor; `ClientMessage` formats 8/16/32, the `SelectionNotify` that completes a conversion, and the bounded ICCCM withdrawal notice are re-encoded in the recipient order with the synthetic bit and recipient sequence; a withdrawal notice is a synthetic `UnmapNotify` (18) for the screen root with `propagate=False`, the exact `SubstructureNotify` + `SubstructureRedirect` mask, payload `event` equal to that root and `from_configure=False`, and its payload `window` stays opaque data; other core layouts, type-18 requests outside that form, `PointerWindow`/`InputFocus`, unknown codes and illegal masks are rejected before delivery (C-143, C-144, C-164, ADR-015) |
| `GrabPointer` | 26 | Active pointer grab while the seat is active; `confine_to` and `cursor` must be zero |
| `UngrabPointer` | 27 | Ends the pointer grab |
| `GrabKeyboard` | 31 | Active keyboard grab while the seat is active; `Access` if a grab is already active |
| `UngrabKeyboard` | 32 | Ends the keyboard grab |
| `GrabServer` | 36 | Void no-op that consumes a sequence number without a reply, event or exclusivity (C-141) |
| `UngrabServer` | 37 | Void no-op that consumes a sequence number without a reply or event (C-141) |
| `QueryPointer` | 38 | Root and window coordinates; button/modifier mask is zero while the seat is inactive |
| `TranslateCoordinates` | 40 | 32-byte reply with `same_screen=True`, destination-local coordinates from committed interior origins without clamping, and the topmost mapped immediate child containing the point including its border and input shape (C-145) |
| `SetInputFocus` | 42 | `None`, `PointerRoot`, or a viewable window with revert `None`/`PointerRoot`/`Parent`; `BadImplementation` while the seat is inactive |
| `GetInputFocus` | 43 | Current focus and revert policy; `None`/`None` while the seat is inactive |
| `QueryKeymap` | 44 | 32 bytes of pressed keycodes; all zero while the seat is inactive |
| `OpenFont` | 45 | Resolves the alias `fixed`/`8x13`/`7x13bold`/`cursor`, the canonical XLFD name, or a `*`/`?` pattern against the shipped bitmap catalog, including the Symbol face by pattern or full name with ASCII case folding; a name with no match gives `BadName` and claims no XID (C-157, C-196) |
| `CloseFont` | 46 | Retires the font ID; a live GC keeps drawing the catalog glyphs it already references, and an unknown ID is `BadFont` (C-157) |
| `QueryFont` | 47 | Reports the catalog `CHARINFO` bounds, metrics, default character and glyph list for a live font ID or a GC whose font is set, including the pinned `symb12.bdf` Symbol face (ascent 11, descent 3, default byte 0x20); a non-fontable operand is `BadFont` (C-157, C-196) |
| `ListFonts` | 49 | Names the shipped catalog entries whose canonical name or alias matches the pattern, capped by `max_names`; the reply is a bounded `STR` list and adds no runtime font listing service (C-8, C-157) |
| `ListFontsWithInfo` | 50 | No fonts: exactly one 60-byte terminator with `name_len = 0` |
| `CreatePixmap` | 53 | Depths 1, 4, 8, 24 and 32, storage initialized to zero, `BadAlloc` over the configured budget; another depth with valid operands is `BadValue` (C-36, C-61) |
| `FreePixmap` | 54 | Release the resource; a second free of a retired XID is `BadPixmap` |
| `CreateGC` | 55 | `Function`, `PlaneMask`, `Foreground`, `Background`, `GraphicsExposures`, `FillStyle=Solid`/`Tiled`, `Font` naming a live font or `None`, `SubwindowMode=ClipByChildren`/`IncludeInferiors`, and signed `ClipOriginX`/`ClipOriginY`, which move an installed clip and stay inert without one; a depth-24 drawable may also bind one live same-screen 2×2 depth-24 pixmap with `FillStyle=Tiled`, and admit `LineWidth=2` with `CapStyle=Projecting` under `Solid` fill, while other tile sizes, depth-24-external draws, other defined line forms and undefined enum or mask values are `BadImplementation`, `BadMatch` or `BadValue` as C-147 requires, and an undefined cap is `BadValue` even when its line width is omitted; a missing font is `BadFont`; the GC binds the drawable's depth and may outlive that drawable (C-147, C-157, C-192–C-194) |
| `ChangeGC` | 56 | Same values with the same validation, plus `GCClipMask=None`: it clears either a rectangle or a region clip and commits the full mask atomically (C-147, C-201). An installed clip keeps the shape it was given, whether from `SetClipRectangles` or a region, and moves with the GC's signed origin; the origin is inert until a clip is installed and a rejected mask commits neither the clip nor the origin. The depth-24 tile and line pair remain CreateGC-only, so `ChangeGC` refuses both. A nonzero mask naming a missing or wrong-type pixmap is `BadPixmap`, a pixmap of another depth is `BadMatch`, a live mask is `BadImplementation`, and undefined mask bits are `BadValue` |
| `SetClipRectangles` | 59 | Replaces the GC clip with the rectangle union at a signed drawable-relative origin; an empty list suppresses all output and overlaps add no extra writes (C-200). Accepts `Unsorted`, `YSorted`, `YXSorted` and `YXBanded`; an undefined ordering is `BadValue`, a list in the wrong order is `BadMatch`, and a missing, foreign or wrong-type GC is `BadGC` |
| `FreeGC` | 60 | Release the resource |
| `ClearArea` | 61 | Zero width or height denotes the full interior; a `BackgroundPixmap=None` window changes no pixels and `exposures=false` sends no event; `exposures=true` generates the ordinary `Expose` batch (C-54) |
| `CopyArea` | 62 | Equal-depth drawables at depths 4, 8, 24 and 32 with a matching GC, including a depth-24 `InputOutput` window source; a depth-1 bitmap operand is `BadImplementation`, while `InputOnly`, unequal depths and a GC of another depth are `BadMatch`; each operand's `SubwindowMode` decides whether its own children take part, the GC region clip crops the destination only, and with `IncludeInferiors` a window destination is limited to its actually visible pixels, so an obscured destination area is neither written nor reported as a hole; a window source supplies only its visible pixels, so obscured, out-of-bounds and nonviewable regions are holes; only bits inside the drawable depth participate; the copy applies the GC function and plane mask, clips to both drawables, child stacking and shape, and reads pre-copy pixels; holes take a solid window background or stay unchanged with `BackgroundPixmap=None`; exposures report the holes and DAMAGE covers only written pixels (C-146–C-148, C-160) |
| `PolyLine` | 65 | Thin lines on depth-24 `InputOutput` windows and pixmaps with a matching GC: `Origin` coordinates, solid lines, `Butt` caps, zero width, `GX` functions, plane mask and every effective clip; successive segments join at a shared vertex once, and a closed path keeps the closing vertex once; fewer than two points writes nothing (C-198). Missing or wrong-type drawables, unavailable or foreign GCs, `InputOnly` and GC depth mismatch give `BadDrawable`, `BadGC` and `BadMatch`; `Previous`, other matching depths and `BadLength` frames give `BadImplementation` or `BadLength`, and an undefined coordinate mode is `BadValue` (C-199) |
| `PolySegment` | 66 | The same thin-line coverage for independent segments drawn in list order, repeating writes where segments intersect; an empty list writes nothing (C-198, C-199) |
| `FillPoly` | 69 | Solid polygon fills on depth-24 `InputOutput` windows: `Origin` coordinates, all 16 GX functions, plane mask, foreground, child stacking, effective window clip and the GC region clip; `Complex`, `Nonconvex` and `Convex` are hints only and use the same scanline coverage; a pixmap of any depth and `Previous` coordinates answer `BadImplementation`, an out-of-range shape or coordinate mode is `BadValue`, and a rejected request changes no pixel, DAMAGE or frame (C-13, C-159) |
| `PolyRectangle` | 67 | Two-pixel solid outlines on depth-24 `InputOutput` windows for the `LineWidth=2` + `CapStyle=Projecting` solid GC: each rectangle grown by one pixel per side minus its interior inset by one, visited in list order once per rectangle under the GC function, plane mask, clipping and damage; a partial record is `BadLength`, a wrong-depth GC or `InputOnly` is `BadMatch`, and a pixmap destination, another line form or a zero extent is `BadImplementation` (C-195) |
| `PolyFillRectangle` | 70 | Clipped fills in request order, all 16 GX functions, plane mask, mapped `InputOutput` children clip the parent; depth-1 fills use plane-mask bit 0 and the foreground bit (C-46); at depths 4, 8 and 32 the low depth bits of foreground and plane mask apply (C-13) |
| `PolyFillArc` | 71 | `ArcPieSlice` solid fills under the same GC and clipping rules, including depth-1 bitmaps; `angle2` is the signed extent, so `angle1=5760` with `angle2=23040` fills the whole depth-24 ellipse (C-57); depths 4, 8 and 32 do not gain support and answer `BadImplementation` |
| `PutImage` | 72 | `ZPixmap` at depths 4, 8, 24 and 32 in every profile and depth-1 `ZPixmap` on a depth-1 pixmap, with `left-pad=0` and a payload of padded row size times height, translated under the GC and destination clipping (C-126, C-127, C-202), the depth-1 form writing through the GC function and low plane-mask bit without GC color mapping; `XYBitmap` with one depth-1 plane into a depth-1 or depth-24 pixmap maps 1 to the GC foreground and 0 to the background under the function, plane mask, bounds and GC clip, with a nonzero left pad below the scanline pad, a window or another depth answering `BadImplementation` and a full pad, source depth or GC depth `BadMatch` (C-190, C-191); the depth-1 `XYPixmap` 48×32 startup upload at (0, 0) is unchanged (C-51), and other planar or depth-1 packed uploads are `BadImplementation` |
| `GetImage` | 73 | Viewable windows and pixmaps; `ZPixmap` at depth 24 and at depths 4, 8 and 32 (one byte per pixel for 4/8, four for 32, zero-padded 32-bit rows, visual `None`, high bits zero), and `BadImplementation` at depth 1; `XYBitmap` only at depth 1, returning depth 1 with visual `None` and zero-padded 32-bit scanlines; `XYPixmap` is `BadImplementation` at every depth; rectangle fully on screen for windows, `plane_mask` applied (bit 0 gates depth-1 reads), child subtree and border bands composed, data always LSBFirst |
| `PolyText8` | 74 | Draws glyph ink from the GC or font-shift font under the GC function, plane mask, drawable depth, child/shape clip and GC region clip; each item's signed delta moves the pen before its text and each glyph advances by its width, a missing Symbol byte uses the default glyph, and a truncated item list is `BadLength` before any pixel changes (C-157, C-197) |
| `ImageText8` | 76 | Fills the font cell (`ascent + descent` high, overall advance wide) with the GC background, then paints the glyph ink with the GC foreground under the same clip and damage rules; an invalid or fontless GC is `BadFont` (C-157) |
| `CreateColormap` | 78 | `AllocNone` on the advertised TrueColor visual for a live window; the map is never installed and emits no event; illegal allocation or an unadvertised visual is `BadValue`/`BadMatch`, an invalid or used ID is `BadIDChoice` (C-149) |
| `FreeColormap` | 79 | Frees a live client map, clearing every surviving window with one `ColormapNotify` per `ColormapChange` subscriber; the setup default free is a no-op; missing or wrong-type maps are `BadColor` (C-152, C-153) |
| `AllocColor` | 84 | Rounds each `CARD16` component to the nearest eight-bit channel, packs the C-60 masks with a zero high byte, and replies with red@8, green@10, blue@12, a two-byte pad and the pixel@16; only the setup default map is accepted, a wrong-type XID is `BadColor`, a live `CreateColormap` map is `BadImplementation`, a complete frame of the wrong size is `BadLength`, and the request assigns no cell or XID and emits no event (C-187, C-189) |
| `AllocNamedColor` | 85 | Matches the name bytes exactly against the locked X.Org rgb 1.1.0 table with ASCII case folding and preserved spaces, then returns the pixel with exact and visual RGB; an empty or unlisted name is `BadName`, a `name_len` inconsistent with the padded frame is `BadLength`, the default map is the only accepted map, and the request assigns nothing and emits no event (C-188, C-189) |
| `QueryColors` | 91 | TrueColor records in request order for the setup default map (C-52) and live client maps (C-150); the default map accepts only setup black and white (an allocated pixel is still `BadValue`), a client map rejects a set high byte with `BadValue`, and an unknown map is `BadColor` |
| `CreateCursor` | 93 | Claims a new `CURSOR` ID from a live depth-1 source pixmap and an optional live same-size depth-1 mask (the source may mask itself); snapshots the source and effective mask rows and ignores the six color components; hotspots are unsigned `CARD16` offsets accepted inclusively up to the source extent, so a 1×1 source takes `(1,1)` and rejects `(2,0)`; `BadPixmap` for a missing, retired, foreign or wrong-type operand, `BadMatch` for a non-depth-1 operand, a mismatched mask size or a hotspot above the extent, `BadIDChoice` for an invalid or used ID, and `BadAlloc` before any charge when the C-25 budget is full, with the rejected create claiming no XID (C-215) |
| `CreateGlyphCursor` | 94 | Builds a cursor from the source glyph and optional mask glyph with `BadFont` for a missing font and `BadValue` for an undefined glyph; the rejected create claims no XID (C-157) |
| `FreeCursor` | 95 | Retires the cursor ID while images bound to it stay live, and an ID reuse does not retarget an older binding (C-206); a missing cursor is `BadCursor` |
| `QueryBestSize` | 97 | `LargestCursor` accepts any live drawable, including `InputOnly`, and caps each axis at the setup screen size; `FastestTile` and `FastestStipple` echo the requested dimensions for `InputOutput` windows and pixmaps and answer `BadMatch` for `InputOnly`; an undefined class is `BadValue` before the XID lookup, a missing or non-drawable XID is `BadDrawable`, and a complete frame of the wrong size is `BadLength` (C-155, C-156) |
| `QueryExtension` | 98 | Exact name bytes; miss reports zero opcode and bases |
| `ListExtensions` | 99 | Registered names in bytewise name order |
| `GetKeyboardMapping` | 101 | Reads `count` keycodes from `first_keycode`; both the first keycode and the span stay in 8-255. One reply with `keysyms_per_keycode` 2 gives the C-90-C-91 symbols in level order and `NoSymbol` for absent slots; the length is twice the count, and a zero count returns no symbols. A wrong size is `BadLength`; a bad first keycode or span is `BadValue` naming that operand. The read changes no state and emits no event, and `ChangeKeyboardMapping` stays out (C-180) |
| `GetPointerMapping` | 117 | One 40-byte reply naming the single seat's X button map in wire order: `map_len` 5 with buttons 1 through 5 mapped to themselves, padded to one 8-byte list block. The read changes no state and emits no event, and the seat has no remapping request (C-172) |
| `GetModifierMapping` | 119 | One 48-byte reply with `keycodes_per_modifier` 2 and length 4: the eight C-89 rows follow Shift, Lock, Control and Mod1 through Mod5 with ascending keycodes and zero padding. The read works in every profile, before or during seat input, changes no state and emits no event, and `SetModifierMapping` stays out (C-179) |

`ListExtensions` replies are written by the extension registry because the
upstream schema describes the reply as a list of variable-length `STR`
records; `ListFonts` writes the same shape from the shipped catalog. All
other selected replies are generated.

### Core keyboard reads

`GetModifierMapping` and `GetKeyboardMapping` describe one fixed keyboard in
every profile. Keycodes span the inclusive 8–255 range from setup; the two
reads share the C-89–C-91 symbols and modifier bits the XKB map reports, so a
client that never negotiates XKB still finds the same keyboard. Neither read
is gated on the seat being active, and neither accepts a write.

### Default-map color allocation

`AllocColor` and `AllocNamedColor` answer on the setup default map in every
profile. Numeric components round to the nearest eight-bit channel of the
C-60 visual and are packed under its masks with a zero high byte; named
colors come from the locked X.Org rgb 1.1.0 `rgb.txt` table, matched by exact
bytes with ASCII case folding and preserved spaces, and scale by 257. Both
replies carry 32 bytes with zero extra length. Neither request reserves a
cell or XID, changes a map, window or drawable, or emits an event, and the
default map's `QueryColors` still answers `BadValue` for an allocated pixel.

### `core_modern` requests

The `core_modern` profile adds one core request family. The core-only profile
keeps its existing surface and answers every opcode below with `BadRequest`
without touching the tree, properties or pixels.

| Request | Opcode | Supported behavior |
|---|---|---|
| `DestroySubwindows` | 5 | Destroys every immediate child with one `DestroyNotify` per child; the parent stays. |
| `ChangeSaveSet` | 6 | `Insert`/`Delete` one live window created by another client; the caller's own window and the root answer `BadMatch`. On disconnect, saved windows move to the closest ancestor that is not being destroyed with their root-space origin preserved and become root-owned. |
| `ReparentWindow` | 7 | Moves a window under a live parent at the requested interior position; cycles, self-parenting, the root as the moved window and an `InputOutput` child under an `InputOnly` parent answer `BadMatch` before any change. Emits `UnmapNotify`, `ReparentNotify`, then `MapNotify` and re-evaluates viewability. |
| `UnmapSubwindows` | 11 | Unmaps every mapped immediate child with one `UnmapNotify` each. |
| `CirculateWindow` | 13 | Raises the lowest mapped child (`RaiseLowest`) or lowers the highest (`LowerHighest`) and reports `CirculateNotify`; an undefined direction is `BadValue`. |
| `ListProperties` | 21 | One 32-byte reply naming the committed property atoms, with `atoms_len` and one `ATOM` per property. |
| `GrabButton` | 28 | Registers one passive button grab; a conflicting grab by another connection answers `Access`. The admitted subset confines no grab and binds no cursor. |
| `UngrabButton` | 29 | Removes the caller's matching passive button grab; `AnyButton` removes every button and `AnyModifier` every modifier set. |
| `GrabKey` | 33 | Registers one passive key grab with the same conflict rule. |
| `UngrabKey` | 34 | Removes the caller's matching passive key grab. |
| `WarpPointer` | 41 | Moves the logical session pointer while the seat is active, clamps to the screen and honours a `src_window` rectangle; an inactive seat moves nothing. |
| `ChangeProperty(Append)` | 18 | Appends to an existing property of the same type and format and replaces it otherwise; `Prepend` stays `BadImplementation`. |

`BIG-REQUESTS` 1.0 is registered with `core_modern` and provides only
`Enable` (minor 0). Its reply fixes the maximum request length at 1,048,576
four-byte units (4 MiB, both headers included). After a successful `Enable`,
a zero 16-bit length names the next `CARD32` as the total length including both
headers; a declared length below two units closes the connection and a length
above the cap is a bounded protocol failure. Ordinary nonzero `CARD16` lengths
stay under the setup cap.

### ABI major 2 host surface

`xsv_abi_version()` keeps returning 1 and every v1 entry point keeps its
behavior. `xsv_abi_version_v2()` reports 2; `xsv_create_v2` builds an instance
with a v2 event stream, and the v1 and v2 calls do not mix on one instance:

- `xsv_create_v2` validates the whole `xsv_config_v2` before reserving
  anything and returns `XSV_V2_INVALID` without an instance on a bad field.
  `root_width`/`root_height` are 1..=65535 pixels; zero millimetres means
  `floor(pixels / 4)`; `cookie` is 1..=4096 bytes and is deep-copied;
  `max_request_units` accepts 0 (4096) or 4096..=65535, `max_output_bytes`
  accepts 0 (262144) or 1..=67108864, `max_queued_input` accepts 0 (64) or
  1..=65536; every resource quota must be nonzero; `enabled_profiles` must
  close over its dependencies with no reserved bit. `flags` must be 0 or 1;
  flags=0 reads no bytes past the 112-byte prefix. Flags=1 requires a
  complete 128-byte record, nonzero `enabled_profiles`, `xresource_name_len == 10`
  and `xresource_name` pointing to the exact bytes `X-Resource` (no NUL or case
  folding; the 11th byte is never read). Any rejection returns
  `XSV_V2_INVALID` without an instance.
  When configuration and capability admission pass with `flags=1` but the
  instance Atom table cannot allocate all required `X-Resource` type Atoms,
  `xsv_create_v2` returns `XSV_V2_LIMIT` without publishing an instance or
  partial Atom table; the host may retry once Atom resources are available.
- `xsv_adopt_client_v2(instance, fd, role)` checks instance major, role,
  profile and descriptor first and capacity afterwards: a v1 instance, an
  invalid role, a non-Unix/unconnected descriptor, or `XSV_CLIENT_XWM`
  without `xwm_icccm_ewmh` returns `XSV_V2_INVALID`; a full instance or a
  second active XWM returns `XSV_V2_LIMIT`. Every rejection keeps the
  descriptor with the caller.
- Both roles complete standard X11 11.0 Setup inside the library. The
  application role must present `MIT-MAGIC-COOKIE-1` with the copied cookie
  (omission, wrong name or wrong data is Setup Failed); the XWM role must
  present empty auth name and data and is rejected when either is nonempty.
- `xsv_next_event_v2` dequeues one event, writes only the selected record and
  returns `XSV_V2_LIMIT` without dequeuing when the caller's `size` is too
  small. `xsv_next_event` on a v2 instance and `xsv_next_event_v2` on a v1
  instance both return `XSV_V2_INVALID` and consume nothing.
- `xsv_resolve_window_v2` commits one host decision: an accepted map or
  configure applies the decided root geometry, an accepted state request
  advances the window's state version, and a rejected configure answers the
  request window with a `ConfigureNotify` at its current geometry. A stale
  window generation or instance generation returns `XSV_V2_STALE`, a
  duplicate or unknown request returns `XSV_V2_NOT_FOUND`, and a destroyed or
  recreated window cannot be changed by a late completion.

#### ICCCM/EWMH role policy

With `xwm_icccm_ewmh` selected, one XWM role connection per instance owns the
screen's window policy:

- Only the role connection may take `WM_S0` or `_NET_WM_CM_S0`; an ordinary
  connection gets `BadAccess` and the owner is unchanged.
- Only the role connection may write or delete the root properties
  `_NET_SUPPORTING_WM_CHECK`, `_NET_SUPPORTED`, `_NET_CLIENT_LIST`,
  `_NET_CLIENT_LIST_STACKING`, `_NET_ACTIVE_WINDOW`, `_NET_CURRENT_DESKTOP`
  and `_NET_NUMBER_OF_DESKTOPS`; ordinary writes get `BadAccess` with the
  bytes, type, format and item count unchanged. `_NET_WM_DESKTOP` on a client
  window is role-only; the window owner keeps `_NET_WM_NAME`,
  `_NET_WM_VISIBLE_NAME`, `_NET_WM_WINDOW_TYPE` and `_NET_WM_STATE`.
- An ordinary `MapWindow` or geometry `ConfigureWindow` on a managed root
  child (an `InputOutput`, non-override-redirect root child) becomes a
  `WINDOW_REQUEST` event instead of committing. A role request commits
  directly.
- A root `ClientMessage` of type `_NET_WM_STATE` becomes one policy request
  for action 0/1/2 with a supported first atom and either a second supported
  distinct atom or `None`; both slots `None`, a repeated atom, an unknown
  atom, an invalid action or an invalid source indication produce no request
  and the `SendEvent` itself still succeeds. `WM_CHANGE_STATE` IconicState
  becomes a hidden-state request, `_NET_ACTIVE_WINDOW` an activate request
  and `_NET_CLOSE_WINDOW` a `WINDOW_CLOSE_REQUEST`; `WM_DELETE_WINDOW`
  remains a client message the application may ignore.
- The XWM role's resource creations are bounded by `max_xwm_resources` as
  well as the instance total; over that sub-quota the create answers
  `BadAlloc`.

### ARGB Window Visual and `shm_fd`

With `render_argb` selected, Setup advertises one depth-32 ARGB Window Visual
besides the depth-24 root visual, and with `shm_fd` selected MIT-SHM gains the
two descriptor-carrying minors. An ABI major 2 instance selects both through
`enabled_profiles`; the profile itself admits the extension sets it depends on
(RENDER, XFIXES, DAMAGE and SHAPE for `render_argb`; the MIT-SHM request set for
`shm_fd`).

- The `render_argb` RENDER set is the baseline request set without
  `CompositeGlyphs32` (25), `SetPictureTransform` (28) and
  `CreateLinearGradient` (34); those minors answer `BadRequest` on a `render_argb`
  instance without reaching their handlers.
- The depth-32 Visual is a TrueColor `InputOutput` visual with
  `alphaMask=0xff` and 8-bit channels: red `0x00ff0000`, green
  `0x0000ff00`, blue `0x000000ff`, alpha `0xff000000`. It is reported under
  depth 32 only; without `render_argb`, depth 32 stays pixmap storage with no
  visual, and a depth-32 Pixmap is never a Window substitute.
- A depth-32 Window binds a Colormap for that Visual. `CopyFromParent`
  inherits the parent's visual, so a window whose depth differs from its
  parent's must name the Visual explicitly; a depth-24 visual cannot create a
  depth-32 window and vice versa. `GetWindowAttributes` reports the window's
  own visual.
- RENDER pixels on a depth-32 window are premultiplied ARGB; `Over` matches
  `out.rgb = src.rgb + dst.rgb*(1-src.a)` and
  `out.a = src.a + dst.a*(1-src.a)` per channel, rounded once to 8 bits. A
  zero source alpha contributes no colour.
- ABI major 1 keeps its single CPU frame format (`XSV_FORMAT_BGRX8888`, the
  fourth byte is padding) and `xsv_frame_done`. An ABI major 2 instance
  delivers every software frame through `xsv_next_event_v2` as a `FRAME=9`
  event whose inline payload is `xsv_frame_descriptor_v2`; the host decodes
  alpha only from `FRAME.format` (`XSV_FORMAT_V2_BGRX8888` or
  `XSV_FORMAT_V2_ARGB8888`). `BUFFER=8` stays the GPU descriptor event and
  carries no software snapshot.
- A `FRAME` reports `fd_count=0`, `flags=0`, `request_id=0` and
  `status=XSV_V2_OK`; `object_id`/`object_generation` match the surface's
  `SURFACE_UPSERT`, `xid` is the top-level window, `frame_sequence` increases
  inside the surface generation, `byte_len = 4*w*h` and the damage rectangles
  are surface-local. The first `UPSERT` of a generation precedes its first
  frame. `pixels` and `damage` point outside the event record: `pixels` stays
  valid until the token returns, `damage` only until the next ABI call on the
  same instance, so copy it before then if it is needed later.
- `xsv_next_event_v2` treats `size` as the caller's writable capacity: below
  `H = offsetof(xsv_event_v2, payload)` the call answers `XSV_V2_INVALID`,
  below the head tag's inline payload end it answers `XSV_V2_LIMIT` and leaves
  the record, queue, leases and fds untouched. `SURFACE_HIDE`/`SURFACE_DESTROY`
  need `H`; `FRAME` needs `H + sizeof(xsv_frame_descriptor_v2)`; `BUFFER` needs
  `H + sizeof(xsv_buffer_descriptor_v2)`.
- A v2 `FRAME` is settled by `xsv_buffer_done_v2(token, outcome, -1)`: an
  active lease answers `XSV_V2_OK`, a retired lease `XSV_V2_STALE` once and
  `XSV_V2_NOT_FOUND` afterwards, and any other `release_sync_fd` answers
  `XSV_V2_INVALID` while keeping the lease and the caller's descriptor. A
  delivered lease keeps `xsv_destroy` at `XSV_BUSY` until it is settled.
- The software frame pool is charged against `max_bytes` independently of
  drawables and attributes; `max_buffer_bytes` stays GPU-only. One snapshot is
  exactly `4*w*h`. A wire resize beyond the budget answers `BadAlloc` without
  changing the geometry, and an accepted `xsv_resolve_window_v2` decision
  beyond it answers `XSV_V2_LIMIT` while keeping the request pending. When the
  pool or `max_pending_events` credit is exhausted the damage is retained and
  merged, and the next dequeue or lease return delivers the current subtree
  without new drawing. `SURFACE_HIDE` drops undelivered frames; a remap sends
  `SURFACE_UPSERT` before a full-damage first frame.
- Every root-child subtree frame is exported through the frozen surface,
  damage, lease and retirement rules (C-16-C-18); a depth-32 window does not
  add RENDER requests or operands: transforms, gradients, `QueryFilters`,
  non-`nearest` filters and non-default repeat remain outside the profile.
- `_NET_WM_CM_S0` is a compositor-manager ownership probe owned by the XWM
  role connection only; it does not advertise or enable the X Composite
  extension or window redirection.

`shm_fd` adds `AttachFd` (6) and `CreateSegment` (7). Both carry a descriptor
as `SCM_RIGHTS` with the request's first byte; the instance must have
`shm_fd` selected, and both require the same session Unix authentication as the
SysV tier. A received descriptor is validated for size, access and
`read_only` before it is mapped, and a failure closes it and binds no segment.
`CreateSegment` allocates a `memfd`, maps it and returns the descriptor with
its reply; the version reply stays 1.2, so the FD tier is not advertised through
it. Without `shm_fd`, the two minors keep answering `BadRequest`.

#### Optional `input_pairing_v2` extension

`xsv_create_input_pairing_v2` admits the same v2 records with
`core_modern` and `xwm_icccm_ewmh` required and `flags == 0` (the optional
X-Resource selection tail is accepted only by `xsv_create_v2`), returning
`xsv_status_v2`: `XSV_V2_OK` with a new instance, or `XSV_V2_INVALID` with no
instance on a null/malformed configuration, nonzero `flags`, missing required
profile or incomplete request set. `xi2_modern` is optional; selecting it
admits the complete host input
profile, including the XInput 2.3 request set, Generic Events,
the XKEYBOARD 1.0 subset with `LatchLockState`, and the two host input entry
points `xsv_submit_host_input_v2` and `xsv_set_host_keymap_v2`. A selection
missing any required symbol, request or event source is refused with
`XSV_V2_INVALID` and no instance.
`XIGetSelectedEvents` (minor 60) remains outside the frozen host input request set
and is refused with `BadRequest`.
The pairing entry points and core `AllowEvents` (35) are available only on
this instance type; other v1/v2 instances keep their existing behavior.
The two press calls reject them with `xsv_status` value `XSV_INVALID`, while
`xsv_create_input_pairing_v2` returns `XSV_V2_INVALID`. Host input ABI calls also
require a v2 instance with `xi2_modern` selected and return `XSV_INVALID`
otherwise.

- `xsv_submit_host_input_v2` accepts the 48-byte `xsv_host_input_v2` record
  (kinds 1–12) and returns `xsv_status`; `press_id` may be null for ordinary
  injection or non-null to track a press from an authorized slave when
  pairing is enabled. `xsv_set_host_keymap_v2` accepts the 20,984-byte
  `xsv_host_input_keymap_v2` snapshot and returns `xsv_status`. Both reject null
  required pointers before dereferencing and leave state and outputs
  unchanged on failure.

  The earlier `xsv_submit_x05_input_v2` and `xsv_set_x05_keymap_v2` exported
  names are not aliased. Hosts built against them fail symbol resolution on
  this library, report `xi2_modern` as unsupported, and must be rebuilt against
  these declarations.

- `xsv_inject_tracked_press_v2` accepts `ButtonPress` (2) and `KeyPress` (4)
  only and returns `xsv_status`: `XSV_OK` (0) with a nonzero process-wide
  press credential written to `press_id`, `XSV_INVALID` (3) for null or
  malformed records or a non-extension/stopped instance, `XSV_LIMIT` (2)
  when queue and frozen-pending capacity or press IDs are exhausted,
  `XSV_BUSY` (4) while the seat is inactive or transitioning, and
  `XSV_FATAL` (7) on terminal failure. Record validation precedes instance
  state; failures leave `press_id` and the queue unchanged. A duplicate
  press while its control is down still queues and then expires without
  emitting a second press; an ordinary or XTEST release retires the
  credential with that control.
- `xsv_finish_tracked_press_v2` has separate API status and result outcome.
  It returns `xsv_status`: `XSV_INVALID` (3) for null/malformed records,
  invalid mode, non-extension or stopped instances; `XSV_BUSY` (4) while an
  accepted DEACTIVATE is still pending; `XSV_NOT_FOUND` (6, distinct from
  the v2 status enum) for a missing or stale-period credential; `XSV_AGAIN`
  (1) for mode 1 while the press is still queued; `XSV_FATAL` (7) on
  terminal failure; and `XSV_OK` (0) with a fully written result record for
  a settled press. Failures never write `result`. Success preserves the
  caller-provided leading `size` and `abi_version` fields, overwrites every
  remaining result field, and sets `reserved` to zero.
- Under `XSV_OK`, `xsv_press_result_v2.outcome` is `RELEASED` (1) with
  `reason=0` and `release_count>=1`, or `CANCELLED` (2) with
  `release_count=0` and a reason: `1` host mode-2 cancellation, `2` grab
  blocked or active-grab route mismatch, `3` unproven/replayed or no
  longer legal original recipient, or `4` insufficient per-client output
  budget. Mode 1 in FIFO returns `XSV_AGAIN` and preserves `result`, not a
  cancelled outcome. `RELEASED` writes one core
  `ButtonRelease`/`KeyRelease` per recorded core recipient and one cooked
  `XI2` release per recorded `XI2` recipient only after every recipient,
  active grab generation, Control and output-budget check passes;
  `CANCELLED` emits no wire event. Mode 2 also reports `XSV_OK / CANCELLED`
  with reason `1`.
- Extended instances serve core passive button/key grabs, synchronous and
  asynchronous pointer/keyboard grabs, implicit pointer grabs, `owner_events`
  and cross-device freeze with `AllowEvents` modes 0–7. `AllowEvents`
  checks its timestamp against grab activation and current seat time;
  replay only reprocesses the event whose reported delivery caused a sync
  freeze (not an explicit grab or a queued press), and thaw state is bounded
  to the active grab lifetime. Foreign grab owners cannot thaw or replay
  another client's grab. Unmapping, destroying or recreating a recipient
  window, disconnecting its client or starting a new activation invalidates
  the delivered recipient proof for a later finish; with no active grab the
  original legal recipient set still receives the paired release directly.

## Events

Structure events `CreateNotify` (16), `DestroyNotify` (17), `UnmapNotify` (18),
and `MapNotify` (19) are emitted to `StructureNotify` (1<<17) and
`SubstructureNotify` (1<<19) selections.

`Expose` (12) is delivered to `Exposure` (1<<15) selections of newly viewable
windows after their map notifications, with window-local rectangles whose
contiguous batch ends at `count = 0` (C-56). `PropertyNotify` (28) is delivered
to `PropertyChange` (1<<22) selections on each committed property replacement
with `state = NewValue` and on an actual property removal with
`state = Deleted`, before mapping included, carrying the server time
(C-50, C-139).
Both use the recipient connection's byte order and last processed sequence.

Selection events use the same recipient order and sequence rules (C-163,
C-164). A replaced or cleared owner receives one `SelectionClear` (29) naming
the owner window, selection and accepted change time. `ConvertSelection`
sends one `SelectionRequest` (30) to the live owner. An unowned selection
sends the requestor a `SelectionNotify` (31) with property `None`; the owner
completes an owned conversion by writing the requestor's property and sending
`SelectionNotify` through `SendEvent`, which delivers it with the synthetic
bit set (C-143).

The input subset emits `KeyPress` (2), `KeyRelease` (3), `ButtonPress` (4),
`ButtonRelease` (5), `MotionNotify` (6), `EnterNotify` (7), `LeaveNotify` (8),
`FocusIn` (9), and `FocusOut` (10) in the X11 32-byte layouts, in the recipient
byte order, carrying the recipient's last processed sequence.

- `PointerMotionMask` (1<<6) selects every motion record.
- Key events start at the focus window and propagate up the parent chain until
  a window selects them; `BadImplementation`-free focus changes follow normal
  X11 revert rules.
- Button events are delivered to the pointer window, or through the active
  pointer grab; `owner_events` prefers the pointer window when it selects the
  event.
- Crossing and focus events describe pointer-path and focus changes; an
  unmapped or destroyed focus window reverts to its closest viewable ancestor,
  `PointerRoot`, or `None` according to the current revert policy.

## Injected input and seat

The host supplies root-space coordinates, keycodes, and button transitions
under one seat authority (`docs/../include/libxserver.h`). Injected keycodes
are delivered verbatim as X keycodes; the fixed modifier map is:

| Modifier | Keycodes |
|---|---|
| Shift | 50, 62 |
| Lock | 66 |
| Control | 37, 105 |
| Mod1 | 64, 113 |
| Mod2 | 77 |
| Mod3 | 78 |
| Mod4 | 133, 134 |
| Mod5 | 79 |

The seat starts inactive. Ordinary input is refused with `BUSY` while inactive
or cancelling, and with `LIMIT` when the FIFO is full. `DEACTIVATE` is always
accepted, drops queued ordinary input, supersedes a pending activation, and
commits on the next positive-budget dispatch: pressed buttons release first,
then keys, in ascending X number within each group, using pre-transition state
and normal grab routing; remaining grabs end; crossing and focus events are
applied; pressed and modifier state clears; X focus and revert become `None`.
`ACTIVATE` is refused with `BUSY` while active or transitioning; the next
positive-budget dispatch hit-tests current coordinates, sends crossing events,
and resumes ordinary input without restoring old focus, grabs, or pressed
state. Unmatched releases are ignored.

## Embedded host

- Only mapped root-child `InputOutput` windows have surface identities, and an
  identity is never reused: `HIDE` is reversible, `DESTROY` retires the
  identity, and a replacement XID gets a new one.
- `UPSERT` carries root-space geometry, stacking index, and
  `override_redirect`. `override_redirect` is a presentation hint only: it
  grants no focus or grab.
- A `FRAME` transfers one immutable CPU frame with a fresh token. Memory order
  is B, G, R, X; stride is `width * 4`; damage is surface-local. A mapped
  surface's first frame carries full-surface damage. Queued frames coalesce
  accumulated damage, and a surface keeps its damage while its queued frame
  credit or the global delivered-lease bound is exhausted; returning a lease
  delivers that retained damage.
- Returning the first valid token after retirement reports `STALE`; repeated
  or unknown tokens report `NOT_FOUND`.
- `xsv_stop` and reported `FATAL` discard queued events, retire surfaces, and
  keep delivered leases readable. `xsv_destroy` reports `BUSY` while any lease
  is outstanding. Event reads report `AGAIN` after a clean stop and `FATAL`
  after a failure.
- Limits bound adopted clients, request size, pixel storage, surface
  identities, undelivered frames per surface, delivered leases, queued input,
  and per-client wire output. A slow client that exceeds the output bound is
  disconnected with cleanup rather than buffered without bound; queued output
  is tracked with a level-triggered write interest instead of renewed wakeups.
- Queued host events are derived-bounded from those limits. When the queue is
  full, dispatch stops processing further requests and stops renewing
  readiness instead of growing the queue or dropping notifications; draining
  events resumes progress and stop remains available.
- A `FATAL` is reported when the library's own poll descriptor becomes
  unusable (for example a closed borrowed descriptor); teardown then preserves
  lease pixels, and `AGAIN` becomes `FATAL` for event reads.

## Errors and exclusions

- Unsupported opcodes or extension minors -> `BadRequest`.
- Oversized or misshaped frames and wrong value-slot counts -> `BadLength`.
- Undefined mask bits, invalid classes/values, bad GX functions -> `BadValue`.
- Unknown windows/drawables/GCs and cross-client creation -> `BadWindow`,
  `BadDrawable`, `BadGC`, or `BadIDChoice` as applicable.
- `InputOnly` draw destinations, depth/class mismatches, out-of-bounds
  `GetImage`, `XYPixmap`, and `ZPixmap` at depth 1 -> `BadMatch` or
  `BadImplementation` as applicable; `XYBitmap` on depths other than 1 and a
  `CreatePixmap` depth outside 1/4/8/24/32 -> `BadValue`.
- Reparent/other visuals, colormap installation, cell allocation and color
  writes (`InstallColormap`, `AllocColorCells`, `StoreColors`), any color
  allocation on a client-created map, bitmap backgrounds,
  `Prepend`/`Append` property modes, font loading,
  `SetModifierMapping`, `ChangeKeyboardMapping`, pointer remapping, pointer
  warping, passive grabs, and cursor recoloring or image queries are outside
  the subset.
- No host callbacks, re-entry, threads, GPU sharing, or stable release ABI.

## Extensions

- The default registry is empty: `ListExtensions` is empty, a missing
  `QueryExtension` reports `present = 0` with zero bases, and extension-range
  opcodes yield `BadRequest`.
- `xsv_config` version 2 appends `enabled_extensions`. `0` selects core-only;
  bits `0x1` (XC-MISC), `0x2` (SHAPE), `0x4` (RENDER), `0x8` (XFIXES plus
  DAMAGE as a pair), `0x10` (Present with Generic Events), `0x20`
  (XKEYBOARD), `0x40` (RANDR), `0x80` (MIT-SHM), `0x100` (XInput 2.0) and
  `0x200` (XTEST 2.1) are selectable; unknown
  bits or selections this artifact does not link return `XSV_INVALID` without
  creating an instance. Version 1 records keep their v0 behavior and ignore
  trailing bytes. The profile is fixed per instance.
- The support matrix describes every other profile bit with the listed
  extension clear.
- Registration is complete before the first client; a descriptor without a
  handler for every declared request prevents service. Major opcodes use
  128–255; ordinary-event ranges use 64–127, each covering every relative event
  code its protocol assigns and never overlapping another extension's range;
  error ranges use 128–255. Bytewise
  name order fixes allocation, sparse ranges reserve their holes, and
  duplicates, invalid descriptors, or exhausted ranges prevent service.
- The test profile registers `LIBXSERVER-TEST` (major 1, minor 0). Its
  `Echo32` request (minor 1) returns its `CARD32` argument. The profile is
  test-only; builds that do not register it advertise no extension.

## RENDER 0.11

`xsv_config` version 2 with `XSV_EXTENSION_RENDER` (`0x4`) registers the
standard `RENDER` extension at major version 0, minor version 11. The selection
is independent of SHAPE and XC-MISC; `ListExtensions` reports the selected
names in bytewise name order. RENDER reserves error offsets 0–4 and no
ordinary events. The subset covers
`QueryVersion` (0), `QueryPictFormats` (1), `CreatePicture` (4),
`ChangePicture` (5), `SetPictureClipRectangles` (6), `FreePicture` (7),
`Composite` (8), `Trapezoids` (10), `CreateGlyphSet` (17), `FreeGlyphSet` (19),
`AddGlyphs` (20), `FreeGlyphs` (22), `CompositeGlyphs8` (23),
`CompositeGlyphs16` (24), `CompositeGlyphs32` (25), `FillRectangles` (26),
`CreateCursor` (27),
`SetPictureTransform` (28), `SetPictureFilter` (30), `CreateSolidFill` (33)
and `CreateLinearGradient` (34); other well-framed minors are `BadRequest`.

`CreateCursor` (27) requires negotiating at least 0.5; `SetPictureFilter` (30)
and `SetPictureTransform` (28) require at least 0.6; `CreateLinearGradient`
(34) requires at least 0.11, an intentional narrowing of upstream RENDER,
which defines that request at 0.10. Without the required version they answer
`BadRequest`, as on a connection that never negotiated. `Composite` (8)
requires prior negotiation at any supported version; on the selected RENDER
major its complete 36-byte frame is checked first (`BadLength`), then prior
negotiation (`BadRequest`), before operator or operand checks (C-70). The
glyph requests need prior negotiation at any supported version, and
`FreeGlyphs` (22) needs at least 0.3.

- `SetPictureFilter` (30) accepts the exact names `nearest` and `bilinear`
  with no parameters on a live caller-owned drawable Picture or the admitted
  gradient Picture; `nearest` is the drawable default. Framing is `BadLength`
  before the 0.6 gate, and a complete frame below 0.6 is `BadRequest`. Another
  name, extra parameters or a solid Picture is `BadMatch`, and a missing,
  foreign or wrong-type Picture uses the RENDER `Picture` error offset (C-204).
- `SetPictureTransform` (28) replaces only the named Picture's transform with
  `[[sx, 0, tx], [0, sy, ty], [0, 0, 1]]`, where each scale is exactly `+1`
  or `-1` in 16.16 and both translations are any signed 16.16 value. It checks
  framing (`BadLength`), prior 0.6 negotiation (`BadRequest`), a live
  caller-owned Picture (`Picture`), an eligible type (drawable-backed or the
  gradient Picture; a solid is `BadMatch`), a zero determinant (`BadValue`),
  then the bounded subset (`BadRequest`). Identity is the default; `ChangePicture`
  and `SetPictureFilter` do not reset it, and freeing the Picture or its owner
  disconnecting discards it. Sampling maps each untransformed source sample
  center through the matrix once with exact signed fixed-point arithmetic;
  `nearest` floors the mapped coordinate to select one source pixel, while
  `bilinear` derives the four centered taps from the mapped point. Each tap is
  checked against the source clip before `Repeat` and drawable bounds, and a
  clipped tap suppresses the destination write (C-64–C-70).
- `CreateLinearGradient` (34) claims a free XID for a source-only Picture with
  no drawable. It admits exactly two stops whose 16.16 positions lie in
  `[0,1]` and increase strictly; stop colors are four straight 16-bit channels.
  A malformed frame is `BadLength`, an occupied XID `BadIDChoice`, a
  zero-length vector and out-of-range or non-increasing stops `BadValue`, and
  another stop count `BadImplementation`, all without creating a Picture. The
  Picture is a valid source for `Trapezoids` and, with `Src` or `Over`,
  `mask=None` and a live caller-owned drawable-backed destination, for
  `Composite` (ADR-019, C-64, C-67, C-70). A `Composite` with a gradient in
  any role follows C-70's ordered checks: undefined operator `PictOp`, then
  source, mask and destination resolution `Picture`, then the role rules
  (gradient as mask or destination, or a nonzero mask with a gradient
  source `BadMatch`), then the operator (`Src`/`Over` admitted, `Clear` and
  `Saturate` `BadMatch`, other defined operators `BadImplementation`). Its
  sampling registers the destination pixel at `src-x + ix - dst-x` plus one
  half before the Picture transform, reuses the `Trapezoids` sampler, and
  writes only the part of the rectangle inside the destination clip (C-64,
  C-66, C-67, C-69, C-71, C-209).
- `CreateCursor` (27) claims a core `CURSOR` ID from a caller-owned ARGB32
  pixmap Picture, capturing its premultiplied pixels and an in-bounds hotspot;
  the captured image survives `FreePixmap` and repainting, a solid source or an
  out-of-bounds hotspot is `BadMatch`, other live drawable Pictures are
  `BadImplementation`, and an unavailable Picture uses the RENDER `Picture`
  offset and an invalid new ID `BadIDChoice` (C-205). Bound through `CWCursor`
  or `XIChangeCursor`, a freed cursor ID is `BadCursor` and `None` clears the
  window or device binding (C-206).
- `QueryVersion` caps the reply at 0.11, comparing major then minor. Setup in a
  RENDER profile adds depth-8 and depth-32 pixmap formats without visuals;
  depth-8 read-back uses one byte per pixel with 32-bit row padding.
- `QueryPictFormats` returns A1, A8, XRGB24, and ARGB32 as Direct formats with
  instance-stable IDs and `Colormap=None`, one screen with ARGB32 fallback,
  depths 1/8/24/32, only the root visual mapped to XRGB24, and subpixel order
  `Unknown`.
- Pictures are owner-scoped XIDs over a live drawable or a solid color and
  share drawable pixels while keeping separate attributes. `FreePixmap` keeps
  the pixels charged until the last picture of that pixmap is gone; destroying
  a window retires all its pictures. `Clear`, `Src`, `Over` and, for
  `Composite` only, `OutReverse`, `Add` and `Saturate` are supported (C-70).
  `Clear` zeroes every stored channel including alpha and ignores source and
  fill colors, while `Src`/`Over` use premultiplied 16-bit channels masked by
  the mask picture's alpha with one rounding to the destination code.
  `OutReverse` and `Add` require a live caller-owned drawable-backed source
  and destination Picture in a C-63 format and either `mask=None` or a live
  caller-owned drawable-backed A1/A8 Picture. With `S' = m x S` and
  `As' = S'.alpha` over premultiplied channels including alpha, `OutReverse`
  computes `D x (1 - As')` and `Add` computes `min(1, D + S')` independently
  per channel (C-169). A1/A8 masks contribute scalar alpha with RGB zero,
  XRGB24 has implicit opaque alpha, bilinear source and mask tap weights carry
  into composition with one ties-up rounding to the destination code, and a
  clipped source or mask tap suppresses both the write and its damage.
  Operand validation resolves source, mask and destination in that order,
  then checks destination (`BadMatch` if non-drawable), source and explicit
  mask (`BadImplementation` if not drawable or not A1/A8), and applies C-25
  limits before any write (C-70). `Saturate` adds the masked source scaled by
  `min(1, (1 - Ad) / As)` to the destination, keeps the destination when the
  masked source alpha is zero, and leaves an opaque destination unchanged.
  Source and mask reads snapshot before the destination changes.
- Picture clips are the rectangle union at their origin; `ChangePicture` can
  move the origin or remove the clip with `ClipMask=None`. `Repeat=None` and
  `Normal` are accepted on drawable pictures: window pictures sample `Normal`
  as `None`, and only pixmap sources tile. `PolyMode=Precise` and `Imprecise`
  are both accepted and use the same polygon coverage. `Pad`/`Reflect` and
  unsupported protocol-legal attributes are `BadImplementation`, unknown bits
  or invalid enums are `BadValue`. On the gradient Picture, `ChangePicture`
  dispatches by `valueMask`: a zero mask is a no-op; only the exact `Repeat`
  bit with `None` or `Pad` succeeds; any other defined bit or combination is
  `BadMatch`, and an unknown bit is `BadValue` first. The gradient has no clip,
  and `SetPictureClipRectangles` on it is `BadMatch` (C-65, C-66).
- `Trapezoids` samples A1 at the pixel center and A8 on a centered 17×15 grid.
  A1/A8 coverage saturates across the list before one composite; with mask
  format `None` each trap composites once in order using `PolyEdge`.
  Horizontal or crossed sides are `BadValue` before any write. A gradient
  source first applies C-69 registration in continuous source coordinates,
  then the Picture transform once, then the nearest or bilinear tap rule and
  the per-tap `Repeat` before straight-channel interpolation and
  premultiplication. Missing drawables, `InputOnly`, and format mismatches use
  `BadDrawable`/`BadMatch`; unknown formats, pictures, and operators use the
  RENDER error offsets.
- `CreateGlyphSet` (17) claims a free XID for an empty Direct A8 set whose
  `CARD32` glyph IDs are local to it. `AddGlyphs` (20) pairs the ID and metric
  arrays with the glyph images: each A8 row is padded to four bytes, padding is
  not coverage, and the payload must match the declared metrics exactly. A
  metrics-only glyph keeps its advance, and the last entry for an ID in one
  accepted upload wins. `FreeGlyphs` (22) removes only listed IDs that all
  exist, `FreeGlyphSet` (19) retires the set, and disconnect retires every set
  its owner held; a reused set XID starts empty. Entries, padded pixels and
  sets are charged against the instance storage bound (C-208).
- `CompositeGlyphs8`, `CompositeGlyphs16` and `CompositeGlyphs32` (23, 24, 25)
  draw the glyph-element stream with `Over` only, from a supported Picture
  including a solid fill, to a live XRGB24 or ARGB32 Picture. Minor 25 is
  admitted only in the full `render` profile; a `render_argb` instance
  answers `BadRequest`. A gradient
  Picture is not a supported source or destination and gives `BadMatch`. The
  pen starts at the drawable origin, each element's signed deltas apply before
  drawing, a glyph is placed at the pen minus its bearings, and its signed
  advances move the pen without wrapping.
  `src-x`/`src-y` align to the pen after the first element's deltas and stay
  aligned through later elements. The source is sampled for every glyph before
  the first write, so a source that aliases the destination still returns
  pre-request pixels; each placement is clipped to the drawable before any
  coordinate is narrowed. With mask format `None` each glyph's coverage
  composites in list order; with advertised A8 the coverage saturates and
  composites once. A fully clipped source writes nothing and reports no damage.
  Minor 25 uses the same 28-byte header and 8-byte element prefixes with
  `CARD32` IDs in connection order. A zero-count element moves the pen without
  drawing, a complete `0xff` switch is excluded, and a truncated element,
  switch or ID list is `BadLength`. Its ordered checks are framing
  (`BadLength`), negotiation (`BadRequest`), undefined operator (`PictOp`),
  source then destination (`Picture`), unknown mask format (`PictFormat`),
  header glyph set (`GlyphSet`), forbidden gradient or solid destination
  (`BadMatch`), other unsupported Picture form, defined non-`Over` operator,
  known non-A8 mask format or complete switch (`BadImplementation`), first
  missing full-width glyph (`Glyph`), then storage, scratch or work exhaustion
  (`BadAlloc`). For minors 23/24 a glyph-set switch is `BadImplementation`
  whatever set it names, as are a known non-A8 glyph or mask format and a
  defined but unsupported operator; unknown formats, pictures, operators or
  glyphs use the RENDER error offsets, a solid destination or a missing
  `FreeGlyphs` ID is `BadMatch`, an invalid new set ID is `BadIDChoice`, a
  malformed frame is `BadLength` and exhausted storage or drawing work is
  `BadAlloc`. A rejection creates, replaces, removes or draws nothing and
  reports no damage; a later valid request stays usable (C-209, C-210).
- Window pictures respect visibility, stacking, and the SHAPE clip. Writes
  commit before read-back and contribute damage to a later host frame.

## SHAPE 1.1

`xsv_config` version 2 with `XSV_EXTENSION_SHAPE` (`0x2`) registers the standard
`SHAPE` extension (major version 1, minor version 1). The selection is
independent of XC-MISC; `0x3` enables both and `ListExtensions` reports them in
bytewise name order. SHAPE adds one ordinary event (`ShapeNotify` at relative
0) and no error codes.

- `QueryVersion` (minor 0) takes no arguments and returns 1.1. Minor 1–4 are
  `Rectangles`, `Mask`, `Combine`, and `Offset`; minors 5–8 are
  `QueryExtents`, `SelectInput`, `InputSelected`, and `GetRectangles`.
- Client `Bounding`, `Clip`, and `Input` regions use the window's interior
  origin. `Rectangles` installs the union of its list (possibly empty); `Mask`
  installs set bits of a depth-1 pixmap and `None` removes the region; `Offset`
  moves an existing region and leaves an absent one absent.
- Every source is translated by the request offset before the operation.
  `Set` installs the source; with an explicit destination `Union` and
  `Intersect` combine both, `Subtract` removes the source from the
  destination, and `Invert` removes the destination from the source. An absent
  destination leaves `Union` absent, installs the source for `Intersect`,
  subtracts from the default for `Subtract`, and becomes empty for `Invert`.
- `QueryExtents` and `GetRectangles` report client regions without effective
  clipping; an absent region reports the window default and a false shaped
  flag. Effective bounding intersects the client bounding with the default;
  effective clip and input also intersect effective bounding. Effective clip
  limits output and child visibility, and pointer hit testing skips windows
  outside effective input.
- A visible shape change damages the affected surface and zeroes pixels
  outside effective bounding; areas inside bounding but outside clip show
  `BorderPixel`. `ShapeNotify` follows each connection's own `SelectInput`
  selection and uses its byte order and sequence.
- Invalid kinds, operations, ordering values, and selection booleans are
  `BadValue`; a false ordering claim, a `Clip` operation on `InputOnly`, a
  wrong-depth mask, or an `InputOnly` clip source is `BadMatch`; missing
  windows and non-`None` pixmaps report `BadWindow` and `BadPixmap`. Root
  bounding edits are ignored without changing the root.

## Native xeyes core startup

The startup additions serve an unchanged Xt application without adding an
extension or a host dependency (C-47–C-57).

- Atoms are instance resources: IDs 1–68 keep their X11 names, a new name is
  created above them once, and the mapping survives every client disconnect.
  `only-if-exists` never creates, invalid booleans are `BadValue`, and an
  exhausted table is `BadAlloc`.
- Properties belong to a window and store the type atom, format, and payload.
  Format 8 keeps its bytes; format 16 and 32 elements are decoded from the
  writer's order. `GetProperty` answers with an empty success reply unless the
  property exists and matches a nonzero requested type, and a large
  `long-length` only bounds the returned window.
- `PutImage` copies the frozen 48×32 depth-1 upload without GC color mapping;
  a payload length that disagrees with the scanline stride is `BadLength`, and
  a depth-mismatched GC is `BadMatch` without touching the target pixels.
- `ClearArea` with no background leaves pixels unchanged; `MapSubwindows` and
  first visibility follow C-55 and C-56, and a depth-24 `PolyFillArc` draws
  full ellipses inside the parent's effective shape.

## GTK3 probe core closure

These core requests are served in every profile and need no extension
negotiation (C-142–C-153).

- `GetAtomName` returns the shared name bytes without a terminator and with
  zero padding; `None` and undefined IDs are `BadAtom`.
- `SendEvent` targets every connection whose selection intersects the request
  mask, or only the destination's creator when the mask is zero, and ignores
  active grabs. With no match and `propagate=True` it ascends to the first
  matching ancestor and stops at the root or an empty mask. `ClientMessage`
  formats 8/16/32 keep their payload while numeric fields are re-encoded in
  the recipient order; the synthetic bit and recipient sequence are set on
  delivery. Other core layouts, `PointerWindow`/`InputFocus`, undefined masks,
  formats and event codes are rejected without delivery.
- `TranslateCoordinates` reports `same_screen=True`, signed destination-local
  coordinates from committed interior origins without clamping, and the
  topmost mapped immediate child containing the point including its border
  and input shape.
- `CopyArea` copies between equal-depth drawables at depths 4, 8, 24 and 32,
  including a depth-24 `InputOutput` window source. A depth-1 bitmap operand
  is `BadImplementation`; `InputOnly`, unequal depths and a GC of another
  depth are `BadMatch`. Only bits inside the drawable depth participate. A
  window source supplies only its visible pixels, so obscured, out-of-bounds
  and nonviewable source regions have no available pixels. It applies the GC
  function and plane mask, clips to both draws, child stacking, shape and the
  translated GC region clip, and reads pre-copy pixels for overlap.
  Destination pixels with no source take a solid window background or stay
  unchanged with `BackgroundPixmap=None`. With `GraphicsExposures` on it
  sends one `GraphicsExposure` per hole ending at `count=0`, or one
  `NoExposure`; DAMAGE covers only written pixels.
- `CreateColormap` claims an ID for a read-only TrueColor map and never
  installs it. `QueryColors` decodes client maps with the C-60 masks and
  rejects any pixel with a set high byte. `CreateWindow` may bind a live map
  on a depth-24 `InputOutput` window; `GetWindowAttributes` reports it with
  `map_is_installed=False`. An explicit `CopyFromParent` (wire 0) inherits
  the parent window's live map, including the setup default; a retired
  parent map or an `InputOnly` child is a `BadMatch` with no window.
  `FreeColormap` retires the ID, clears every surviving binding to `None`,
  and sends one `ColormapNotify` with `new=True`, `state=Uninstalled` per
  `ColormapChange` subscriber. The setup default is never retired by a free.

## XC-MISC 1.1

`xsv_config` version 2 with `XSV_EXTENSION_XC_MISC` (`0x1`) registers the
standard `XC-MISC` extension (major version 1, minor version 1). It adds no
events, errors, or extension dependencies; `ListExtensions` reports the name
and `QueryExtension` reports a dynamic major in 128–255 with zero bases.

- `GetVersion` (minor 0) returns 1.1 for every client version. `GetXIDRange`
  (minor 1) and `GetXIDList` (minor 2) need no preceding version exchange.
- The range reply carries one contiguous span inside the connection's setup
  allocation, or zero start and count. The list reply's `ids_len`, four-byte
  reply length, and returned IDs agree; a request for zero IDs returns an
  empty list when its header fits.
- Each connection may hold 4,096 unconsumed grants; one reply grants at most
  256 IDs. Grants are nonzero setup IDs that are neither live nor already
  reserved, and list length is also bounded by `max_output_bytes` with a
  32-byte header and four bytes per ID.
- A grant counts only when its reply is queued. A successful window, pixmap,
  GC, XFIXES region, or DAMAGE create consumes that ID's grant in the same
  commit; a failed create leaves it intact. Freeing the resource or closing the connection makes the
  ID eligible again. A reply that cannot be admitted commits no grant.

## XFIXES 2.0 selection input and regions

`xsv_config` version 2 with `XSV_EXTENSION_XFIXES_DAMAGE` (`0x8`) registers the
standard `XFIXES` extension together with `DAMAGE` 1.1. Either both are present
or the selection fails; a partial pair never creates an instance. XFIXES
declares `SelectionNotify` at relative event 0 and `BadRegion` at relative
error 0. The protocol also assigns `CursorNotify` at relative event 1; both
event slots stay reserved so no other extension can be allocated a code that
collides with it (C-9, C-72).

- `QueryVersion` (minor 0) caps the offered pair at 2.0 in major/minor order,
  per connection. `SelectSelectionInput` requires a negotiated major of at
  least 1; region requests require at least 2. Excluded and out-of-set minors
  yield `BadRequest`.
- `SelectSelectionInput` (minor 2) subscribes one live window to
  `SetSelectionOwner` (0), `SelectionWindowDestroy` (1) and
  `SelectionClientClose` (2) for one defined selection atom; a zero mask
  removes that subscription and a later nonzero mask installs it again. An
  unknown window, undefined atom or mask bit outside `0x7` is `BadWindow`,
  `BadAtom` or `BadValue` and leaves the existing subscription untouched.
- Each committed ownership change sends one `SelectionNotify` per matching
  subscription with the subscriber's window, the current owner (or `None` for
  retirement), the selection, the server time and the ownership timestamp.
  Rejected changes send none, and destroying the subscribing window or closing
  its connection drops the subscription.
- `CreateRegion` (minor 5) claims an ID and installs the union of its
  rectangles; `DestroyRegion` (10) releases it. Origins are signed, sizes are
  unsigned, zero-area rectangles contribute nothing, and geometry is clipped
  to the pixman 16-bit domain `[-32768, 32767)` without wrapping.
- `CopyRegion` (12), `UnionRegion` (13), `IntersectRegion` (14), and
  `SubtractRegion` (15) replace an existing destination from snapshots of the
  sources; `TranslateRegion` (17) moves a region and re-clips it;
  `RegionExtents` (18) writes the tight bounding rectangle or an empty region.
- `FetchRegion` (19) returns tight extents and nonoverlapping YX-banded
  rectangles, with two four-byte reply units per rectangle and no separate
  count. An empty region has zero extents and no rectangles. Exact extents and
  rectangles are kept when every origin and span fits. Otherwise one
  enclosing rectangle carries the same extents, moving only a minimum axis
  coordinate above 32767 back to 32767 and keeping both far edges; the region
  resource itself keeps the exact logical set. If either enclosing span
  exceeds 65535, the request is `BadImplementation` and the region is
  unchanged.
- `SetGCClipRegion` (20) stores a snapshot of the region with a signed origin,
  or `None` to remove it. Core fills intersect that clip, translated by the
  origin, with drawable bounds, child visibility, and the effective SHAPE
  clip. An empty snapshot suppresses drawing; moving or destroying the source
  region never changes an installed clip.
- `SetCursorName` (23) interns the exact name bytes and associates the atom
  with the caller's live cursor, without replacing the image, routing input or
  emitting an event (C-207). An absent, foreign or wrong-type cursor is
  `BadCursor` before any name is interned; name and image queries stay
  `BadRequest`.
- Region operands must be live and owned by the requesting connection; absent,
  foreign, wrong-type, or forbidden `None` operands yield `BadRegion`. Only a
  GC's owner may install its clip; a missing or foreign GC yields `BadGC`.

## DAMAGE 1.1

The pair selection also registers `DAMAGE` (major 1, minor 1) with
`DamageNotify` at relative event 0 and `BadDamage` at relative error 0.

- `QueryVersion` (minor 0) caps the pair at 1.1 per connection. `Create` (1),
  `Destroy` (2), and `Subtract` (3) require a negotiated version; `Add` (4)
  requires 1.1. Requests before negotiation and excluded minors yield
  `BadRequest`.
- `Create` claims a monitor ID for one drawable and report level. Only the
  owner may use or destroy the monitor. A viewable window starts with its
  visible interior as initial damage; a pixmap or unmapped window starts
  empty. Destroying the window or freeing the pixmap ends its monitors, and
  reused drawable IDs never resume old monitors.
- Each level keeps its own accumulation: `RawRectangles` reports every
  nonempty source, `DeltaRectangles` reports only new coverage,
  `BoundingBox` reports the accumulated extents when they grow, and
  `NonEmpty` reports the empty-to-nonempty transition with the whole drawable.
  Multi-rectangle reports set the `0x80` more bit on all but the last event.
- `Subtract` removes the intersection of `repair` and the accumulation
  (`None` removes all), writes what was removed into `parts` when present, and
  immediately reports a nonempty remainder in the monitor's form. With no
  remainder no event is sent. `RawRectangles` validates operands without
  changing `parts` or reporting.
- Damage comes from committed X pixel writes and from `Add`, clipped to the
  drawable. Host frames and visibility changes add no X damage; events do not
  wait for frame presentation. Events carry the recipient's byte order and
  sequence, the watched and monitor XIDs, level and more bit, drawable-local
  `area`, screen-relative interior `geometry` for windows, `(0, 0)` origin for
  pixmaps, and one timestamp per report. If every logical report rectangle has
  an expressible origin and extent, those exact YX-banded rectangles and their
  `more` bits are kept. Otherwise one enclosing rectangle carries the tight
  bounds, moving only a minimum axis coordinate above 32767 back to 32767 and
  keeping both far edges; it may include pixels outside the effective draw
  clip, and that single event clears `more`.
- Absent, foreign, or wrong-type monitor IDs yield `BadDamage`; missing or
  wrong-type drawables yield `BadDrawable`; `InputOnly` drawables yield
  `BadMatch`; undefined levels yield `BadValue`.

## XKEYBOARD 1.0

`xsv_config` version 2 with `XSV_EXTENSION_XKB` (`0x20`) registers the standard
`XKEYBOARD` extension independently of every other bit. `ListExtensions`
reports it after the other names in bytewise order. It reserves ordinary event
offset 0 (`StateNotify`, subtype 2 in the event data byte) and error offset 0
(`Keyboard`). A selection whose twelve handlers are not all present returns
`XSV_INVALID` without creating an instance.

- The admitted requests are `UseExtension` (0), `SelectEvents` (1), `GetState`
  (4), `GetControls` (6), `GetMap` (8), `GetCompatMap` (10),
  `GetIndicatorState` (12), `GetIndicatorMap` (13), `GetNamedIndicator` (15),
  `GetNames` (17), `PerClientFlags` (21) and `GetDeviceInfo` (24). Every other
  well-framed minor, including all write requests, yields `BadRequest` and
  leaves the session usable.
- `UseExtension` always reports server 1.0 and supports client major 1. Other
  admitted requests require a prior successful exchange on the same
  connection; without one they return `BadAccess`. A failed exchange does not
  initialize a connection, and repeating an exchange does not reset one.
- `UseCoreKbd` (`0x100`) and device `3` address the sole keyboard; replies and
  events name device `3`. Other selectors yield `Keyboard` with `BadDevice`.
  Invalid frame shapes yield `BadLength`; undefined mask bits and invalid
  slices yield `BadValue`; overlapping or stray component fields yield
  `BadMatch`.
- `GetDeviceInfo` is admitted only with an empty feature mask: it reports
  device `3` and the keyboard name `libxserver keyboard`, with zero present,
  supported and unsupported masks and no button action or LED feedback
  records. A nonempty `wanted` mask, or an `allButtons` value above one, yields
  `BadValue`; the read changes no state and produces no event.
- The map is static: one group, X keycodes 8–255, the C-89 real modifier
  table, `qwertyuiop`/`asdfghjkl`/`zxcvbnm` on 24–33, 38–46 and 52–58 as
  `ALPHABETIC`, `1234567890` with `!@#$%^&*()` on 10–19 as `TWO_LEVEL`, and
  the C-90/C-91 named keys as `ONE_LEVEL`. Types 0–3 are `ONE_LEVEL`,
  `TWO_LEVEL`, `ALPHABETIC` and `KEYPAD`; other keycodes have no symbols.
  `GetMap` returns the requested full or sliced components with matching
  counts and zero payloads for actions, behaviors, explicit components and
  virtual modifiers.
- `GetNames` reports `KeyTypeNames`, `KTLevelNames`, `GroupNames` (Group 1
  is `English (US)`) and `KeyNames` (8–255; mapped keys use `K` plus three
  decimal digits, unmapped keys four zero bytes) from the shared atom table.
  Requested level names keep `nTypes=4` and `nKTLevels=7` with `CARD8` counts
  `1, 2, 2, 2` matching the `GetMap` type widths and atoms `Any`, `Base`/
  `Shift`, `Base`/`Caps`, `Base`/`Number`; without the level bit
  `nKTLevels=0` and no level data returns. Other defined bits are cleared in
  the reply, and undefined request bits yield `BadValue`.
- `GetControls` reports one group, wrap-into-range, no enabled controls or
  repeating keys, and `mouseKeysDfltBtn=1`. `GetCompatMap` returns no
  interpretations and one zero modifier record per selected group when
  `getAllSI` is set; explicit ranges fail because no interpretation exists.
- `GetIndicatorState` is zero; `GetIndicatorMap` echoes `which` with one zero
  map per selected bit. `GetNamedIndicator` reports `supported=true`,
  `found=false`, `ndx=0xff` for an interned name, `BadAtom` for `None` or an
  unknown atom, `BadValue` for an unknown class, and `BadMatch` for the LED
  feedback class or an unmatched ID.
- `GetState` reports the union of C-89 modifier bits for committed down keys
  in `mods`, `baseMods`, `compatState`, `grabMods`, `compatGrabMods`,
  `lookupMods` and `compatLookupMods`, the committed core buttons in
  `ptrBtnState`, and zero latch, lock and group fields. It reads seat commits,
  not any client's event routing.
- `SelectEvents` starts empty per connection and ends at disconnect. Detail
  masks follow the eleven event types; `MapNotify` uses `affectMap`/`map`
  without a trailing pair. `PerClientFlags` supports only
  `DetectableAutoRepeat` (bit 0); other defined flags stay clear and automatic
  control masks have no effect.
- After a committed modifier or button change, every client whose `StateNotify`
  details intersect the changed fields receives one 32-byte `StateNotify` with
  the new snapshot, the changed mask, and the core cause (`KeyPress`/
  `KeyRelease` with the keycode, `ButtonPress`/`ButtonRelease` with the button
  number). A seat cancellation reports a zero cause. The fixed keyboard never
  emits `NewKeyboardNotify` or `MapNotify`, and selection never replays state.

## XTEST 2.1 input tooling

`xsv_config` version 2 with `XSV_EXTENSION_XTEST` (`0x200`) registers standard
`XTEST` at 2.1, independently of every other bit. Version 1 records and a
clear bit advertise no XTEST. It reserves no ordinary event or error code and
adds no Generic Event dependency. A selection whose two handlers are not both
present returns `XSV_INVALID` without creating an instance.

- `GetVersion` (0) takes the fixed eight-byte frame and reports 2.1 for every
  well-framed offer; no exchange is required before `FakeInput`.
- `FakeInput` (2) is void and takes exactly one 36-byte core event
  description. `CompareCursor` (1), `GrabControl` (3) and unknown minors are
  `BadRequest`; a complete frame of any other size, including a two-event
  request, is `BadLength`.
- `KeyPress`/`KeyRelease` accept keycodes 8–255, and
  `ButtonPress`/`ButtonRelease` accept buttons 1–5. Keys and buttons ignore
  the root and coordinate operands.
- `MotionNotify` detail 0 is absolute and detail 1 is a signed offset from the
  committed pointer; both clamp to the screen. Motion accepts the setup root
  or `None`, a missing root is `BadWindow` and a live non-root is `BadValue`.
- A nonzero `time` is a delay and is `BadValue`, as is any unsupported type,
  button, keycode, motion detail or operand, with that operand as the bad
  value.
- Only an active, non-cancelling seat accepts input; otherwise the request is
  `BadAccess` and leaves the seat unchanged. A host that admits no queued
  input refuses with `BadAlloc` before any state change.
- Accepted input commits immediately in request order on the shared X seat:
  core events carry no synthetic bit, host and XTEST input see the same
  pointer and pressed state, repeated presses and unmatched releases emit
  nothing, and closing the sender does not release a held control. Seat
  cancellation releases held controls; activation never restores them.
- With `XKEYBOARD` also selected, `LatchLockState` (5) joins the XKB request
  set. After the normal 1.0 exchange it accepts exactly `lockGroup=True` with
  `groupLock=0`, `latchGroup=False` and zero `affectModLocks`/`affectModLatches`
  as a void no-op; any other operand is `BadValue`. Without the XTEST bit the
  minor stays outside the set and answers `BadRequest`.


### GPU buffers and presentation sync (`dri3_dmabuf` + `present_timeline`)

An ABI major 2 instance selects the GPU tiers with `enabled_profiles` bits 4
(`dri3_dmabuf`) and 5 (`present_timeline`). Only `xsv_create_gpu_v2` accepts
them; `xsv_create_v2` answers `XSV_V2_INVALID` with no instance. The new
`xsv_gpu_config_v2` carries the borrowed `render_node_fd`, `reserved=0` and a
nonzero `device_generation`; the library validates the DRM render node,
duplicates it CLOEXEC and fixes `render_device_id` from its `st_rdev`.
Missing or illegal authorization, an unsupported format, sync mode or device
capability is `XSV_V2_INVALID`; a resource shortage is `XSV_V2_LIMIT`.

- Formats are RGB/full-range: depth/bpp `(24,32)` maps to
  `DRM_FORMAT_XRGB8888` and `(32,32)` to `DRM_FORMAT_ARGB8888` (requires
  `render_argb`), with 1-4 planes and never `DRM_FORMAT_MOD_INVALID` beside
  explicit modifiers. `sync_modes` accepts `implicit=1`, `sync_file=2`,
  `timeline=4`; bit 4 requires `sync_file`, and bit 5 also requires
  `timeline`. Capabilities are frozen at creation.
- Wire tiers: `present_software` advertises no DRI3 and Present 1.0
  (capabilities `0`); `dri3_dmabuf` advertises DRI3 1.2 (minors 0-8) and
  Present 1.2 (minors 0-4) with `Fence=2`; `present_timeline` advertises DRI3
  1.4 (minors 0-8, 10-11) and Present 1.4 (minors 0-5), with capabilities
  `Fence=2` plus `Syncobj=16` once that connection negotiated Present 1.4.
  `QueryCapabilities` accepts only a live Window; Async, UST and AsyncMayTear
  stay zero. `Suboptimal` is `BadValue` before Present 1.2; other option bits
  are always `BadValue`. Minor 9 (`SetDRMDeviceInUse`) is `BadRequest` unless
  the timeline tier is active and DRI3 has been negotiated to at least 1.3.
  In that tier a missing Window is `BadWindow` and a live Window always
  answers `BadAccess` without changing the authorized device.
- `DRI3.Open` returns a CLOEXEC dup of the authorized render node (`provider`
  must be 0). `GetSupportedModifiers` returns the sorted, deduplicated
  modifiers of the frozen formats for the Window's depth/bpp. Shared X fences
  and syncobj fds are converted into real dependencies; illegal fence or
  syncobj fds are `BadValue`, valid foreign-device syncobjs `BadMatch`.
- `XSV_EVENT_V2_BUFFER=8` carries `xsv_buffer_descriptor_v2` with the appended
  `damage_count`, `color_model`, `color_range`, `sync_mode`, `token`,
  `render_device_id`, `device_generation`, `present_id`, `present_serial`,
  `reserved2` and borrowed `damage` pointer. The inline requirement is
  `H + sizeof(xsv_buffer_descriptor_v2)` and `payload_size` is
  `B + damage_count * sizeof(xsv_damage_rect_v2)`; damage is canonicalized
  (non-overlapping bands, or the bounding box past 256 rectangles) and is
  borrowed until the next ABI call. Plane fds share one slot per unique
  kernel object, followed by the optional acquire sync_file.
- Only an admitted `PresentPixmap`/`PixmapSynced` whose due tick, wait fence
  and source acquire are ready generates a host frame; DRI3 import/export
  does not. Every visible GPU Present materializes an immutable full-Surface
  GPU snapshot; FRAME and BUFFER share one strictly increasing
  `frame_sequence` per Surface generation, and queued candidates on the same
  Surface are replaced and damage-merged. HIDE and DESTROY retire undelivered
  candidates and read tickets; delivered storage stays valid for its
  generation.
- `max_buffer_bytes` charges every live unique GPU allocation by its kernel
  `SEEK_END` length, deduplicated by `(st_dev, st_ino)`, and stays charged
  until every reader and release fence settles. Excess or a missing positive
  length is `BadValue`/`BadAlloc` with no partial frame. A source that cannot
  be imported natively may take one verified GPU copy or CPU readback; a CPU
  fallback delivers a full-damage `FRAME=9`, and an unreadable source is
  `BadMatch` while keeping the previous content.
- `xsv_buffer_fallback_v2(token, &frame_sequence)` requests one full-damage
  CPU FRAME for a delivered BUFFER without settling the original read ticket.
  It returns `AGAIN` while a bounded readback is pending, then `OK` when the
  FRAME is queued; `LIMIT`, `STALE`, `NOT_FOUND` and `INVALID` cover the
  rejection and terminal states, including the 30-second deadline.
- `Await`/`AwaitFence` never block dispatch: a parked connection holds at most
  one active waiter, 64 frames and 1 MiB of staged values, the instance caps
  waiters at 256, and an unfinished wait ends with `BadImplementation` after
  30 seconds.
- The library proves only protocol completion and reader settlement. A
  GPU-stream `CompleteNotify` is `Copy` with logical monotonic UST/MSC and no
  physical fields; the host maps each source key to its own output generation,
  commit sequence and accepted flip/vblank evidence. Without a GPU profile,
  ABI v2 keeps the software `FRAME=9` path.

### Logical display (`randr_logical`)

An ABI major 2 instance selects `randr_logical` with `enabled_profiles` bit 7
(`0x80`); it admits `RANDR` and `XINERAMA` together from one committed topology
snapshot and does not depend on XWM, host input or GPU profiles. The static
single-output selection (`XSV_EXTENSION_RANDR`) keeps its read-only surface:
it advertises no `XINERAMA`, no write minors and no topology changes, and the
v2 submission entry returns `XSV_V2_INVALID`.

- Creation prepares topology generation 1 with output 1, generation 1, flags
  `0x7`, origin `(0,0)`, native/logical setup size, `60000` mHz, scale `1/1`
  and rotation 0; no `TOPOLOGY_CHANGED` event is queued.
- `xsv_submit_topology_v2(instance, expected_generation, topology)` validates
  the v2 record prefix, nonzero expected generation, output count (at most
  255), pointer/null shape, reserved fields, current generation, `current + 1`
  new generation and the full replacement layout before atomically committing.
  It returns `INVALID` for malformed records, `STALE` for a mismatched current
  generation and `LIMIT` when no event slot, server XID or root backing
  allocation is available; failures change nothing. `xsv_output_v2` entries
  are sparse-free, strictly ascending
  `output_id`s with `flags` only `CONNECTED`/`ACTIVE`/`PRIMARY` (active implies
  connected, primary implies active, at most one primary), generation rules
  keyed on connection state, native/scale/rotation bounds and normalized active
  rectangles whose origin must remain within `0..32767` and bounding box within
  `65535`; no active output must repeat the current root four fields.
- `xsv_display_config_request_v2` (tag 3) and `xsv_topology_v2` (tag 4) extend
  the v2 event payload without changing other union offsets or sizes. A tag 3
  carries the admission request id, request kind (1 `SetCrtcConfig`, 2
  `SetScreenSize`, 3 `SetOutputPrimary`), the unwrapped initiating connection
  sequence (wire replies keep its low 16 bits), candidate outputs and root, and
  `monotonic_ns + 1000000000` deadline; a tag 4
  carries the committed generation, root and outputs. Both require caller
  capacity through the inline record only, report `payload_size` including the
  external output array, and keep the array in instance-owned storage until
  the next ABI call.
- `xsv_resolve_display_config_v2` accepts `new_topology_generation=expected+1`
  with the exact candidate outputs or rejects with zero generation/count/null
  outputs. Record and id validation precedes expired/cancelled `STALE`
  classification; cancelled/expired calls never commit or send notifications.
  An accepted `SetCrtcConfig` answers `Success` with the new stamp, rejected or
  cancelled writes answer `Failed(3)` / `BadAccess`, and expired void writes
  answer `BadImplementation`; one pending decision per instance means later
  legal writes are settled as busy rejects without a second tag 3.
- A commit reserves its tag 4 slot before wire delivery or cleanup can consume
  it. A root pixel-size change commits a matching backing and storage
  accounting before the new geometry and sends core `ConfigureNotify` to root
  `StructureNotify` subscribers; a failed allocation or reservation changes
  neither topology nor a pending decision.
- The committed snapshot projects: RANDR resources/modes/CRTC/output XIDs
  (server XIDs never reused after retirement), mode names
  `widthxheight@refreshmHz`, output names `X11-<id>`, per-output immutable
  `XSV_SCALE` (`CARDINAL`, `[scale_num, scale_den]`), monitors/primary and
  `GetScreenInfo`/root geometry; and six `XINERAMA` minors (`QueryVersion=1.1`,
  active lists in normalized `(y,x,output_id)` order, `GetState`/`IsActive`,
  count/`QueryScreens` and indexed `GetScreenSize`). `RANDR` adds only
  `SetScreenSize(7)`, `SetCrtcConfig(21)`, `SetOutputPrimary(30)` and
  `BadMode`; other minors and static write requests answer `BadRequest`.
- A commit sends the wire result before ordered `RANDR` notifications
  (`ScreenChangeNotify`, then `CrtcChange`/`OutputChange` by ascending
  `output_id` with old identity before a replacement, then
  `OutputProperty` NewValue/Deleted). Entering no recent active output keeps
  root pixels/millimetres and mapped windows, settles held input on its
  original target, refuses ordinary input with `XSV_BUSY` and makes Present
  pixmap complete with mode Skip while still returning Idle; restoring an
  active output reopens input without reconnecting clients. Host fullscreen
  placement remains host policy.

### Desktop bridge wire profile (`core_modern` + `present_software`)

An ABI major 2 instance selects the desktop bridge wire surface with the existing
bits 0 and 3 (`0x9`): `core_modern` provides attributes and BIG-REQUESTS, and
`present_software` admits the complete XFIXES and DAMAGE set with Present and
Generic Event Extension. There is no desktop-bridge profile bit, extension or C entry
point; bit 9 and every other reserved bit remain rejected, and
`enabled_profiles=0` stays core-only. The desktop bridge itself (offers, MIME
mapping, transfer IDs, limits, timers, and XIM/XSETTINGS/Portal integration)
belongs to the compositor host, not this library.

- `present_software` refuses the instance when the XFIXES/DAMAGE or
  Present/Generic Events request sets are incomplete. Profiles that share an
  extension (`render_argb`, `present_software`, `xi2_modern`) register each
  extension name once; XFIXES keeps its existing version and request set.
- The bridge uses an ordinary authenticated connection: `PRIMARY`, `CLIPBOARD`
  and `XdndSelection` ownership follows C-163–C-165, including XFIXES
  `SetSelectionOwner`, `SelectionWindowDestroy` and `SelectionClientClose`
  notifications with `GetSelectionOwner` alignment. `ConvertSelection` routes
  C-164 requests and replies; without an owner it answers `property=None`.
- Properties keep type, format and bytes for format 8 and 32, emit
  ordered `PropertyNotify` on change and deletion; clients perform the ICCCM
  `INCR` handshake (the `INCR/32` marker, chunk `DeleteProperty` handshakes
  and the empty terminator) over those ordinary requests and events. The
  library routes property types and bytes verbatim: it interprets no `INCR`
  type, chunking or termination and keeps no transfer state. A quota or
  allocation failure answers `BadAlloc` without committing the property.
  XDND format-32 `ClientMessage` payloads route unchanged through `SendEvent`;
  the server synthesizes no service receipts.

### Optional extension discovery and XRes 1.2

The optional extension-discovery tail in `xsv_config_v2` is the only host selection channel.
With `flags=0` the instance registers only its profile union and ignores any
tail bytes. Only `xsv_create_v2` accepts `flags=1`; the pairing creation entry
requires `flags=0` and never registers or preloads `X-Resource` (an explicit
selection there returns `XSV_V2_INVALID`). With `flags=1` a nonempty profile
selection also registers
`X-Resource` 1.2, whose handshake is `QueryVersion` (0), `QueryClients` (1)
and `QueryClientResources` (2); other minors return `BadRequest` without
parsing their payloads. `ListExtensions` and `QueryExtension` advertise the
bytewise-sorted union of the selected profile rows plus `X-Resource`.
`DAMAGE`, `Generic Event Extension`, `Present`, `XFIXES` and the other
profile names are deduplicated; `Composite`, `DOUBLE-BUFFER`,
`MIT-SCREEN-SAVER`, `DPMS`, `XVideo`, `XVideo-MotionCompensation`, `DRI2`
and `XFree86-VidModeExtension` are never advertised, and an unassigned major
returns `BadRequest`. The GPU profile bits 4/5 are accepted only by
`xsv_create_gpu_v2`; `xsv_create_v2` refuses them with `XSV_V2_INVALID`.

Before any client is accepted, an XRes-selected instance atomically interns
the complete type-name set `COLORMAP`, `CURSOR`, `DAMAGE`, `DRI3_SYNCOBJ`,
`FONT`, `GC`, `GLYPHSET`, `PICTURE`, `PIXMAP`, `PRESENT_EVENT`, `REGION`,
`SHMSEG`, `SYNC_COUNTER`, `SYNC_FENCE` and `WINDOW`, reusing existing IDs.
If the Atom table cannot hold all names, creation returns `XSV_V2_LIMIT`
without publishing an instance or partial table. XRes requests do not mutate
the Atom table. A missing selected handler returns `XSV_V2_INVALID`; clearing
the XRes selection can still create the profile-only instance.

- `QueryVersion` negotiates the numeric smaller of the client offer
  `(major, minor)` and `(1,2)` in a 32-byte reply and does not gate the other
  queries.
- `QueryClients` lists every Setup-complete active connection (requester and
  ready XWM included) sorted by unsigned `resource_base`, excluding Setup,
  failed, disconnected and pending-cleanup clients. Each row carries its
  Setup `resource_base` and `resource_mask`.
- `QueryClientResources` treats its `xid` as a connection-range selector:
  any nonzero XID whose masked high bits equal an active client's base selects
  that client, including freed, unallocated or base XIDs in its range. Zero,
  a server XID or any nonmatching XID returns `BadValue` with the supplied
  XID and no reply. The reply lists only nonzero counts, sorted by type-name
  bytes, covering live client-owned `COLORMAP`, `CURSOR`, `DAMAGE`, `FONT`,
  `GC`, `GLYPHSET`, `PICTURE`, `PIXMAP`, `PRESENT_EVENT`, `REGION`,
  `SHMSEG` attachments and `WINDOW` objects (unmapped and `InputOnly`
  included, root excluded). Properties, selections, grabs, server objects
  and released XIDs do not count; disconnect removes the client's rows, and
  reusing its numeric range never inherits old counts.
- Wrong payload lengths for admitted minors return `BadLength`, including
  zero-length extended frames after BIG-REQUESTS `Enable`; replies use the
  requester's byte order and sequence. XRes emits no events and adds no
  extension error codes.

## RANDR 1.6

`xsv_config` version 2 with `XSV_EXTENSION_RANDR` (`0x40`) registers the
standard `RANDR` extension independently of every other bit; it needs neither
XKB nor RENDER. `ListExtensions` reports it in bytewise name order. It
reserves ordinary event offsets 0-1 (`ScreenChangeNotify`, `Notify`) and error
offsets 0-3, but the static screen emits no event and only `BadOutput` (0) and
`BadCrtc` (1) can be returned. A selection whose seventeen handlers are not all
present returns `XSV_INVALID` without creating an instance.

- The admitted requests are `QueryVersion` (0), `SelectInput` (4),
  `GetScreenInfo` (5), `GetScreenSizeRange` (6), `GetScreenResources` (8),
  `GetOutputInfo` (9), `ListOutputProperties` (10), `QueryOutputProperty` (11),
  `GetOutputProperty` (15), `GetCrtcInfo` (20), `GetCrtcGammaSize` (22),
  `GetCrtcGamma` (23), `GetScreenResourcesCurrent` (25), `GetCrtcTransform`
  (27), `GetPanning` (28), `GetOutputPrimary` (31) and `GetMonitors` (42).
  The other 28 XML minors, unknown minors and every configuration write yield
  `BadRequest` and leave the session usable.
- `QueryVersion` returns the lower of the offered version and 1.6 in
  major/minor order; the last reply on a connection selects the
  `GetScreenInfo` framing. Before negotiation or at 1.0, `GetScreenInfo`
  reports `nInfo = 1` and omits the refresh list; from 1.1 it appends one
  zero-count refresh record.
- One output, CRTC and mode have distinct nonzero server XIDs that are stable
  across connections and outside every client allocation. Setup pixels and
  `width/4` millimetres describe the root; every valid window selects the same
  screen. A stable nonzero timestamp stamps every topology reply.
- `GetScreenResources` and `GetScreenResourcesCurrent` return the same
  snapshot: one CRTC, one output and one mode with zero timing and flags. The
  mode name is the decimal `width`, `x`, and decimal `height` with no
  terminator. `GetScreenSizeRange` reports the setup size as both bounds.
- The sole output is connected as `X11-1` at the setup millimetres with the
  sole CRTC as its current and only possible CRTC and its one preferred mode;
  it has no clones. `GetCrtcInfo` places the active mode at `(0, 0)` with
  `Rotate_0` as the only supported and current rotation and names the sole
  output in both the attached and possible lists. For either request a valid
  ID with a different configuration stamp reports `InvalidConfigTime` and no
  list or name data.
- `GetOutputPrimary` names the sole output, and `GetMonitors` returns one
  primary automatic monitor of the setup size for either `get_active` value.
  Its name is the `X11-1` atom in the shared core atom namespace, resolvable
  through `GetAtomName` on any connection. An invalid boolean yields
  `BadValue`.
- The output has no properties. `ListOutputProperties` is empty,
  `QueryOutputProperty` on any atom reports `BadName`, and
  `GetOutputProperty` on any valid property atom returns type `None`, format
  0, `bytes_after = 0`, `num_items = 0` and no payload without reading or
  notifying window properties. Undefined atoms yield `BadAtom`; invalid
  booleans yield `BadValue`.
- `GetCrtcGammaSize` reports 256, and `GetCrtcGamma` returns three identical
  synthetic 0-65535 ramps in steps of 257. `GetCrtcTransform` reports identity
  matrices, `has_transforms = false` and empty filters and parameters.
  `GetPanning` returns `Success` with the shared timestamp and zero panning,
  tracking and border fields.
- `SelectInput` accepts the defined mask bits 0-7 on any existing window and
  replaces or clears that connection's mask; undefined bits yield `BadValue`.
  Selections end with the window or the connection, and no RANDR event is ever
  delivered on the static screen.

## MIT-SHM 1.2 SysV subset

`xsv_config` version 2 with `XSV_EXTENSION_SHM` (`0x80`) registers the standard
`MIT-SHM` extension at major 1, minor 2, independently of every other bit. The
selection is refused with `XSV_INVALID` when the build does not carry the whole
request set and SysV backing. `ListExtensions` reports it in bytewise name
order; it reserves ordinary event offset 0 (`Completion`) and error offset 0
(`BadSeg`) and adds no C ABI field.

- `QueryVersion` (0) returns 1.2, `shared_pixmaps = true`,
  `pixmap_format = ZPixmap`, and the low 16 bits of the server's effective UID
  and GID. No request requires prior negotiation.
- `Attach` (1) claims the SEG XID under the client allocation. The `shmid` must
  name an existing SysV segment in the server's IPC namespace whose owner and
  creator are the server's effective UID, with no group or other access bits,
  owner read and (unless `read_only`) owner write permission. The peer must be
  an authenticated direct Unix socket with the same effective UID. Failures are
  `BadAccess`; invalid booleans are `BadValue`; admission shortage is
  `BadAlloc`.
- `Detach` (2) retires the ID without removing the SysV segment. Missing,
  retired, foreign or wrong-type IDs answer `BadSeg` with that XID. Disconnect
  retires the connection's attachments; the server unmaps a segment only once
  no attachment ID and no shared pixmap reference remain.
- `PutImage` (3) copies the `src_x`/`src_y`/`src_width`/`src_height` rectangle
  of a `ZPixmap` image whose pitch is `total_width` and whose footprint is
  `total_height` rows. The full image range must fit the segment, and the
  rectangle must stay inside it (`BadValue`). Offsets are 32-bit aligned
  (`BadValue`); a footprint past the mapping is `BadAccess`. Depths 4, 8, 24
  and 32 use the C-126 packed layout. Writes follow C-127 clipping and GC
  rules. `send_event = true` queues one `Completion` naming the request's
  drawable, SEG, offset, the MIT-SHM major opcode and minor 3.
- `GetImage` (4) writes a `ZPixmap` rectangle from the same drawables and
  rectangles as core `GetImage` into a writable attachment, with zero row
  padding and unused bits cleared. It returns depth, the window visual or
  `None`, and the padded byte count, with no payload and no `Completion`.
  `XYBitmap` is `BadValue`; read-only attachments are `BadAccess`.
- `CreatePixmap` (5) claims a core pixmap ID at depth 4, 8, 24 or 32 over a
  writable attachment, using the bytes already at `offset` in C-126 layout
  without clearing them. Zero dimensions or an unadvertised depth are
  `BadValue`; a span past the mapping is `BadAccess`. Client and X writes are
  ordered through the same bytes; direct client writes alone cause no DAMAGE.
  `Detach` leaves the pixmap usable, and pictures or Present work keep its
  bytes until released.
- `AttachFd` (6), `CreateSegment` (7) and unknown minors answer `BadRequest`
  without adopting a descriptor.

## XInput 2.0 single-seat subset

`xsv_config` version 2 with `XSV_EXTENSION_XI2` (`0x100`) registers
`XInputExtension` at 2.0, independently of every other bit. It shares the one
`Generic Event Extension` registration with Present: whichever bit is selected
registers it once, and each producer dispatches on its own discovered major
opcode. Selecting neither `0x10` nor `0x100` advertises no Generic Event
Extension. A build missing either the XI2 handlers or the Generic Event
envelope refuses the selection with `XSV_INVALID`.

- `GetExtensionVersion` (1) reports `present = 1` and 2.0. `XIQueryVersion`
  (47) answers 2.0 for an offer of at least 2.0; a major below 2 is `BadValue`.
- `XIQueryPointer` (40) reports the committed seat position in FP1616 relative
  to the requested window. `XIChangeCursor` (42) accepts `None`; a missing,
  foreign or wrong-type cursor resource is `BadCursor`.
  `XIGetClientPointer` (45) names the master pointer.
- `XISelectEvents` (46) replaces this connection's mask per
  `(window, device selector)`; a zero-length mask clears it. The effective mask
  is the union of `XIAllDevices`, `XIAllMasterDevices` and the concrete device.
  `Hierarchy` is only selectable for `XIAllDevices` (`BadValue` otherwise).
  Touch, raw input and hierarchy changes are outside the subset.
- `XIQueryDevice` (48) reports only the fixed master pair: device 2 is the
  master pointer with a button class and two relative axes; device 3 is the
  master keyboard with the C-88 keycode class over 8-255. `XIAllDevices` and
  `XIAllMasterDevices` both list the pair; a concrete selector lists one.
- `XIGrabDevice` (51) and `XIUngrabDevice` (52) keep XI2 grab semantics inside
  C-20-C-23 seat authority. A grab names one concrete device: the `XIAll*`
  selectors are `BadDevice`, a keyboard grab never takes pointer records and a
  pointer grab never takes keyboard records. While the grab holds its device,
  that device's selected records go to the grabbing connection on the grab
  window and its unselected records are discarded instead of reaching the
  subscribers; the other device keeps ordinary routing. `XIUngrabDevice`
  releases only the device the connection actually holds, so a wrong device
  changes nothing. Window retirement, disconnect and seat cancellation release
  the affected grab, and a window reusing the retired ID does not inherit it.
- `XIGetProperty` (59) reports an absent property: type `None`, format zero and
  an empty value.
- Errors occupy five contiguous codes from `first_error`: `BadDevice`,
  `BadEvent`, `BadMode`, `DeviceBusy` and `BadClass`. `first_event` is zero
  because every record travels as a Generic Event. An invalid device selector
  is `BadDevice` with the supplied selector; any other well-framed minor is
  `BadRequest`.
- Records use type 35, the discovered XI2 major, the recipient's sequence and
  a length in four-byte units beyond the first 32 bytes. `XIDeviceEvent`
  carries key press/release (2/3), button press/release (4/5) and motion (6);
  the crossing and focus shapes carry enter/leave (7/8) and focus in/out
  (9/10). Only clients whose live subscriptions select the record on the event
  window or one of its ancestors receive it.
