# Cross-browser browser tests

Everything here runs in **both** Chromium and Firefox, since that split is what silently broke
before.

- `keybind.spec.mjs` — the key footprint: bare letters stay the page's, `Alt+z` then a key acts
  (`preventDefault()` + a `tilers keybind:` console line), `Control+z` is ours on the page and the
  browser's inside an input, the which-key `.tl-hint` reveals only after its delay, macOS takes
  `Control+t` (via a `navigator.platform` override), and a tile's `?` opens the help naming it. The
  lib prevents only when it acted, so the undo checks make an edit first.
- `seed-cache.spec.mjs` — the built-in per-band `localStorage` cache: `Alt+z s` writes
  `<storage_key>-<band>`, a reload restores it instead of re-seeding, another band uses another
  key, and `Alt+z S` caches and calls the host hook. Each says so in the dock's `.tl-notice`. Playwright gives each test a fresh context, so
  the cache starts empty without any wiping (an `addInitScript` clear would also run on `reload`
  and destroy what the test just saved).
- `autoscroll.spec.mjs` — a drag held past the root's top (over the host chrome) or inside its
  bottom band scrolls it with no further moves, and the drop lands in the scrolled view. Firefox is
  `fixme`: its drag never arms (moves go to the pressed header, not the capture surface).
- `chrome.spec.mjs` — the header is the framework's: the host's added buttons come before `+ ⧉ ? ✕`,
  a tab's `×` closes it alone (no drag starts) and the header's `✕` the whole tile, a locked dock
  (insilico's top-bar lock) shows no close, float, `+` or grip and doesn't drag until unlocked, and the maximize key takes the
  hovered tile.
- `header.spec.mjs` — a tile narrowed by its grip: its tabs give way first, down to their titles' first
  words, then its buttons fold from the left; the `✕` stays, and the tile stops at its header's least.
- `hidden.spec.mjs` — a hidden tab's content leaves the DOM (a half-typed chat draft is gone when shown again),
  unless its panel keeps it (Place Order's typed quantity survives); a tile dragged over another's header and on
  keeps both their content nodes.
- `float.spec.mjs` — `⧉` lifts a tile into the float layer with every content node kept, the grid
  filling in; a float stays put while the dock scrolls; its header moves it, `⊟` docks it, dragging its
  tab onto a header joins that tile; a host opens one straight into the layer.
- `foreign-drag.spec.mjs` — a native `dragenter` (with a `DataTransfer`, as a host card or a file
  sends) on an inactive tab activates it and shows its content.
- `grafana.spec.mjs` — the Grafana plugin (`tilers_grafana`) against `nix run .#dev -- grafana`
  and its testdata fixture: panels render natively in tiles, tab-joins switch panels, an inactive
  tab issues no queries, the root re-measures on a container-only resize, the cache survives a
  reload, declared and compiled mins hold when the window halves, a second load takes compiled sizes
  from the cache, `?`, `d` and `Control+z` stay Grafana's while `Alt+z ?` opens ours, and an idle dock mutates nothing. Chromium only, as its own project:
  `npm test -- --project grafana` (`GRAFANA_URL` overrides `http://127.0.0.1:54581`).

- `grafana-host.spec.mjs` — the same project, the plugin framed with `?_tilers.host` by a same-origin
  parent page (the dev Grafana allows embedding): panels sharing a `gridPos` open as tabs; a fresh seed fills the
  frame's width and height; nothing mounts
  before the parent's `host` answer; a published layout opens fresh, the browser's cache beats it;
  `leader S` posts `publish` only if allowed, and a `notify` reply shows in the toast; no flag, no messages.
- `react.spec.mjs` — `@evinvest/tilers-react` through `tilers_react/example` (plain React cards, the host's server
  played by sessionStorage): the seed is one tabbed tile matching its parent's box, a hidden `"unmount"` tab is not
  rendered while the `"keep"` one keeps its state, a tall card scrolls in
  the tile body, a saved layout handed back in after a reload is the same arrangement and reset is the seed,
  a corrupt one is a console miss that leaves the host's copy, and `keys="page"` hands the page's keymap the
  leader's commands as `ev:keymap` (running one by id saves) while `Alt+z` does nothing. Chromium only, as
  its own project; `REACT_URL` points it at another host of the same example (a Next app, say).
- `grafana-drag.spec.mjs` — a native drag from one panel's slot held over an inactive tab of another tile opens it, and
  that panel's content takes the drop.

## Run

```sh
nix run .#test -- e2e           # chromium + firefox against the insilico example, which it serves
nix run .#test -- e2e-grafana   # the grafana project against `nix run .#dev -- grafana`, which it starts
nix run .#test -- e2e-react     # the react project against tilers_react/example, which it builds and serves
```

Both run nixpkgs' Playwright and its pinned browsers (`js.playwright` in `flake.nix`). Against any
other host that mounts `PackedArea` (e.g. the real REA dashboard), from `tests/`:

```sh
TILERS_URL=http://127.0.0.1:8122/ playwright test --project chromium --project firefox
```
