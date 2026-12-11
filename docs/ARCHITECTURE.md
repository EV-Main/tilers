# Architecture

A packed-grid tiling layout: tiles have a fixed starting size, snap to a step grid,
never overlap, and fill the view down to its bottom (InsilicoTerminal's look). One engine
(`tilers_core`) drives two bindings (`tilers_dioxus`, `tilers_leptos`); `tilers_react` carries the
Leptos one to React.

## The one idea

Everything a renderer would keep in reactive cells lives on **one plain struct**,
`PackedState`, and every event is a `&mut self` method taking already-extracted
primitives. The binding does the DOM read and passes numbers and strings in; it gets
back plain view-model data (`frames`, `content_slots`, `ghost`) with inline styles
already computed, which a template renders 1:1. Keyboard input is the exception: decoding a
`KeyboardEvent` (`KeyInput: From<&KeyboardEvent>`, the editable check) and detecting the platform
live in `ev_lib::keymap`, so the two bindings can't diverge on what a keystroke is.

So the whole gesture machine — drag, resize, undo, refit, keybinds, the seed cache —
is ordinary Rust, testable without a DOM, and shared verbatim by both bindings. A
binding is a few hundred lines of glue holding exactly one reactive cell.

Content is the other half: one absolutely-positioned wrapper **per panel** in a stable
id-keyed list, positioned over its tile's measured box. That overlay is why a panel
keeps its component instance (and inner JS state, e.g. a live map) while being dragged
across the grid. A wrapper holds its content only while the panel is `shown` (`ContentSlot::shown`), or
always if the panel declares `Hidden::Keep` (`DockPanel::hidden`, beside its `min`).

```mermaid
flowchart LR
    U[pointer / keyboard] --> S[PackedState methods]
    S --> G[PackedGrid: cells, drag, resize]
    G --> VM[frames · content_slots · ghost]
    VM --> R[rsx! / view! — 1:1]
    G <-->|JSON| SE[serial]
    SE <--> P[persist · localStorage per Band]
```

## Codemap

`tilers_core`:
- `model/packed` — the grid itself: `Cell` rects in step units, the skyline `pack`,
  `settle` (gravity toward the top, with the pinned tile claiming its row first),
  `resolve_target`/`drop`, `refit` for a column-count change, and `resized`, the one resize: an
  edge moves its own tile, pushing what it grows into. The no-overlap invariant lives here
  (`assert_packed`). `floats` sit beside `cells`: groups above the grid, which `lift` makes and `drop` docks.
- `model/group` — a tile's tab-group: many panels, one active.
- `model/serial` — versioned JSON. `PackedGrid` *is* the serialized value; the schema
  tag is the seam for migrations, and `load` errors on a younger payload rather than
  silently wiping a workspace.
- `state` — the reducer over `PackedState`: gestures, undo history, `on_key` and command
  dispatch, the measure/refit path, the view-model getters (incl. `hint`/`help`), and the
  **band latch** (below).
- `keys` — tilers' `Command`s (`Builtin` + host `Custom`) and the default keymap over
  `ev_lib::keymap`: a root of undo/redo chords plus the leader as a root scope. Keymap, trie,
  `KeyInput` normalization and rendering are the library's; `keys` re-exports what hosts name.
- `config` — `Config` (steps/row height/keymap/`Keys`/`Store`/publish hook/`scroll_x`) and `Band`
  (3 widths: the persistence key and the column count).
- `persist` — `localStorage` read/write, wasm-only (a native no-op), crate-internal.
- `css` — the one stylesheet. Geometry is the framework's; a host themes colors and timing through `--tl-*`
  custom properties, and nothing else.

Bindings (`tilers_dioxus`, `tilers_leptos`) hold `PackedState` in one reactive
cell, forward DOM events into it, render the view-model, and expose `PackedApi` — a cheap
handle over that cell — to the host through `on_band`.
A tile's chrome is the framework's: the binding renders the strip and owns its gestures (the empty
area moves the tile, a tab drags out or joins) and its management (a tab's `×`, `?`, `+`, float/dock,
close). A host fills in content — a panel's tab label — and may *add* buttons before the framework's
(`actions`); it takes management away only through a lock scope. A press on a control inside a
label or an added button is the control's.
Short of room a header gives way in one order: the tabs to their labels' min-content, then the buttons
fold from the left (the host's, `+`, float/dock, `?`). The close never folds: the binding measures each
header's least (`least_widths`) into `PackedState::set_headers`, and a tile's floor holds it.
A lock scope (`LockScope`) is an area of the host's page with one switch (`LockToggle`), which the host
places; the lock itself is the dock's, `PackedState::locked`, and the binding pushes the nearest scope's
effective value (its own, or any outer scope's) into it. A dock in no scope is never locked.
Tile drags are the reducer's own pointer gestures; a native drag (a host's card, a file) only opens
a tab it enters (`drag_enter_tab`), and the drop stays the content's — unless the host declared it a
carry (`carry`): then its `dragover`s drive the same `drag_move` → `resolve_target` → preview `drop`
a tile drag does, its `drop` releases, and leaving the dock or ending elsewhere lands nothing. A carry
of a panel not hosted yet places it into the grid it lands on first, so preview and release go
through the one `drop`.

`tilers_react` is a *host* of the Leptos binding, not a third binding: the npm package
`@evinvest/tilers-react`, whose wasm half (`src/lib.rs`) mounts `PackedArea` with one bare slot per
panel, and whose React half (`src/index.tsx`, `Dock`) portals each panel's React element into its slot.
What a JS host decides comes in at mount: the seed (rects in the host's own column count, edges scaled
onto the grid's, panels sharing a rect as tabs; or, without rects, every panel a tab of one tile filling
the view), the `Store`, published defaults, and the keys. Its keymap root is the leader scope alone: a JS
page owns its root undo chords. With `keys="page"` it is `Keys::Host`: the leader's children go to the
page's `KeymapProvider` as `ev:keymap` from its `<tilers-dock>` root, under the scope the page's
`elements` gives that tag; Esc, which no hosted element may bind at root, is heard on `window` only
while bound and only when the page's keymap left the keydown alone.

`tilers_grafana` is a Grafana app plugin (`plugin/`, TS + `@grafana/scenes`) over that package: each
panel's native `VizPanel` is a `Dock` panel. Everything Grafana-shaped — the save-model conversion,
the `gridPos` seed (24 columns), `keys="own"` — stays in the plugin. It is released as a plugin zip on
`grafana-v*` tags, not to crates.io.

## The seed cache

A layout is stored per `Band` (`sm`/`md`/`xl`), which also sets the column count: a band's layout
is the same grid at every width the band covers, only stretched, so it spans the view wherever it
was laid out, while a phone-sized arrangement is kept apart from a desktop one.

`PackedState::take_band` is the latch. Both bindings call it after *every* measure; it
returns `Some(restored)` only when a real step size has landed and the band differs from
what is on screen — i.e. once per band entry. On that edge it resets the grid and reads the band's
layout from `Config::store`: `Store::Local(key)` is `localStorage` under `<key>-<band>`,
`Store::Host { read, .. }` the host's own (its server, per account), answered synchronously from
what it fetched before mounting. The binding then invokes the host's `on_band`, which sees
`api.restored()` and either re-attaches content to the restored tiles or lays out a fresh spread.

`leader s` saves to the store: `Local` writes and says so in the dock's toast (`notice`); `Host` hands
`write` the band's JSON, and the host reports how it went through the same toast (`notify`). The
framework **never talks to a server**. `leader S` saves the same way, then hands the JSON to
`Config::on_publish`; a host that wants a site-wide default persists it itself, behind its own
authorization, and `load`s it in `on_band` when the store missed. Both hooks run in a microtask after
the keydown, so they may `notify` synchronously. Precedence is therefore: the store (browser cache or
host-saved) → host default → host built-in seed.

## Invariants

- `PackedState` is the sole source of truth; every interaction is a `&mut self` mutation.
- Cells never overlap, mid-gesture too, and nothing is ever left hanging: `settle` pulls every tile
  up onto the skyline of the tiles above it.
- A resize is a pure function of the layout at the press, the grip and the cursor: the live grid is
  re-derived from the press layout on every move, and an edit landing mid-gesture lands on that
  layout. So dragging back restores what the gesture shrank, and the path never matters.
- A grip takes its own tile only. A boundary between two tiles is the left one's right grip alone,
  and moving it away leaves the right one where it is; growing pushes the tiles it reaches. A left
  grip exists only where a left edge has room beside it, never at the view's edge: a nested dock's
  edge sits on its host's boundaries. For the same reason, in a framed view (its document in a
  frame, or its root in another dock's tile) no grip runs along the band a host's grip may cover,
  guessed as the view's last two grip-thicknesses and border: a tile on the view's right edge or
  reaching its bottom has a `Wall`/`Fold` just before that band instead, which only shrinks it.
  Unframed, nothing lies past the view's edges, so the plain grips stay. A
  horizontal grip never changes a height: a tile's `y` moves only by settling.
- The content overlay's render order is **independent of layout** — never reorder it, or
  instances remount and stateful panels (maps, scroll, focus) reset.
- Shown content is never remounted by a gesture: a panel shown in the committed grid or the drag's
  preview is `shown`, and being carried by the ghost doesn't hide it. Hidden content (an inactive tab,
  under a maximized tile, not hosted) is mounted only if its panel declares `Hidden::Keep`; which one is
  the panel's to say, with no default.
- Floats are groups above the grid, never cells, so "cells never overlap" says nothing about them and
  nothing about them reaches `pack`/`settle`/`refit`. A float's rect is in least steps from the *view's*
  corner; its clamp into the view is derived at render, never stored, and a gesture on it holds the
  view at its press. Its frame and content are sticky boxes in layers as large as the scrolled content,
  so it stays put as the grid scrolls, and its content is the same overlay node it was as a tile.
  Docking is the one `drop`, from where it shows. Its stacking order is overlay state (`stack`), not layout.
- A dock's lock gates the user, never the host: no gesture, key or header button changes which tiles
  exist, or where or how large they are — no move, resize, tear, close, float/dock, `+`, undo/redo or carry
  landing; maximizing and opening a tab stay open, and every `PackedApi` call still acts. It holds only a dock with
  no float open, and a scope's switch won't lock over one: a float would have nowhere to dock.
- `focused`/`maximized` are overlay state beside the grid, never cells; they are filtered
  through `live()` so a stale id is inert. `drag`/`resize` address cells, so anything that
  replaces them (`reset`, and hence the band latch, and `load`) must clear them too.
- Pixel layout is the browser's job; the model is unit-free steps. Measured boxes, the root's
  scroll offset and each header's least width are the only re-entries of pixels, and whether the root
  is framed the one DOM fact.
- Content keeps a tile's whole body below the title bar; the edge grips are strips over its edges,
  and its scrollbars stop short of the corner and leave their outer edge to the grip.
- One gesture at a time: a drag can't start while a resize is in flight, nor a resize while a drag
  is.
- A row stretches so a layout shorter than the view ends at its bottom, never below
  `Config::row_h_rem`, at which a deeper one scrolls. The container's height decides how long a row
  renders, never where a tile is in the grid or how many rows it spans. A gesture holds the row it
  started on, so the grid under the pointer stays still.
- Sideways a grid fits its view: `cols` is its band's, the step `width / cols`. With
  `Config::scroll_x` it runs on past it instead, as rows do downward: square steps of
  `row_h_rem`, stretched so a layout narrower than the view ends at its right edge, scrolling when
  wider. Either way the container's width decides how wide a column renders, never where a tile is.
- A min belongs to the panel (`DockPanel::min`), not the tile. A cell's floor is derived from its
  tabs' declared mins at the column step it renders at (with `scroll_x`, the stretched one) and the
  least row, on every measure, tab change and settled gesture; never stored as layout. A rendered
  tile's floor is also never under its header's least, so its close always shows. A placement
  is floored at the least step, which no stretch goes under.
- A stored layout (`Local` or `Host`) that is corrupt, from a future schema, or empty is a **miss**
  that says so on the console — never a silent wipe: nothing is written back until the user saves.
- A page has one keymap (`~/s/ev/web_std/docs/ARCHITECTURE.md`, "The `keymap` library"): a dock on a page
  whose host binds keys too is `Keys::Page` (a Rust page's keymap) or `Keys::Host` (the host's own, a TS
  `KeymapProvider`), its footprint bound into the page's (`tilers_core::page`) rather than heard by a
  listener of its own, which would act on keys the page's already did.
- The framework's global key footprint is exactly `Keymap::root` (the leader being a root scope) ∪
  {Esc while the help, an inspect popup or a chord is open, or a float is focused}. Everything else waits behind the leader.
- One dock answers a keydown: the one a pointer last pressed in, claimed in the capture phase so of
  nested docks the innermost wins; before any press (or once that dock is gone), every dock not
  nested in another (with `Keys::Page`/`Keys::Host`, the first of them: the page's keymap takes a chord once). Its maximize key alone reaches past it: to the tile under the pointer, of nested
  docks the innermost's, which then answers the keydowns; over none, its own focused tile.
- A key aimed at an editable never acts, so text undo and typing stay native; that rule and the
  footprint's are the library's: `~/s/ev/web_std/docs/ARCHITECTURE.md`, "The `keymap` library".
- Which key a keydown is, across layouts, is the library's rule (same section), not tilers'.
- The reducer is time-free; any delay (the which-key reveal) is presentation, in CSS; any cadence
  (drag autoscroll) is the binding's frame loop, stepping the reducer once per frame.

## References

- `docs/refs/dockview/packages/dockview-core` was the port source for the original split-tree design; the
  packed grid replaced it, so it is history rather than a spec.
- insilicoterminal (the visual target) is a *custom* Vue split-tree, not a library — only
  the look is taken from it.
