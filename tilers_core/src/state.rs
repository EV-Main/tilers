//! The gesture reducer: every field the old Signal-driven renderer split across ~14 reactive
//! cells lives here on one [`PackedState`] as a plain field, and every event handler / effect is
//! a `&mut self` method whose inputs are already-extracted primitives (the binding does the DOM
//! read, passes plain numbers/strings in). So the whole drag/resize/undo/fit machine is ordinary
//! Rust — unit-testable without a DOM, and shared verbatim by the Dioxus and Leptos bindings.
//!
//! The imperative host API the old `PackedApi` exposed ([`place`](PackedState::place) /
//! [`save`](PackedState::save) / …) folds into methods here too; a binding wraps a mutable
//! accessor to its reactive cell to hand the host something to drive.
//!
//! View-model getters ([`frames`](PackedState::frames), [`content_slots`](PackedState::content_slots),
//! [`ghost`](PackedState::ghost), …) return plain data — ids and inline-style strings — that a
//! template renders 1:1, so all the `rsx!`/`view!`-adjacent computation lives here once.

use std::{
	cell::RefCell,
	collections::{HashMap, HashSet},
	rc::Rc,
};

use ev_lib::keymap::{Platform, Step, Trie};

use crate::{
	config::{Band, Config, Store},
	keys::{Builtin, Command, Help, Hint, KeyInput, KeyOutcome},
	model::{
		Group, GroupId, PanelId,
		packed::{DragSource, DropTarget, Floating, GridState, MinSize, PackedGrid},
		serial,
	},
	persist,
};

/// Root font size assumed before the first measure, and on a non-DOM target (the fuzzer). Every
/// browser's default.
const REM_PX: f64 = 16.0;
/// Columns a [`Config::scroll_x`] grid may run to: past any view, and few enough that packing a tile scans them all.
const SCROLL_COLS: u32 = 1024;
/// A press promotes to a drag only past this many px, so a click still activates a tab.
const DRAG_THRESHOLD: f64 = 4.0;
/// Px per frame a held drag scrolls at past a scroller's edge; its edge band ramps up to it.
#[cfg(target_arch = "wasm32")]
const MAX_AUTOSCROLL: f64 = 20.0;

/// Everything the packed layout needs to render and mutate itself, on one struct. The engine's
/// grid plus the live view geometry (`cols`/`step_px`/`band`/`root_*`, set by the measure),
/// the in-flight gestures (`drag`/`resize`), the keyboard-driven pane state
/// (`focused`/`maximized`/`help`/`popups`/`pending`/`notice`), the undo history, the `shown` band latch, and
/// the host `cfg`.
pub struct PackedState {
	grid: PackedGrid,
	cols: u32,
	/// Measured px-per-step on each axis (`width / cols`, `Config::row_h_rem`); `(0, 0)` until first
	/// measure. Rows render at [`step`](Self::step), which stretches this one.
	step_px: (f64, f64),
	/// The document's actual root font size, re-read at every measure. Bridges rem ⇄ px for the
	/// chrome height and a rem-expressed [`MinSize`].
	rem_px: f64,
	/// Every panel's declared min, mirrored from the binding's panel list. Host intent, not layout:
	/// floors are re-derived from it ([`refloor`](Self::refloor)) whenever the step or a tile's tabs change.
	panels: HashMap<PanelId, MinSize>,
	/// Each tile's least width in px, as the binding measured its header (`least_widths`): the ✕ stays on screen at it.
	headers: HashMap<GroupId, f64>,
	/// Its lock scope's; the user is held only while no float is open ([`held`](Self::held)).
	locked: bool,
	band: Band,
	drag: Option<Drag>,
	resize: Option<ResizeStart>,
	root_origin: (f64, f64),
	root_size: (f64, f64),
	/// The root's scroll offset, `(left, top)`: the tiles live in its scrolled content, the pointer in client px.
	scroll: (f64, f64),
	/// The view's edges may lie under a host's grips (see [`framed`]).
	framed: bool,
	/// The pane keyboard ops act on: set when a tile's header/tab/body is pressed. `maximized` is a
	/// pure view toggle (no model mutation) — the focused tile fills the container, the rest hide.
	focused: Option<GroupId>,
	maximized: Option<GroupId>,
	/// Floats in the order they were last pressed, topmost last: view state, so a raise is never an undo step.
	stack: Vec<GroupId>,
	help: bool,
	popups: HashSet<GroupId>,
	/// `cfg.keymap` resolved for this platform and config, and the scope a chord has opened in it.
	keys: Trie<Command>,
	notice: Option<Notice>,
	notices: u32,
	undo: UndoHistory,
	/// The [`Band`] whose layout is currently on screen — `None` until the first real measure, and
	/// reset to the new band by [`take_band`](PackedState::take_band) on every crossing.
	shown: Option<Band>,
	/// This instance's `.tl-packed` element — DOM reads stay inside it, never document-wide.
	#[cfg(target_arch = "wasm32")]
	root: Option<web_sys::Element>,
	/// Which dock answers the keyboard is decided across instances ([`claim_keys`](Self::claim_keys)).
	instance: u64,
	/// Its root sits inside another dock: with no dock pressed yet, the outer one answers.
	nested: bool,
	cfg: Config,
}
impl PackedState {
	pub fn new(cfg: Config) -> Self {
		let cols = cfg.steps.max(1);
		#[cfg(target_arch = "wasm32")]
		let platform = Platform::current();
		#[cfg(not(target_arch = "wasm32"))]
		let platform = Platform::Other;
		let keys = Trie::new(&cfg.keymap, platform, |c| cfg.binds(c));
		Self {
			grid: PackedGrid::default(),
			cols,
			step_px: (0.0, 0.0),
			rem_px: REM_PX,
			panels: HashMap::new(),
			headers: HashMap::new(),
			locked: false,
			band: Band::default(),
			drag: None,
			resize: None,
			root_origin: (0.0, 0.0),
			root_size: (0.0, 0.0),
			scroll: (0.0, 0.0),
			framed: false,
			focused: None,
			maximized: None,
			stack: Vec::new(),
			help: false,
			popups: HashSet::new(),
			keys,
			notice: None,
			notices: 0,
			undo: UndoHistory::default(),
			shown: None,
			#[cfg(target_arch = "wasm32")]
			root: None,
			instance: INSTANCES.with(|n| {
				n.set(n.get() + 1);
				n.get()
			}),
			nested: false,
			cfg,
		}
	}

	#[cfg(target_arch = "wasm32")]
	pub fn set_root(&mut self, el: web_sys::Element) {
		self.nested = el.parent_element().is_some_and(|p| p.closest(".tl-packed").expect("a constant, valid selector").is_some());
		self.root = Some(el);
	}

	/// A pointer pressed inside this dock. Bindings call it in the capture phase, so of nested docks
	/// the innermost claims last and keeps the keyboard.
	pub fn claim_keys(&self) {
		KEYS_OWNER.with(|o| o.set(Some(self.instance)));
		#[cfg(target_arch = "wasm32")]
		crate::page::settle(Some(self.instance));
	}

	/// Its keys into the page's keymap ([`Keys::Page`](crate::Keys::Page), [`Keys::Host`](crate::Keys::Host)), once its root is set: `run` runs a
	/// command on this dock, `escape` its [`escape`](Self::escape). The binding then calls
	/// [`page_escapes`](Self::page_escapes) as the state changes.
	#[cfg(target_arch = "wasm32")]
	pub fn join_page(&self, run: impl Fn(Command) + 'static, escape: impl Fn() + 'static) {
		use crate::keys::{Binding, Chord, Leaf, Node};
		assert!(self.root.is_some(), "joined once mounted: whether it is nested is known then");
		let bind = match &self.cfg.keys {
			crate::Keys::Own => panic!("a dock hearing its own keys joins no page keymap"),
			crate::Keys::Page => crate::page::ev_lib_page(),
			crate::Keys::Host(sink) => sink.clone(),
		};
		fn leaf<'a>(bs: &'a [Binding<Command>], id: &str) -> Option<&'a Command> {
			bs.iter().find_map(|b| match &b.node {
				Node::Run { id: i, command } if i == id => Some(command),
				Node::Scope { children, .. } => leaf(children, id),
				_ => None,
			})
		}
		fn leaves(bs: &[Binding<Command>], layer: &[Binding<Command>], cfg: &Config, run: &Rc<dyn Fn(Command)>) -> Vec<Binding<Leaf>> {
			bs.iter()
				.filter_map(|b| {
					let node = match &b.node {
						Node::Run { command, .. } if !cfg.binds(command) => return None,
						Node::Run { id, command } => Node::Run {
							id: id.clone(),
							command: Leaf {
								label: command.to_string(),
								run: {
									let (run, command) = (run.clone(), command.clone());
									Rc::new(move || run(command.clone()))
								},
							},
						},
						Node::Also { id } if !cfg.binds(leaf(layer, id).unwrap_or_else(|| panic!("{id:?} names no leaf of its layer"))) => return None,
						Node::Also { id } => Node::Also { id: id.clone() },
						Node::Scope { label, children } => match leaves(children, layer, cfg, run) {
							c if c.is_empty() => return None,
							children => Node::Scope { label: label.clone(), children },
						},
					};
					Some(Binding { on: b.on, node })
				})
				.collect()
		}
		let root = &self.cfg.keymap.root;
		let run: Rc<dyn Fn(Command)> = Rc::new(run);
		let dock = crate::page::Dock {
			nested: self.nested,
			keymap: leaves(root, root, &self.cfg, &run),
			escape: Binding {
				on: Chord { key: "Escape", .. }.into(),
				node: Node::Run {
					id: "escape".to_owned(),
					command: Leaf {
						label: "Close".to_owned(),
						run: Rc::new(escape),
					},
				},
			},
			escapes: self.escapes(),
			bind,
		};
		crate::page::join(self.instance, dock, KEYS_OWNER.with(|o| o.get()));
	}

	/// Tells the page's keymap whether Esc has something to close here.
	#[cfg(target_arch = "wasm32")]
	pub fn page_escapes(&self) {
		crate::page::escapes(self.instance, self.escapes(), KEYS_OWNER.with(|o| o.get()));
	}

	/// The pointer moved onto tile `over`, or off this dock. `over` carries what the maximize key does there when
	/// another dock answers it: claim the keys for this one, focus the tile and [`maximize`](Self::maximize) it.
	pub fn hover(&self, over: Option<(GroupId, Rc<dyn Fn()>)>) {
		let dock = self.instance;
		let was = HOVERED.with_borrow_mut(|h| match over {
			Some((tile, maximize)) => h.replace(Hovered { dock, tile, maximize }),
			None => h.take_if(|h| h.dock == dock),
		});
		drop(was); // out of the borrow: its closure may hold the last handle to a dock
	}

	fn owns_keys(&self) -> bool {
		KEYS_OWNER.with(|o| o.get()).map_or(!self.nested, |owner| owner == self.instance)
	}

	/// Insertion slot for cursor x `mx` among `group`'s tabs in the live preview DOM: the count of
	/// *real* tabs whose horizontal center is left of `mx` (so left-half ⇒ before, right-half ⇒ after).
	/// `dragged` are the panel ids the source carries — the preview already inserts them as the floating
	/// ghost's tab(s), so they're skipped, leaving the source-free order this index addresses (identical
	/// math whether re-homing into another group or reordering within one). The one place this layer
	/// measures, because the model has no tab widths; `None` on a non-wasm target, caller keeps the
	/// append default.
	#[cfg(target_arch = "wasm32")]
	fn tab_drop_index(&self, mx: f64, group: u64, dragged: &[String]) -> Option<usize> {
		use wasm_bindgen::JsCast;
		let root = self.root.as_ref().expect("binding sets the root at mount, before any drag");
		let nodes = root.query_selector_all(&format!("[data-dvg=\"{group}\"] .tl-tab")).expect("numeric-only selector");
		let (mut idx, mut shift) = (0, 0.0);
		for i in 0..nodes.length() {
			let el = nodes.get(i).expect("index below length").dyn_into::<web_sys::Element>().expect("selector matches elements");
			let r = el.get_bounding_client_rect();
			// Every `.tl-tab` carries `data-panel`; default "" just classes a (nonexistent) attr-less tab as real.
			if dragged.iter().any(|p| *p == el.get_attribute("data-panel").unwrap_or_default()) {
				shift += r.width(); // the preview's own tabs push the rest along; read them where they'd be without it
				continue;
			}
			if mx > r.x() - shift + r.width() / 2.0 {
				idx += 1;
			}
		}
		Some(idx)
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn tab_drop_index(&self, _: f64, _: u64, _: &[String]) -> Option<usize> {
		None
	}

	// ------- imperative host API (folded from the old `PackedApi`) -------

	//#[codestyle::skip(swappable-args)]
	/// Place `group` at a wanted `w×h`, floored by its tabs' declared mins: at column `at`, or where it packs.
	pub fn place(&mut self, group: Group, at: Option<u32>, w: u32, h: u32) {
		assert!(self.step_px.0 > 0.0, "place before the first measure: no step size yet");
		let (floor, cols) = (self.floor(&group.tabs, self.step_px), self.cols);
		self.base().place(group, at, w, h, floor, cols);
		self.refloor();
	}

	pub fn add_tab(&mut self, group: GroupId, panel: PanelId) {
		self.base().add_tab(group, panel);
		self.refloor();
	}

	/// Close `panel`'s tab, and its tile with its last one. A tab gone since the click was queued is ignored.
	pub fn close(&mut self, panel: &PanelId) {
		let base = self.base();
		if !base.cells.iter().map(|c| &c.group).chain(base.floats.iter().map(|f| &f.group)).any(|g| g.tabs.contains(panel)) {
			return;
		}
		self.base().close(panel);
		self.refloor();
	}

	/// Close every tab of `group`, and so the tile or float. One gone since the click was queued is ignored.
	pub fn close_tile(&mut self, group: GroupId) {
		let base = self.base();
		let Some(g) = base.cells.iter().map(|c| &c.group).chain(base.floats.iter().map(|f| &f.group)).find(|g| g.id == group) else {
			return;
		};
		for t in g.tabs.clone() {
			self.close(&t);
		}
	}

	/// Toggle `group` filling the view. A view override, never layout.
	pub fn maximize(&mut self, group: GroupId) {
		self.maximized = if self.maximized == Some(group) { None } else { Some(group) };
	}

	//#[codestyle::skip(swappable-args)]
	/// Open `group` floating above the grid at a wanted `w×h`, floored by its tabs' mins: centered in
	/// the view, a step down-right of any float already there, on top and focused.
	pub fn float(&mut self, group: Group, w: u32, h: u32) {
		assert!(self.step_px.0 > 0.0, "float before the first measure: no step size yet");
		let (min_w, min_h) = self.floor(&group.tabs, self.step_px);
		let (vc, vr) = self.view();
		let (w, h) = (w.max(min_w), h.max(min_h));
		let (mut x, mut y) = (vc.saturating_sub(w).div_euclid(2), vr.saturating_sub(h).div_euclid(2));
		let base = self.base();
		while base.floats.iter().any(|f| (f.x, f.y) == (x, y)) {
			(x, y) = (x + 1, y + 1);
		}
		let gid = group.id;
		base.floats.push(Floating { group, x, y, w, h, min_w, min_h });
		self.follow();
		self.focus(gid);
	}

	/// Float tile `group` out where it shows, the grid settling into its space; or dock a float where
	/// it shows, as a drag released with the float's header under the pointer would.
	pub fn toggle_float(&mut self, group: GroupId) {
		assert!(self.step_px.0 > 0.0, "toggle_float before the first measure: no step size yet");
		// The gestures address the cells this replaces.
		self.drag = None;
		self.resize_end();
		let ((sw0, sh0), (sw, sh), title) = (self.step_px, self.step(), self.title_h());
		match self.grid.floats.iter().find(|f| f.group.id == group) {
			Some(f) => {
				let (x, y, w, h) = self.shown(f);
				let (left, top) = (x as f64 * sw0 + self.scroll.0, y as f64 * sh0 + self.scroll.1);
				let (cx, cy) = (left + w as f64 * sw0 / 2.0, top + h as f64 * sh0 / 2.0);
				let source = DragSource::Tile(group);
				let target = self.grid.resolve_target(&source, cx, cy, cx, top + title / 2.0, sw, sh, title, self.cols, w.min(self.cols), h);
				self.grid.drop(source, target, self.cols);
			}
			None => {
				let c = self.grid.cells.iter().find(|c| c.group.id == group).expect("toggle_float: group exists");
				let at = |cell: u32, step: f64, scroll: f64, least: f64| ((cell as f64 * step - scroll) / least).round().max(0.0) as u32;
				let (x, y) = (at(c.x, sw, self.scroll.0, sw0), at(c.y, sh, self.scroll.1, sh0));
				self.grid.lift(group, x, y);
				self.focus(group);
			}
		}
		self.refloor();
	}

	/// The view's size in least steps, which a float's rect is in.
	fn view(&self) -> (u32, u32) {
		let fit = |len: f64, step: f64| ((len / step + 1e-9).floor() as u32).max(1);
		(fit(self.root_size.0, self.step_px.0), fit(self.root_size.1, self.step_px.1))
	}

	/// Where float `f` shows: capped to the view, its floor winning, then pulled inside it. Derived, so a
	/// view shrinking and growing back restores it exactly.
	fn shown(&self, f: &Floating) -> (u32, u32, u32, u32) {
		fit(f, self.view())
	}

	/// `gid`'s group, a tile's or a float's.
	fn group(&self, gid: GroupId) -> Option<&Group> {
		self.grid.cells.iter().map(|c| &c.group).chain(self.grid.floats.iter().map(|f| &f.group)).find(|g| g.id == gid)
	}

	/// The layout an edit lands on: while a resize is in flight the live grid is derived from its
	/// press layout, so the edit goes there and [`follow`](Self::follow) re-derives over it.
	fn base(&mut self) -> &mut PackedGrid {
		match &mut self.resize {
			Some(r) => &mut r.press,
			None => &mut self.grid,
		}
	}

	/// Re-derive the live grid from the press layout at the last cursor, so a gesture stays a function
	/// of (press layout, grip, cursor) whatever edits landed on that layout meanwhile.
	fn follow(&mut self) {
		let Some(r) = &self.resize else { return };
		if let Some(i) = r.press.floats.iter().position(|f| f.group.id == r.gid) {
			// The view at the press, as a tile's gesture holds its row: a view changing mid-gesture moves what shows, not the gesture.
			let ((sw, sh), (vc, vr)) = (self.step_px, r.view);
			let f = &r.press.floats[i];
			let (x, y, w, h) = fit(f, r.view);
			let d = |from: f64, to: f64, step: f64| ((to - from) / step).round() as i64;
			let (dx, dy) = (d(r.press_at.0, r.cursor.0, sw), d(r.press_at.1, r.cursor.1, sh));
			let (mw, mh, top) = (f.min_w.max(1) as i64, f.min_h.max(1) as i64, y as i64);
			let (mut left, mut right, mut bottom) = (x as i64, (x + w) as i64, (y + h) as i64);
			let (vc, vr) = (vc as i64, vr as i64);
			// An edge moves the float's own rect only; the view holds it in and its floor holds it open.
			match r.grip {
				Grip::Left => left = (left + dx).min(right - mw).max(0),
				Grip::Right => right = (right + dx).min(vc).max(left + mw),
				Grip::Wall => right = (right + dx).min(right).max(left + mw),
				Grip::Bottom => bottom = (bottom + dy).min(vr).max(top + mh),
				Grip::Fold => bottom = (bottom + dy).min(bottom).max(top + mh),
				Grip::Corner => (right, bottom) = ((right + dx).min(vc).max(left + mw), (bottom + dy).min(vr).max(top + mh)),
			}
			let mut g = r.press.clone();
			let f = &mut g.floats[i];
			(f.x, f.w, f.h) = (left as u32, (right - left) as u32, (bottom - top) as u32);
			f.y = y;
			g.state = GridState::Resizing;
			self.grid = g;
			return;
		}
		let Some(idx) = r.press.cells.iter().position(|c| c.group.id == r.gid) else {
			// The grabbed tile was closed under the gesture: there is nothing left to resize.
			self.grid = self.resize.take().expect("matched above").press;
			return;
		};
		let (sw, sh) = (self.step().0, r.row);
		let shift = |at: u32, from: f64, to: f64, step: f64| (at as i64 + ((to - from) / step).round() as i64).max(0) as u32;
		let c = &r.press.cells[idx];
		let (mut left, mut right, mut h) = (c.x, c.x + c.w, c.h);
		match r.grip {
			Grip::Left => left = shift(left, r.press_at.0, r.cursor.0, sw),
			Grip::Right => right = shift(right, r.press_at.0, r.cursor.0, sw),
			Grip::Wall => right = shift(right, r.press_at.0, r.cursor.0, sw).min(right), // the view's edge holds it in
			Grip::Bottom => h = shift(h, r.press_at.1, r.cursor.1, sh),
			// Above the fold the tile's bottom is where it shows: pulling up brings it to the pointer.
			Grip::Fold if shift(h, r.press_at.1, r.cursor.1, sh) < h => {
				let row = ((r.cursor.1 - self.root_origin.1 + self.scroll.1) / sh).round() as i64;
				h = (row - c.y as i64).clamp(1, h as i64) as u32;
			}
			Grip::Fold => {}
			Grip::Corner => (right, h) = (shift(right, r.press_at.0, r.cursor.0, sw), shift(h, r.press_at.1, r.cursor.1, sh)),
		}
		self.grid = r.press.resized(idx, left, right, h.max(1), self.cols);
		self.grid.state = GridState::Resizing;
	}

	/// Replace every panel's declared min — the binding mirrors its panel list here on each change.
	pub fn set_panels(&mut self, panels: HashMap<PanelId, MinSize>) {
		self.panels = panels;
		self.refloor();
	}

	/// Replace every tile's least width — the binding hands `least_widths` here whenever a header gives way.
	pub fn set_headers(&mut self, headers: HashMap<GroupId, f64>) -> bool {
		let changed = self.headers != headers;
		if changed {
			self.headers = headers;
			self.refloor();
		}
		changed
	}

	/// Whether the dock's lock scope locks it — the binding mirrors the nearest one here on each change.
	/// As it holds, a drag in flight lands nowhere and a resize ends where it is.
	pub fn set_locked(&mut self, locked: bool) {
		self.locked = locked;
		if self.held() {
			self.drag_cancel();
			self.resize_end();
		}
	}

	/// The lock holds only a dock without floats: a float would have nowhere to dock.
	fn held(&self) -> bool {
		self.locked && self.grid.floats.is_empty()
	}

	/// The floor a tile hosting `tabs` gets at `step`: the max of their resolved mins. A placement and a
	/// float take it at the least step, which no stretch goes under; a tile is held to it at the column step it renders at.
	fn floor(&self, tabs: &[PanelId], (sw, sh): (f64, f64)) -> (u32, u32) {
		tabs.iter()
			.map(|p| {
				self.panels
					.get(p)
					.unwrap_or_else(|| panic!("hosted panel {p:?} is undeclared: the binding's panels list every panel the layout hosts"))
					.resolve(sw, sh, self.rem_px, self.title_h())
			})
			.fold((0, 0), |(w, h), (pw, ph)| (w.max(pw), h.max(ph)))
	}

	/// A rendered tile's floor: its tabs', widened to what its header needs.
	fn held_open(&self, group: &Group, step: (f64, f64)) -> (u32, u32) {
		let (w, h) = self.floor(&group.tabs, step);
		let header = self.headers.get(&group.id).map_or(0, |px| (px / step.0).ceil() as u32);
		(w.max(header), h)
	}

	/// Re-derive every cell's floor at the column step it renders at and the least row, then reflow onto
	/// it, until the stretch the floors resolve at is the one they leave. A no-op before the first measure: there is no step
	/// to resolve against, and `set_measure` refloors once there is.
	fn refloor(&mut self) {
		if self.step_px.0 <= 0.0 {
			return;
		}
		let cols = self.cols;
		loop {
			let step = (self.step().0, self.step_px.1);
			let base = self.resize.as_ref().map_or(&self.grid, |r| &r.press);
			let floors: Vec<(u32, u32)> = base.cells.iter().map(|c| self.held_open(&c.group, step)).collect();
			let float_floors: Vec<(u32, u32)> = base.floats.iter().map(|f| self.held_open(&f.group, self.step_px)).collect();
			let base = self.base();
			for (c, (w, h)) in base.cells.iter_mut().zip(floors) {
				(c.min_w, c.min_h) = (w, h);
			}
			for (f, (w, h)) in base.floats.iter_mut().zip(float_floors) {
				(f.min_w, f.min_h) = (w, h);
			}
			base.refit(cols);
			if self.step().0 == step.0 {
				break;
			}
		}
		self.follow();
	}

	//#[codestyle::skip(swappable-args)]
	/// Tile `idx`'s right edge to `x + new_w` and its height to `new_h`: the grips' resize, at once.
	pub fn resize(&mut self, idx: usize, new_w: u32, new_h: u32) {
		let cols = self.cols;
		let base = self.base();
		let c = &base.cells[idx];
		*base = base.resized(idx, c.x, c.x + new_w, new_h, cols);
		base.reassign_ranks();
		self.follow();
	}

	/// Serialize the current layout (see [`serial`]).
	pub fn save(&self) -> String {
		serial::save(&self.grid)
	}

	/// Replace the layout with a previously [`save`](Self::save)d one; errors (not a silent reset)
	/// on a corrupt or future-version payload. The file may have been saved in another band, so it
	/// is settled into the live geometry — every panel it hosts must already have a declared min.
	pub fn load(&mut self, json: &str) -> Result<(), serial::LoadError> {
		self.grid = serial::load(json)?;
		self.drag = None;
		self.resize = None;
		self.refloor();
		Ok(())
	}

	pub fn mint_group_id(&mut self) -> GroupId {
		let id = self.base().mint_group_id();
		self.follow();
		id
	}

	pub fn cols(&self) -> u32 {
		self.cols
	}

	/// Whole rows of [`Config::row_h_rem`] the container shows.
	pub fn rows(&self) -> u32 {
		assert!(self.step_px.1 > 0.0, "rows before the first measure: no step size yet");
		(self.root_size.1 / self.step_px.1) as u32
	}

	/// The step tiles render at: a row stretches so a layout shorter than the view ends at its bottom,
	/// never below [`Config::row_h_rem`]. Read from the layout a gesture started on, so it holds still
	/// under the pointer; rounded down to a layout unit (1/64 px), so the end never spills into a scroll.
	fn step(&self) -> (f64, f64) {
		let (sw, row) = self.step_px;
		let layout = self.resize.as_ref().map_or(&self.grid, |r| &r.press);
		let depth = layout.cells.iter().map(|c| c.y + c.h).max().unwrap_or(0);
		let extent = layout.cells.iter().map(|c| c.x + c.w).max().unwrap_or(0);
		let fill = |least: f64, view: f64, n: u32| if n == 0 { least } else { least.max((view / n as f64 * 64.0).floor() / 64.0) };
		(if self.cfg.scroll_x { fill(sw, self.root_size.0, extent) } else { sw }, fill(row, self.root_size.1, depth))
	}

	/// The band the layout is stored under, which sets `cols`.
	pub fn band(&self) -> Band {
		self.band
	}

	/// Title-bar height in px — the one resolution of [`Config::title_h_rem`], used for the content
	/// overlay's chrome offset and the header's drop hit-test. The stylesheet sizes the same bar from
	/// the `--tl-title-h` the binding emits, so they agree by construction.
	pub fn title_h(&self) -> f64 {
		self.cfg.title_h_rem * self.rem_px
	}

	/// The root's inline style: the chrome band's height, and how far the grid's content runs, which
	/// sizes the layers the floats stay put in.
	pub fn root_style(&self) -> String {
		let (sw, sh) = self.step();
		let (w, h) = self.grid.cells.iter().fold((0, 0), |(w, h), c| (w.max(c.x + c.w), h.max(c.y + c.h)));
		format!("--tl-title-h:{}rem; --tl-extent-w:{}px; --tl-extent-h:{}px;", self.cfg.title_h_rem, w as f64 * sw, h as f64 * sh)
	}

	/// Read access to the live grid — for a host rebuilding its panel list from a restored layout.
	pub fn grid(&self) -> &PackedGrid {
		&self.grid
	}

	/// Wipe the layout back to empty (a host re-seeding a fresh band). Any gesture in flight goes
	/// with it: `drag`/`resize` hold cell *indices*, which address nothing once the cells are gone.
	pub fn reset(&mut self) {
		self.grid = PackedGrid::default();
		self.drag = None;
		self.resize = None;
	}

	// ------- effects, folded to methods -------

	/// Store the root's origin (to map pointer→grid space) and its content box, then reflow the
	/// grid to fill it: classify the width into a responsive band, stretch `cols` across the
	/// container's width (a horizontal step is `width / cols`, cols scaled per band; a vertical one is
	/// [`Config::row_h_rem`], stretched by `step`), and refloor tiles onto the new step. `framed`: the view's edges may lie under a host's grips.
	pub fn set_measure(&mut self, origin: (f64, f64), size: (f64, f64), framed: bool) {
		self.root_origin = origin;
		self.root_size = size;
		self.framed = framed;
		self.rem_px = root_font_px();
		let (width, height) = size;
		if width <= 0.0 || height <= 0.0 {
			return;
		}
		self.band = Band::of(width);
		let row = self.cfg.row_h_rem * self.rem_px;
		(self.cols, self.step_px) = if self.cfg.scroll_x {
			(SCROLL_COLS, (row, row))
		} else {
			let c = self.band.cols(self.cfg.steps.max(1));
			(c, (width / c as f64, row))
		};
		self.refloor();
	}

	/// The root's scroll offset, `(left, top)`.
	pub fn set_scroll(&mut self, at: (f64, f64)) {
		self.scroll = at;
		if let Some(c) = self.drag.as_ref().filter(|d| d.armed).map(|d| d.cursor) {
			self.drag_move(c); // the cursor now sits over other content
		}
		self.follow(); // a Fold grip reads the row under the cursor
	}

	/// Whether [`capture_undo`](Self::capture_undo) would actually push. A binding that captures via
	/// a single-signal effect reads this first (to subscribe) and only writes when it's `true`, so
	/// the resulting write doesn't re-fire the effect into a loop.
	pub fn wants_undo_snapshot(&self) -> bool {
		self.drag.is_none()
			&& self.grid.state == GridState::Settled
			&& !(self.grid.cells.is_empty() && self.grid.floats.is_empty())
			&& self.undo.states.get(self.undo.cursor) != Some(&self.grid)
	}

	/// Snapshot a *solid* layout into the undo history: only when the grid is at rest — no drag in
	/// flight, not mid-resize — and differs from the cursor's snapshot. `cells.is_empty()` skips
	/// the default grid before the host's seed lands, so undo can't walk back to a blank layout.
	pub fn capture_undo(&mut self) {
		if self.drag.is_some() {
			return;
		}
		if self.grid.state != GridState::Settled || (self.grid.cells.is_empty() && self.grid.floats.is_empty()) {
			return;
		}
		if self.undo.states.get(self.undo.cursor) == Some(&self.grid) {
			return;
		}
		self.undo.push(self.grid.clone());
	}

	/// Band-resolution latch: `Some(restored)` the first time a real step size lands, and again on
	/// every band change. `true` ⇒ this band's layout was restored from [`Config::store`];
	/// `false` ⇒ nothing usable was cached and the grid has been reset — the host must place its
	/// tiles (or load its own default). Called by the binding after every measure; it then invokes
	/// the host's `on_band` hook, and only then [`set_panels`](Self::set_panels): a restored layout may
	/// host panels the host only lists once `on_band` has rebuilt them, so its floors wait for that.
	pub fn take_band(&mut self) -> Option<bool> {
		let band = self.band();
		if self.step_px.0 <= 0.0 || self.shown == Some(band) {
			return None;
		}
		self.shown = Some(band);
		self.reset();
		let (json, key) = match &self.cfg.store {
			None => return Some(false),
			Some(Store::Local(k)) => {
				let key = format!("{k}-{band}");
				(persist::read(&key), format!("{key:?}"))
			}
			Some(Store::Host { read, .. }) => (read(band), format!("the host's {band}")),
		};
		let Some(json) = json else { return Some(false) };
		match serial::load(&json) {
			// An empty payload parses fine and renders a blank dock, which reads as a broken app rather
			// than as a cache to fall past — so it is a miss, like a corrupt one.
			Ok(grid) if grid.cells.is_empty() && grid.floats.is_empty() => {
				report(&format!("tilers: saved layout at {key} is empty; re-seeding"));
				Some(false)
			}
			Ok(grid) => {
				self.grid = grid;
				Some(true)
			}
			Err(e) => {
				report(&format!("tilers: saved layout at {key} is unusable ({e:?}); re-seeding"));
				Some(false)
			}
		}
	}

	// ------- gestures -------

	/// Pick up a whole tile by its header (empty area): arm a `Drag` and focus it. `start`/`grab`
	/// are client px + the pointer's offset within the header.
	pub fn press_tile(&mut self, gid: GroupId, start: (f64, f64), grab: (f64, f64)) {
		if self.resize.is_some() {
			return; // one gesture at a time: a drag would drop the cells the resize addresses
		}
		self.focus(gid);
		if self.held() {
			return; // a locked tile stays where it is
		}
		let (w, h, float_at) = match self.grid.floats.iter().find(|f| f.group.id == gid) {
			Some(f) => {
				let (x, y, w, h) = self.shown(f);
				(w, h, Some(((f.x, f.y), (x, y))))
			}
			None => self.grid.cells.iter().find(|c| c.group.id == gid).map(|c| (c.w, c.h, None)).expect("press_tile: group exists"),
		};
		self.drag = Some(Drag {
			source: DragSource::Tile(gid),
			src_w: w,
			src_h: h,
			start,
			grab,
			cursor: start,
			armed: false,
			target: None,
			carried: false,
			incoming: None,
			float_at,
		});
	}

	/// Tear a tab out of its group: arm a `Drag` and focus the origin.
	pub fn press_tab(&mut self, panel: PanelId, from: GroupId, start: (f64, f64), grab: (f64, f64)) {
		if self.resize.is_some() {
			return; // one gesture at a time: a drag would drop the cells the resize addresses
		}
		self.focus(from);
		let (tabs, w, h) = match self.grid.floats.iter().find(|f| f.group.id == from) {
			Some(f) => {
				let (_, _, w, h) = self.shown(f);
				(f.group.tabs.len(), w, h)
			}
			None => {
				let c = self.grid.cells.iter().find(|c| c.group.id == from).expect("press_tab: group exists");
				(c.group.tabs.len(), c.w, c.h)
			}
		};
		// A lone tab is its tile, so moving it keeps the tile.
		let source = if tabs > 1 { DragSource::Tab { panel, from } } else { DragSource::Tile(from) };
		self.drag = Some(Drag {
			source,
			src_w: w,
			src_h: h,
			start,
			grab,
			cursor: start,
			armed: false,
			target: None,
			carried: false,
			incoming: None,
			float_at: None,
		});
	}

	//#[codestyle::skip(swappable-args)]
	/// A native drag carrying `panel` (a host's own draggable) began: dragged over this dock it shows
	/// where it lands, and dropped it lands there — a tile of `w×h`, as [`place`](Self::place) wants
	/// it, or a tab of the strip it drops on. A panel already hosted moves, as dragging its tab would.
	/// The panel must already have a declared min. The binding forwards the drag's `dragover` to
	/// [`drag_move`](Self::drag_move), `drop` to [`drag_release`](Self::drag_release), leaving the dock
	/// to [`carry_out`](Self::carry_out) and `dragend` to [`drag_cancel`](Self::drag_cancel).
	pub fn carry(&mut self, panel: PanelId, w: u32, h: u32) {
		if self.resize.is_some() {
			return; // one gesture at a time: a drag would drop the cells the resize addresses
		}
		if self.held() {
			return; // a held dock takes no landing
		}
		let hosted = self
			.grid
			.cells
			.iter()
			.map(|c| (&c.group, c.w, c.h))
			.chain(self.grid.floats.iter().map(|f| (&f.group, f.w, f.h)))
			.find(|(g, ..)| g.tabs.contains(&panel))
			.map(|(g, w, h)| (g.id, g.tabs.len(), w, h));
		let (source, src_w, src_h, incoming) = match hosted {
			Some((from, tabs, w, h)) => {
				self.focus(from);
				let source = if tabs > 1 { DragSource::Tab { panel, from } } else { DragSource::Tile(from) };
				(source, w, h, None)
			}
			None => {
				let floor = self.floor(std::slice::from_ref(&panel), self.step_px);
				let (src_w, src_h) = (w.max(floor.0).min(self.cols), h.max(floor.1));
				(DragSource::Tile(self.grid.clone().mint_group_id()), src_w, src_h, Some((panel, w, h)))
			}
		};
		let (sw, sh) = self.step();
		self.drag = Some(Drag {
			source,
			src_w,
			src_h,
			start: (0.0, 0.0),
			grab: (src_w as f64 * sw / 2.0, src_h as f64 * sh / 2.0),
			cursor: (0.0, 0.0),
			armed: false,
			target: None,
			carried: true,
			incoming,
			float_at: None,
		});
	}

	/// A carry left the dock: it lands nowhere until it comes back.
	pub fn carry_out(&mut self) {
		if let Some(d) = self.drag.as_mut().filter(|d| d.carried) {
			d.armed = false;
			d.target = None;
		}
	}

	pub fn carrying(&self) -> bool {
		self.drag.as_ref().is_some_and(|d| d.carried)
	}

	/// The source a drop re-homes, `d`'s carried panel placed into `g` first when it isn't hosted yet,
	/// so preview and release land a carry through the one [`drop`](PackedGrid::drop).
	fn landing(&self, g: &mut PackedGrid, d: &Drag) -> DragSource {
		let Some((panel, w, h)) = &d.incoming else { return d.source.clone() };
		let gid = g.mint_group_id();
		g.place(Group::new(gid, panel.clone()), None, *w, *h, self.floor(std::slice::from_ref(panel), self.step_px), self.cols);
		DragSource::Tile(gid)
	}

	/// Advance an in-flight drag: arm past the `DRAG_THRESHOLD`, then resolve the live
	/// [`DropTarget`], refining a `Tab` slot from the preview's tab geometry (via `tab_drop_index`,
	/// a no-op without a DOM).
	pub fn drag_move(&mut self, cursor: (f64, f64)) {
		let Some(mut d) = self.drag.clone() else { return };
		if self.held() {
			return; // it never arms, so its release is a click
		}
		d.cursor = cursor;
		if !d.armed {
			let (dx, dy) = (cursor.0 - d.start.0, cursor.1 - d.start.1);
			// Below the threshold the ghost isn't shown yet, so the discarded cursor update is moot. A
			// carry passed its threshold outside the dock, where the drag began.
			if !d.carried && (dx * dx + dy * dy).sqrt() <= DRAG_THRESHOLD {
				return;
			}
			d.armed = true;
		}
		if let Some((_, (x, y))) = d.float_at {
			// A float moves under the pointer, held in the view: a function of its press and the cursor.
			let Some(i) = self.grid.floats.iter().position(|f| f.group.id == d.source.group()) else {
				self.drag = None; // closed under the gesture
				return;
			};
			let ((sw, sh), (vc, vr), (_, _, w, h)) = (self.step_px, self.view(), self.shown(&self.grid.floats[i]));
			let shift = |at: u32, from: f64, to: f64, step: f64, room: u32| (at as i64 + ((to - from) / step).round() as i64).clamp(0, room as i64) as u32;
			let f = &mut self.grid.floats[i];
			(f.x, f.y) = (shift(x, d.start.0, cursor.0, sw, vc.saturating_sub(w)), shift(y, d.start.1, cursor.1, sh, vr.saturating_sub(h)));
			self.drag = Some(d);
			return;
		}
		if d.incoming.is_some() {
			d.source = DragSource::Tile(self.grid.clone().mint_group_id()); // the id its landing will mint
		}
		let (ox, oy) = self.root_origin;
		let (sw, sh) = self.step();
		// Reference the moving block's center (ghost top-left + half its size), not the raw pointer —
		// the cell the block visibly covers is where it lands.
		let cx = cursor.0 - d.grab.0 + d.src_w as f64 * sw / 2.0;
		let cy = cursor.1 - d.grab.1 + d.src_h as f64 * sh / 2.0;
		let mut t = self.grid.resolve_target(
			&d.source,
			cx - ox + self.scroll.0,
			cy - oy + self.scroll.1,
			cursor.0 - ox + self.scroll.0,
			cursor.1 - oy + self.scroll.1,
			sw,
			sh,
			self.title_h(),
			self.cols,
			d.src_w,
			d.src_h,
		);
		// The model can only append (it has no tab geometry); refine the slot from the live preview's
		// tab rects, skipping the ghost's own tab(s) so we read the source-free order.
		if let DropTarget::Tab { group, index } = t {
			let dragged: Vec<String> = match (&d.source, &d.incoming) {
				(_, Some((panel, ..))) | (DragSource::Tab { panel, .. }, None) => vec![panel.0.clone()],
				(DragSource::Tile(g), None) => self.group(*g).expect("drag source group exists").tabs.iter().map(|p| p.0.clone()).collect(),
			};
			t = DropTarget::Tab {
				group,
				index: self.tab_drop_index(cursor.0, group.0, &dragged).unwrap_or(index),
			};
		}
		d.target = Some(t);
		self.drag = Some(d);
	}

	/// Commit a drag: an armed release runs the same [`drop`](PackedGrid::drop) the preview used; an
	/// unarmed release is a plain click, which activates a tab.
	pub fn drag_release(&mut self) {
		let Some(d) = self.drag.take() else { return };
		if d.float_at.is_some() {
			return; // it moved live
		}
		if d.armed {
			if let Some(t) = d.target.clone() {
				let mut g = self.grid.clone();
				let source = self.landing(&mut g, &d);
				g.drop(source, t, self.cols);
				self.grid = g;
				self.refloor();
			}
		} else if !d.carried
			&& let DragSource::Tab { panel, from } = &d.source
		{
			self.drag_enter_tab(*from, panel);
		}
	}

	/// A native drag (a host's card, a file) entered a tab: open it, so its content can take the drop.
	/// A tab gone since the event was queued is ignored.
	pub fn drag_enter_tab(&mut self, gid: GroupId, panel: &PanelId) {
		let base = self.base();
		if let Some(g) = base
			.cells
			.iter_mut()
			.map(|c| &mut c.group)
			.chain(base.floats.iter_mut().map(|f| &mut f.group))
			.find(|g| g.id == gid)
			&& let Some(i) = g.tabs.iter().position(|p| p == panel)
		{
			g.active = i;
		}
		self.follow();
	}

	pub fn drag_cancel(&mut self) {
		if let Some(d) = self.drag.take()
			&& let Some(((x, y), _)) = d.float_at
			&& let Some(f) = self.grid.floats.iter_mut().find(|f| f.group.id == d.source.group())
		{
			(f.x, f.y) = (x, y);
		}
	}

	/// One frame of a held drag: the innermost scroller (the root, its scrolling ancestors, then the
	/// page) that can still move toward the cursor's edge band, or past its edge, takes a step. Then
	/// the root's origin and scroll are re-read, since any ancestor's scroll moves them; `true` when
	/// they moved, and the target was re-resolved under the cursor.
	#[cfg(target_arch = "wasm32")]
	pub fn autoscroll(&mut self) -> bool {
		let Some(y) = self.drag.as_ref().filter(|d| d.armed && d.float_at.is_none()).map(|d| d.cursor.1) else {
			return false;
		};
		let root = self.root.clone().expect("binding sets the root at mount, before any drag");
		let window = web_sys::window().expect("a browser window");
		let page = window.document().expect("a document").scrolling_element().expect("a standards-mode document has one");
		let vh = window.inner_height().expect("innerHeight never throws").as_f64().expect("innerHeight is a number");
		let band = self.step().1;
		let ramp = |depth: f64| {
			if depth <= 0.0 {
				MAX_AUTOSCROLL
			} else {
				MAX_AUTOSCROLL * ((band - depth).max(0.0) / band).powi(2)
			}
		};
		// The page scrolls unless the host turned it off; anything else only where it shows a scrollbar.
		let scrolls = |e: &web_sys::Element| {
			let style = window.get_computed_style(e).expect("an element in the document").expect("an element has a computed style");
			let o = style.get_property_value("overflow-y").expect("reading a longhand never throws");
			if *e == page {
				!matches!(o.as_str(), "hidden" | "clip")
			} else {
				matches!(o.as_str(), "auto" | "scroll" | "overlay")
			}
		};
		let chain = std::iter::successors(Some(root.clone()), |e| e.parent_element())
			.filter(|e| *e != page)
			.chain(std::iter::once(page.clone()))
			.filter(scrolls);
		for e in chain {
			let (top, bottom) = if e == page {
				(0.0, vh)
			} else {
				let top = e.get_bounding_client_rect().top() + e.client_top() as f64;
				(top.max(0.0), (top + e.client_height() as f64).min(vh))
			};
			let (up, down) = (ramp(y - top), ramp(bottom - y));
			let (at, max) = (e.scroll_top() as f64, (e.scroll_height() - e.client_height()) as f64); // `scroll_top` is `f64` under `web_sys_unstable_apis`
			let step = if up >= down && up > 0.0 && at > 0.0 {
				-up.ceil()
			} else if down > 0.0 && at < max {
				down.ceil()
			} else {
				continue;
			};
			e.scroll_by_with_x_and_y(0.0, step);
			break;
		}
		// Sideways only the root itself runs past its view.
		if self.cfg.scroll_x {
			let x = self.drag.as_ref().expect("armed, checked above").cursor.0;
			let vw = window.inner_width().expect("innerWidth never throws").as_f64().expect("innerWidth is a number");
			let left = root.get_bounding_client_rect().left() + root.client_left() as f64;
			let (back, on) = (ramp(x - left.max(0.0)), ramp((left + root.client_width() as f64).min(vw) - x));
			let (at, max) = (root.scroll_left() as f64, (root.scroll_width() - root.client_width()) as f64);
			if back >= on && back > 0.0 && at > 0.0 {
				root.scroll_by_with_x_and_y(-back.ceil(), 0.0);
			} else if on > 0.0 && at < max {
				root.scroll_by_with_x_and_y(on.ceil(), 0.0);
			}
		}
		let r = root.get_bounding_client_rect();
		let (origin, scroll) = ((r.x(), r.y()), (root.scroll_left() as f64, root.scroll_top() as f64));
		if origin == self.root_origin && scroll == self.scroll {
			return false;
		}
		self.root_origin = origin;
		self.set_scroll(scroll);
		true
	}

	//#[codestyle::skip(swappable-args)]
	/// Begin a resize of tile or float `gid` from `grip` at the pointer `(px, py)`.
	pub fn resize_start(&mut self, gid: GroupId, grip: Grip, px: f64, py: f64) {
		if self.drag.is_some() || self.held() {
			return; // one gesture at a time, none in a held dock
		}
		self.resize_end(); // a second pointer on another grip: the first gesture ends where it is
		let free_left = match self.grid.cells.iter().position(|c| c.group.id == gid) {
			Some(idx) => self.grid.free_left(idx),
			None => self.shown(self.grid.floats.iter().find(|f| f.group.id == gid).expect("resize_start: group exists")).0 > 0,
		};
		assert!(grip != Grip::Left || free_left, "a left grip on a boundary: bindings render `Frame::grips`");
		self.focus(gid);
		let (row, view) = (self.step().1, self.view());
		self.resize = Some(ResizeStart {
			view,
			gid,
			grip,
			press: self.grid.clone(),
			press_at: (px, py),
			cursor: (px, py),
			row,
		});
		self.grid.state = GridState::Resizing;
	}

	pub fn resize_move(&mut self, cursor: (f64, f64)) {
		let Some(r) = &mut self.resize else { return };
		r.cursor = cursor;
		self.follow();
	}

	pub fn resize_end(&mut self) {
		let Some(r) = self.resize.take() else { return };
		self.grid.state = GridState::Settled;
		if r.press.cells.iter().any(|c| c.group.id == r.gid) {
			self.grid.reassign_ranks(); // a float's gesture never reaches the grid
		}
		self.refloor(); // the gesture held the stretch its floors resolved at; the layout it leaves may stretch otherwise
	}

	/// A body/tab press focuses the pane so keybinds act on whichever pane you last touched. A press
	/// is the user moving on, so it drops a pending chord.
	pub fn focus(&mut self, gid: GroupId) {
		self.focused = Some(gid);
		self.keys.cancel();
		let floats = &self.grid.floats;
		if floats.iter().any(|f| f.group.id == gid) {
			self.stack.retain(|g| *g != gid && floats.iter().any(|f| f.group.id == *g));
			self.stack.push(gid);
		}
	}

	/// `focused`/`maximized` filtered to a group the layout still holds. They're set by a press and
	/// never unset by one, but a group can vanish without any event to hear it on — a drag can tear
	/// the focused pane's last tab into a fresh group, or re-home it into another. Resolving liveness
	/// at every read is why nothing downstream has to remember to clear them.
	fn live(&self, gid: Option<GroupId>) -> Option<GroupId> {
		gid.filter(|g| self.group(*g).is_some())
	}

	/// Walk the undo history by `dir` and settle whatever comes back into the live geometry. A
	/// snapshot may have been taken at another step, so it needs the same refloor a
	/// [`load`](Self::load)ed layout does — restoring one verbatim would spill past `cols` or its floors.
	fn restore(&mut self, dir: i32) -> bool {
		let Some(g) = self.undo.step(dir) else { return false };
		self.grid = g;
		self.refloor();
		true
	}

	pub fn close_help(&mut self) {
		self.help = false;
	}

	/// The per-tile `?`: the help, aimed at that pane.
	pub fn open_help(&mut self, gid: GroupId) {
		self.focus(gid);
		self.help = true;
	}

	/// The window lost focus: the keys that would finish the chord go elsewhere.
	pub fn cancel_chord(&mut self) {
		self.keys.cancel();
	}

	// ------- view flags -------

	pub fn dragging(&self) -> bool {
		self.drag.is_some()
	}

	/// The grip of the resize in flight.
	pub fn resizing(&self) -> Option<Grip> {
		self.resize.as_ref().map(|r| r.grip)
	}

	// ------- keyboard -------

	/// One keydown. Esc is hard-wired: it closes the help, the inspect popups and a pending chord, and
	/// failing those, the focused float.
	pub fn on_key(&mut self, k: KeyInput) -> KeyOutcome {
		if !self.owns_keys() {
			let open = self.keys.hint().is_some();
			self.keys.cancel(); // another dock was pressed since this one's chord opened
			return KeyOutcome {
				prevent_default: false,
				changed: open,
			};
		}
		let esc = k.normalized().as_deref() == Some("Escape") && !k.editable.expect("a host listens on a browser window, whose keydowns know their target") && !k.composing;
		if esc && (self.help || !self.popups.is_empty()) {
			self.keys.cancel();
		}
		let was_open = self.keys.hint().is_some();
		if esc && !was_open && self.escape() {
			return KeyOutcome {
				prevent_default: true,
				changed: true,
			};
		}
		match self.keys.key(&k, &[]) {
			Step::Opened => {
				self.notice = None; // the hint takes its corner
				KeyOutcome {
					prevent_default: true,
					changed: true,
				}
			}
			Step::Closed => KeyOutcome {
				prevent_default: true,
				changed: true,
			},
			Step::Held => KeyOutcome {
				prevent_default: true,
				changed: was_open,
			},
			Step::Pass { cancelled } => KeyOutcome {
				prevent_default: false,
				changed: cancelled,
			},
			Step::Run { command, sequence } => {
				// Logged on recognition, before the command runs: a console line with no visible effect means
				// the command had nothing to act on, not that the keydown went unseen.
				#[cfg(target_arch = "wasm32")]
				web_sys::console::debug_1(&format!("tilers keybind: {sequence} → {command}").into());
				#[cfg(not(target_arch = "wasm32"))]
				let _ = sequence; // the console is the only consumer
				let acted = self.run(command);
				KeyOutcome {
					prevent_default: acted,
					changed: acted || was_open,
				}
			}
		}
	}

	/// Whether Esc has something to close: the help, the inspect popups, or failing those the focused float
	/// (never mid-gesture).
	pub fn escapes(&self) -> bool {
		self.help || !self.popups.is_empty() || self.escaping_float().is_some()
	}

	fn escaping_float(&self) -> Option<GroupId> {
		self.live(self.focused)
			.filter(|g| self.grid.floats.iter().any(|f| f.group.id == *g))
			.filter(|_| self.drag.is_none() && self.resize.is_none())
	}

	/// Esc, a chord pending aside: whether it closed something of [`escapes`](Self::escapes).
	pub fn escape(&mut self) -> bool {
		if self.help || !self.popups.is_empty() {
			self.help = false;
			self.popups.clear();
			return true;
		}
		match self.escaping_float() {
			Some(g) => {
				self.close_tile(g);
				true
			}
			None => false,
		}
	}

	/// `cmd`, as a key bound to it runs it; whether it acted.
	pub fn command(&mut self, cmd: Command) -> bool {
		self.run(cmd)
	}

	/// The leaf bound under `id`, as its keys run it; whether it acted. Panics on an id bound to nothing now.
	pub fn run_bound(&mut self, id: &str) -> bool {
		let cmd = self.keys.command(id, &[]).unwrap_or_else(|| panic!("no key runs {id:?} now")).clone();
		self.run(cmd)
	}

	/// Whether `cmd` acted. Commands that replace or drop cells wait out a gesture: `drag` and
	/// `resize` address cells that would vanish under them.
	fn run(&mut self, cmd: Command) -> bool {
		let gesture = self.drag.is_some() || self.resize.is_some();
		let b = match cmd {
			Command::Builtin(b) => b,
			Command::Custom { run, .. } => {
				run(self);
				return true;
			}
		};
		match b {
			Builtin::Undo => !gesture && !self.held() && self.restore(-1),
			Builtin::Redo => !gesture && !self.held() && self.restore(1),
			Builtin::Close => match self.live(self.focused) {
				Some(g) if !gesture && !self.held() => {
					self.close_tile(g);
					true
				}
				_ => false,
			},
			Builtin::Float => match self.live(self.focused) {
				Some(g) if !gesture && !self.held() => {
					self.toggle_float(g);
					true
				}
				_ => false,
			},
			Builtin::Maximize => match HOVERED.with_borrow(Clone::clone) {
				Some(h) if h.dock != self.instance => {
					// after this keydown reached every dock: it moves the keys, and must not be answered twice
					#[cfg(target_arch = "wasm32")]
					{
						use wasm_bindgen::{JsCast, closure::Closure};
						let run = Closure::once_into_js(move || (h.maximize)());
						web_sys::window()
							.expect("a browser window")
							.set_timeout_with_callback(run.unchecked_ref())
							.expect("setTimeout never throws");
					}
					#[cfg(not(target_arch = "wasm32"))]
					(h.maximize)();
					true
				}
				over => match self.live(over.map(|h| h.tile)).or(self.live(self.focused)) {
					Some(g) => {
						self.focus(g);
						self.maximize(g);
						true
					}
					None => false,
				},
			},
			Builtin::Inspect => match self.live(self.maximized).or(self.live(self.focused)) {
				Some(g) => {
					if !self.popups.remove(&g) {
						self.popups.insert(g);
					}
					true
				}
				None => false,
			},
			Builtin::Help => {
				self.help = !self.help;
				true
			}
			Builtin::Cache => {
				let band = self.band();
				match self.cfg.store.clone().expect("Cache resolves only with a store") {
					Store::Local(k) => {
						persist::write(&format!("{k}-{band}"), &self.save());
						self.notify(format!("Layout cached in this browser ({band})"));
					}
					Store::Host { write, .. } => {
						let json = self.save();
						after_key(move || write(band, json));
					}
				}
				true
			}
			Builtin::Publish => {
				if self.cfg.store.is_some() {
					self.run(Command::Builtin(Builtin::Cache));
				}
				let hook = self.cfg.on_publish.clone().expect("Publish resolves only with on_publish");
				let (band, json) = (self.band(), self.save());
				after_key(move || hook(band, json));
				true
			}
		}
	}

	// ------- view-model getters -------

	/// The grid the skeleton/content render: the live preview while an armed drag is in flight
	/// (other tiles settled under a cloned `drop`), else the real grid. One `drop` path.
	fn preview(&self) -> PackedGrid {
		let g = self.grid.clone();
		match &self.drag {
			Some(d) if d.armed => match &d.target {
				Some(t) => {
					let mut p = g;
					let source = self.landing(&mut p, d);
					p.drop(source, t.clone(), self.cols);
					p
				}
				None => g,
			},
			_ => g,
		}
	}

	/// The tile skeleton: one [`Frame`] per rendered tile (a maximized pane hides the rest) in the
	/// preview's order, then one per float, bottom to top. `titles` maps panel ids to their tab labels
	/// (owned by the binding).
	pub fn frames(&self, titles: &HashMap<PanelId, String>) -> Vec<Frame> {
		let g = self.preview();
		let (sw, sh) = self.step();
		let maximized = self.live(self.maximized);
		let view = (self.scroll.0 + self.root_size.0, self.scroll.1 + self.root_size.1);
		let mut out = Vec::new();
		for (idx, cell) in g.cells.iter().enumerate() {
			let gid = cell.group.id;
			// Maximize is a view-only override: the focused tile fills the container, others omitted.
			if maximized.is_some_and(|m| m != gid) {
				continue;
			}
			let (left, top, right, bottom) = (cell.x as f64 * sw, cell.y as f64 * sh, (cell.x + cell.w) as f64 * sw, (cell.y + cell.h) as f64 * sh);
			let style = if maximized == Some(gid) {
				"left:0; top:0; width:100%; height:100%;".to_string()
			} else {
				format!("left:{left}px; top:{top}px; width:{}px; height:{}px;", cell.w as f64 * sw, cell.h as f64 * sh)
			};
			let (shadow, tab_drop) = self.drop_flags(gid, cell);
			if shadow {
				// The drag's landing cell: a detail-less grey placeholder, no chrome, no content.
				out.push(Frame {
					gid,
					style,
					shadow: true,
					tab_drop: false,
					maximized: false,
					floating: false,
					locked: false,
					tabs: Vec::new(),
					grips: Vec::new(),
				});
				continue;
			}
			out.push(Frame {
				gid,
				style,
				shadow: false,
				tab_drop,
				maximized: maximized == Some(gid),
				floating: false,
				locked: self.held(),
				tabs: self.strip(&cell.group, titles),
				grips: self.grips((left, top, right, bottom), view, g.free_left(idx), maximized == Some(gid)),
			});
		}
		let (sw, sh) = self.step_px;
		for (k, f) in self.stacked(&g).into_iter().enumerate() {
			let gid = f.group.id;
			if maximized.is_some_and(|m| m != gid) {
				continue;
			}
			let (style, grips) = if maximized == Some(gid) {
				(sticky((0.0, 0.0, self.root_size.0, self.root_size.1), 201 + 2 * k), Vec::new())
			} else {
				let (x, y, w, h) = self.shown(f);
				let (left, top, right, bottom) = (x as f64 * sw, y as f64 * sh, (x + w) as f64 * sw, (y + h) as f64 * sh);
				(
					sticky((left, top, w as f64 * sw, h as f64 * sh), 201 + 2 * k),
					self.grips((left, top, right, bottom), self.root_size, x > 0, false),
				)
			};
			out.push(Frame {
				gid,
				style,
				shadow: false,
				tab_drop: false,
				maximized: maximized == Some(gid),
				floating: true,
				locked: false,
				tabs: self.strip(&f.group, titles),
				grips,
			});
		}
		out
	}

	/// `g`'s floats bottom to top: the last pressed on top, those never pressed under them in layout order.
	fn stacked<'g>(&self, g: &'g PackedGrid) -> Vec<&'g Floating> {
		let mut order: Vec<&Floating> = g.floats.iter().collect();
		order.sort_by_key(|f| self.stack.iter().position(|s| *s == f.group.id));
		order
	}

	/// `group`'s tab strip.
	fn strip(&self, group: &Group, titles: &HashMap<PanelId, String>) -> Vec<Tab> {
		group
			.tabs
			.iter()
			.enumerate()
			.map(|(i, id)| Tab {
				id: id.clone(),
				title: titles.get(id).cloned().unwrap_or_default(),
				active: i == group.active,
			})
			.collect()
	}

	//#[codestyle::skip(swappable-args)]
	/// The grips of a tile or float at `(left, top, right, bottom)` px, in paint order (the corner last,
	/// over the edges' ends), with their inline styles. A boundary between two tiles is the left one's
	/// right grip alone, so a left grip exists only on a `free_left` edge. In a [`framed`] view, a grip
	/// that would lie on the view's own edge (`view`, its right and bottom), under a host's grip, keeps
	/// clear of it: the right one of a rect reaching the band at the view's right is a [`Grip::Wall`],
	/// the bottom one of a rect reaching that band at its bottom a [`Grip::Fold`], which the stylesheet
	/// places from `--tl-wall`/`--tl-fold`, the view's edge right of the rect's left/below its top.
	fn grips(&self, (left, top, right, bottom): (f64, f64, f64, f64), (view_right, view_bottom): (f64, f64), free_left: bool, maximized: bool) -> Vec<(Grip, String)> {
		if self.held() {
			return Vec::new();
		}
		let grip = self.title_h() / 8.0; // the stylesheet's edge-grip thickness
		// A host's grip is guessed at most twice ours: its root font may be larger.
		let walled = self.framed && !maximized && left < view_right && right > view_right - 2.0 * grip;
		let folded = self.framed && !maximized && top < view_bottom && bottom > view_bottom - 2.0 * grip;
		[
			free_left.then_some((Grip::Left, String::new())),
			Some(if walled {
				(Grip::Wall, format!("--tl-wall:{}px;", view_right - left))
			} else {
				(Grip::Right, String::new())
			}),
			Some(if folded {
				(Grip::Fold, format!("--tl-fold:{}px;", view_bottom - top))
			} else {
				(Grip::Bottom, String::new())
			}),
			Some((Grip::Corner, String::new())),
		]
		.into_iter()
		.flatten()
		.collect()
	}

	/// While a drag is armed, does this preview cell render as the source's grey landing shadow, and
	/// is its header the `Tab` drop site?
	fn drop_flags(&self, gid: GroupId, cell: &crate::model::packed::Cell) -> (bool, bool) {
		match &self.drag {
			Some(d) if d.armed => match &d.target {
				Some(DropTarget::Tab { group, .. }) => (false, *group == gid),
				Some(DropTarget::Displace { .. }) | Some(DropTarget::Pack { .. }) => {
					let src = match &d.source {
						DragSource::Tile(g) => *g == gid,
						DragSource::Tab { panel, .. } => cell.group.tabs.iter().any(|p| p == panel),
					};
					(src, false)
				}
				None => (false, false),
			},
			_ => (false, false),
		}
	}

	/// The flat, id-keyed content overlay: for every panel the layout hosts, its inline style
	/// (positioned over its tile's body from the same grid rect, `display:none` unless active /
	/// hidden while carried by the ghost), its host group (a body click focuses it) and whether it is
	/// [`shown`](ContentSlot::shown). Panels the binding knows but the layout doesn't aren't in the map.
	pub fn content_slots(&self) -> HashMap<PanelId, ContentSlot> {
		let g = self.preview();
		let (sw, sh) = self.step();
		let hidden = self.ghost_hidden(&g);
		let maximized = self.live(self.maximized);
		// The committed grid too: what showed when a gesture started stays shown until it settles, so a drag never unmounts it.
		let shown: HashSet<PanelId> = [&g, &self.grid]
			.into_iter()
			.flat_map(|g| g.cells.iter().map(|c| &c.group).chain(g.floats.iter().map(|f| &f.group)))
			.filter(|group| maximized.is_none_or(|m| m == group.id))
			.map(|group| group.active_panel().clone())
			.collect();
		let mut map = HashMap::new();
		for cell in &g.cells {
			let active = cell.group.active_panel().clone();
			for id in &cell.group.tabs {
				let style = if hidden.contains(id) {
					"display:none;".to_string()
				} else {
					slot_style(maximized, cell.group.id, cell.x, cell.y, cell.w, cell.h, id == &active, sw, sh, self.title_h())
				};
				map.insert(
					id.clone(),
					ContentSlot {
						style,
						group: cell.group.id,
						shown: shown.contains(id),
					},
				);
			}
		}
		let (sw, sh, chrome) = (self.step_px.0, self.step_px.1, self.title_h());
		for (k, f) in self.stacked(&g).into_iter().enumerate() {
			let gid = f.group.id;
			let (x, y, w, h) = self.shown(f);
			let rect = if maximized == Some(gid) {
				(0.0, 0.0, self.root_size.0, self.root_size.1)
			} else {
				(x as f64 * sw, y as f64 * sh, w as f64 * sw, h as f64 * sh)
			};
			for id in &f.group.tabs {
				let visible = !hidden.contains(id) && id == f.group.active_panel() && maximized.is_none_or(|m| m == gid);
				let style = if visible {
					// Under its frame, which paints its border and grips over it: the frame's body is see-through.
					let (l, t, w, h) = rect;
					format!(
						"display:block; position:sticky; left:{l}px; top:calc({t}px + {chrome}px); width:{w}px; height:calc({h}px - {chrome}px); margin-bottom:calc({chrome}px - {h}px); z-index:{}; background:var(--tl-group-bg, #1e1e1e);",
						200 + 2 * k
					)
				} else {
					"display:none;".to_string()
				};
				map.insert(
					id.clone(),
					ContentSlot {
						style,
						group: gid,
						shown: shown.contains(id),
					},
				);
			}
		}
		map
	}

	/// Panels carried by the floating ghost: hidden in the overlay so their live content rides the
	/// cursor's ghost, not the snapped grey shadow at the landing cell.
	fn ghost_hidden(&self, preview: &PackedGrid) -> HashSet<PanelId> {
		match &self.drag {
			Some(d) if d.armed => match (&d.source, &d.incoming) {
				(_, Some((panel, ..))) => std::iter::once(panel.clone()).collect(),
				(DragSource::Tile(g), None) => preview
					.cells
					.iter()
					.find(|c| c.group.id == *g)
					.map(|c| c.group.tabs.iter().cloned().collect())
					.unwrap_or_default(),
				(DragSource::Tab { panel, .. }, None) => std::iter::once(panel.clone()).collect(),
			},
			_ => HashSet::new(),
		}
	}

	/// The floating ghost of whatever is being dragged: it tracks the pointer 1:1 (`cursor − grab`),
	/// keeping the grabbed point under the cursor, while its shadow snaps to the landing cell.
	pub fn ghost(&self, titles: &HashMap<PanelId, String>) -> Option<Ghost> {
		// The browser draws a carry's drag image; a moving float is its own.
		let d = self.drag.as_ref().filter(|d| d.armed && !d.carried && d.float_at.is_none())?;
		let tabs = match &d.source {
			DragSource::Tile(g) => self.strip(self.group(*g).expect("drag source group exists"), titles),
			DragSource::Tab { panel, .. } => vec![Tab {
				id: panel.clone(),
				title: titles.get(panel).cloned().unwrap_or_default(),
				active: true,
			}],
		};
		let (sw, sh) = self.step();
		Some(Ghost {
			tabs,
			left: d.cursor.0 - d.grab.0,
			top: d.cursor.1 - d.grab.1,
			w: d.src_w as f64 * sw,
			h: d.src_h as f64 * sh,
		})
	}

	/// One translucent `WxH` box per open inspect popup, placed from the same grid rect the tile
	/// uses. Dead/closed groups drop out of the filter (the set may keep stale ids).
	pub fn inspect(&self) -> Vec<(String, String)> {
		let g = self.preview();
		let (sw, sh) = self.step();
		g.cells
			.iter()
			.filter(|c| self.popups.contains(&c.group.id))
			.map(|c| {
				(
					format!(
						"left:{}px; top:{}px; width:{}px; height:{}px;",
						c.x as f64 * sw,
						c.y as f64 * sh,
						c.w as f64 * sw,
						c.h as f64 * sh
					),
					format!("{}x{}", c.w, c.h),
				)
			})
			.collect()
	}

	/// The `?` modal, while open. `titles` names the pane it targets.
	pub fn help(&self, titles: &HashMap<PanelId, String>) -> Option<Help> {
		self.help.then(|| Help {
			pane: self
				.live(self.focused)
				.and_then(|g| titles.get(self.group(g).expect("live() checked the group exists").active_panel()).cloned()),
			rows: self.keys.help(&[]),
		})
	}

	/// The which-key popup, while a chord is pending.
	pub fn hint(&self) -> Option<Hint> {
		self.keys.hint()
	}

	/// Say `text` in the dock's toast; the latest replaces any before it.
	pub fn notify(&mut self, text: String) {
		self.notices += 1;
		self.notice = Some(Notice { seq: self.notices, text });
	}

	/// The last [`notify`](Self::notify). It stays set: its fade-out is presentation, in CSS.
	pub fn notice(&self) -> Option<Notice> {
		self.notice.clone()
	}
}

/// A toast. `seq` keys its element, so a repeat remounts it and replays the fade.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
	pub seq: u32,
	pub text: String,
}

/// One tile or float in the skeleton view-model: its group id, position style, the drop-feedback
/// flags (`shadow` ⇒ render the grey landing placeholder, `tab_drop` ⇒ highlight the header), and its
/// tabs (empty when `shadow`).
pub struct Frame {
	pub gid: GroupId,
	pub style: String,
	pub shadow: bool,
	pub tab_drop: bool,
	/// Filling the view (see [`PackedState::maximize`]).
	pub maximized: bool,
	/// Above the grid (see [`PackedState::toggle_float`]): rendered in the floats layer, its body see-through.
	pub floating: bool,
	/// The dock is held (see [`PackedState::set_locked`]): no close, float, dock or `+`, no grips, nor a tab's close.
	pub locked: bool,
	pub tabs: Vec<Tab>,
	/// The grips to render, in paint order (none on a shadow), each with its inline style.
	pub grips: Vec<(Grip, String)>,
}

/// One tab in a [`Frame`]'s header: its panel id (render key + `data-panel`), label, and whether
/// it's the active tab.
pub struct Tab {
	pub id: PanelId,
	pub title: String,
	pub active: bool,
}

/// A panel's slot in the content overlay: its inline style and host group.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentSlot {
	pub style: String,
	pub group: GroupId,
	/// On screen, or carried by the drag ghost: its content must be mounted, whatever its [`Hidden`](crate::Hidden).
	pub shown: bool,
}
/// The floating drag ghost: the header it carries, top-left in client px, and its size in px.
pub struct Ghost {
	pub tabs: Vec<Tab>,
	pub left: f64,
	pub top: f64,
	pub w: f64,
	pub h: f64,
}
/// Where a tile is taken to resize it. `Left`/`Right` move that edge of its tile alone, pushing the
/// tiles it grows into ([`PackedGrid::resized`]); `Bottom` sets the height; the corner is `Right` and
/// `Bottom` at once. In a framed view, where the right or bottom grip would reach into the band a
/// host's grip may cover, `Wall` and `Fold` stand in for them just before it, and only shrink the tile. The edges are
/// thin strips over the content's own; nothing is taken from it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grip {
	Corner,
	Left,
	Right,
	Bottom,
	Fold,
	Wall,
}
impl Grip {
	pub fn class(self) -> &'static str {
		match self {
			Self::Corner => "tl-resize-handle",
			Self::Left => "tl-resize-left",
			Self::Right => "tl-resize-right",
			Self::Bottom => "tl-resize-bottom",
			Self::Fold => "tl-resize-fold",
			Self::Wall => "tl-resize-wall",
		}
	}

	pub fn cursor(self) -> &'static str {
		match self {
			Self::Corner => "nwse-resize",
			Self::Left | Self::Right => "ew-resize",
			Self::Bottom => "ns-resize",
			Self::Fold => "n-resize",
			Self::Wall => "w-resize",
		}
	}
}

/// Whether a dock's view edges may lie under a host's grips: its document is framed (a cross-origin
/// frame hides its element, which is still a frame), or its root sits in another dock's tile. Read
/// by the bindings for [`PackedState::set_measure`].
#[cfg(target_arch = "wasm32")]
pub fn framed(root: &web_sys::Element) -> bool {
	let win = web_sys::window().expect("a mounted root has a window");
	!matches!(win.frame_element(), Ok(None)) || root.parent_element().is_some_and(|p| p.closest(".tl-tile").expect("a constant, valid selector").is_some())
}

/// Each of `root`'s tiles' least width in px: its header with every tab at its label's least, the folding
/// buttons gone and the ✕ kept. Laid out to read, then put back before anything paints.
#[cfg(target_arch = "wasm32")]
pub fn least_widths(root: &web_sys::Element) -> HashMap<GroupId, f64> {
	use wasm_bindgen::JsCast;
	let list = root.query_selector_all(".tl-header[data-dvg]").expect("a constant, valid selector");
	let headers: Vec<(GroupId, web_sys::HtmlElement, web_sys::HtmlElement, web_sys::Element)> = (0..list.length())
		.map(|i| {
			list.item(i)
				.expect("within the list's length")
				.dyn_into::<web_sys::HtmlElement>()
				.expect("a header is an HTML element")
		})
		.filter(|h| h.closest(".tl-packed").expect("a constant, valid selector").as_ref() == Some(root))
		.map(|h| {
			let gid = GroupId(h.get_attribute("data-dvg").expect("selected by it").parse().expect("the binding writes a group id"));
			let fold = h
				.query_selector(":scope > .tl-actions > .tl-fold")
				.expect("a constant, valid selector")
				.expect("every header folds its buttons");
			let tile = h.closest(".tl-tile").expect("a constant, valid selector").expect("a header is a tile's");
			(gid, h, fold.dyn_into().expect("an HTML element"), tile)
		})
		.collect();
	let chrome: Vec<f64> = headers
		.iter()
		.map(|(_, h, _, tile)| tile.get_bounding_client_rect().width() - h.get_bounding_client_rect().width())
		.collect();
	for (_, h, fold, _) in &headers {
		h.style().set_property("width", "min-content").expect("a valid declaration");
		fold.style().set_property("display", "none").expect("a valid declaration");
	}
	let least = headers
		.iter()
		.zip(chrome)
		.map(|((gid, h, ..), chrome)| (*gid, h.get_bounding_client_rect().width() + chrome))
		.collect();
	for (_, h, fold, _) in &headers {
		h.style().remove_property("width").expect("a style is writable");
		fold.style().remove_property("display").expect("a style is writable");
	}
	least
}

/// The tile of the dock listening to `e` that `e`'s target is in; `None` over none of its own, a nested
/// dock's tile included. Read by the bindings for [`PackedState::hover`].
#[cfg(target_arch = "wasm32")]
pub fn tile_at(e: &web_sys::Event) -> Option<GroupId> {
	use wasm_bindgen::JsCast;
	let el = |t: Option<web_sys::EventTarget>| t.and_then(|t| t.dyn_into::<web_sys::Element>().ok()).expect("a pointer event on a root targets an element");
	let tile = el(e.target()).closest("[data-tile]").expect("a constant, valid selector")?;
	let dock = tile.closest(".tl-packed").expect("a constant, valid selector");
	let id = tile.get_attribute("data-tile").expect("selected by it");
	(dock == Some(el(e.current_target()))).then(|| GroupId(id.parse().expect("bindings write a group id")))
}

/// After the keydown releases the state, so a host's hook may `notify` back into it.
fn after_key(f: impl FnOnce() + 'static) {
	#[cfg(target_arch = "wasm32")]
	{
		use wasm_bindgen::{JsCast, closure::Closure};
		let run = Closure::once_into_js(f);
		web_sys::window().expect("a browser window").queue_microtask(run.unchecked_ref());
	}
	#[cfg(not(target_arch = "wasm32"))]
	f();
}

impl Drop for PackedState {
	fn drop(&mut self) {
		KEYS_OWNER.with(|o| {
			if o.get() == Some(self.instance) {
				o.set(None);
			}
		});
		#[cfg(target_arch = "wasm32")]
		crate::page::leave(self.instance, KEYS_OWNER.with(|o| o.get()));
		self.hover(None);
	}
}

thread_local! {
	static INSTANCES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
	/// The dock a pointer last pressed in, innermost first; `None` until a press, or once it is dropped.
	static KEYS_OWNER: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
	static HOVERED: RefCell<Option<Hovered>> = const { RefCell::new(None) };
}

/// The tile under the pointer, of nested docks the innermost's (see [`PackedState::hover`]).
#[derive(Clone)]
struct Hovered {
	dock: u64,
	tile: GroupId,
	maximize: Rc<dyn Fn()>,
}

/// A cached layout that couldn't be used. Loud on purpose: a seed cache that silently wipes itself
/// is indistinguishable from one that was never written.
fn report(msg: &str) {
	#[cfg(target_arch = "wasm32")]
	web_sys::console::error_1(&msg.into());
	#[cfg(not(target_arch = "wasm32"))]
	eprintln!("{msg}");
}

//#[codestyle::skip(swappable-args)]
/// Inline style placing a panel's content over its tile's body from the grid rect — the same math
/// the skeleton uses, so the two cannot drift apart. Inactive tabs are `display:none`;
/// a maximized group's active panel fills the container below the chrome, all others hidden.
fn slot_style(maximized: Option<GroupId>, group: GroupId, x: u32, y: u32, w: u32, h: u32, active: bool, step_w: f64, step_h: f64, chrome_h: f64) -> String {
	if let Some(mg) = maximized {
		if group != mg || !active {
			return "display:none;".into();
		}
		return format!("display:block; left:0; top:{chrome_h}px; width:100%; height:calc(100% - {chrome_h}px);");
	}
	if !active {
		return "display:none;".into();
	}
	// Tiles scale with the step px; the chrome band is a font-relative constant, so the content's
	// top/height bridge the two with `calc`.
	let (left, top) = (x as f64 * step_w, y as f64 * step_h);
	let (width, height) = (w as f64 * step_w, h as f64 * step_h);
	format!("display:block; left:{left}px; top:calc({top}px + {chrome_h}px); width:{width}px; height:calc({height}px - {chrome_h}px);")
}

/// Where float `f` shows in a `(cols, rows)` view: capped to it, its floor winning, then pulled inside it.
fn fit(f: &Floating, (vc, vr): (u32, u32)) -> (u32, u32, u32, u32) {
	let (w, h) = (f.w.min(vc).max(f.min_w).max(1), f.h.min(vr).max(f.min_h).max(1));
	(f.x.min(vc.saturating_sub(w)), f.y.min(vr.saturating_sub(h)), w, h)
}

/// A float's frame at `(left, top, width, height)` px of the view, painted at `z`. Sticky in a layer as
/// large as the scrolled content, so it stays put as the grid scrolls under it; its negative margin
/// takes it out of the layer's flow, so floats never stack.
fn sticky((l, t, w, h): (f64, f64, f64, f64), z: usize) -> String {
	format!("position:sticky; left:{l}px; top:{t}px; width:{w}px; height:{h}px; margin-bottom:-{h}px; z-index:{z};")
}

/// The document's root font size in px. Only ever reached from a live measure of a mounted element,
/// so every step here is guaranteed — a failure means the DOM isn't what it claims, which would
/// silently mis-scale every tile's chrome, so it panics instead.
#[cfg(target_arch = "wasm32")]
fn root_font_px() -> f64 {
	let win = web_sys::window().expect("a browser window");
	let root = win.document().expect("a document").document_element().expect("a document element");
	let style = win
		.get_computed_style(&root)
		.expect("our own document element is never cross-origin")
		.expect("a rendered root has a style declaration");
	// A *computed* font-size is always an absolute px length, whatever the author wrote.
	style
		.get_property_value("font-size")
		.expect("property lookup never throws")
		.trim_end_matches("px")
		.parse()
		.expect("computed font-size is an absolute px length")
}
#[cfg(not(target_arch = "wasm32"))]
fn root_font_px() -> f64 {
	REM_PX
}

/// An in-flight reposition: what was picked up, where the press began (client px, to measure the
/// `DRAG_THRESHOLD`), the live pointer (to drag the ghost naturally), and — once `armed` — the
/// live [`DropTarget`]. `src_w`/`src_h` size both the ghost and a `Pack` target's column clamp;
/// `grab` is the pointer's offset within the picked-up element, so the ghost rides under the same
/// point you grabbed.
#[derive(Clone)]
struct Drag {
	source: DragSource,
	src_w: u32,
	src_h: u32,
	start: (f64, f64),
	grab: (f64, f64),
	cursor: (f64, f64),
	armed: bool,
	target: Option<DropTarget>,
	/// A native drag ([`PackedState::carry`]): its pointer is the browser's, its ghost the drag image.
	carried: bool,
	/// A carried panel not hosted yet, and the `w×h` its tile wants; `source` is the tile its landing mints.
	incoming: Option<(PanelId, u32, u32)>,
	/// A float moved by its header: where it was stored and where it showed at the press.
	float_at: Option<((u32, u32), (u32, u32))>,
}

/// A resize in flight: the grabbed tile and grip, the layout and pointer at the press, and the
/// live pointer. The live grid is always `press` resized by `cursor − press_at`.
struct ResizeStart {
	gid: GroupId,
	grip: Grip,
	press: PackedGrid,
	press_at: (f64, f64),
	cursor: (f64, f64),
	/// The row px at the press: a view-height change mid-gesture restretches rows, never the rows dragged.
	row: f64,
	/// The view in least steps at the press, which holds a float's gesture in.
	view: (u32, u32),
}

/// Linear undo history of settled layouts with a cursor into it. `push` appends a fresh edit,
/// dropping any redo branch ahead of the cursor; `step` walks the cursor by ±1 and returns the
/// snapshot to restore (or `None` at an end).
// ponytail: linear, not a branching tree — two keys (undo/redo) can only express a line. Promote to
// a real tree once there's UI to pick a branch.
#[derive(Default)]
struct UndoHistory {
	states: Vec<PackedGrid>,
	cursor: usize,
}

impl UndoHistory {
	fn push(&mut self, g: PackedGrid) {
		if !self.states.is_empty() {
			self.states.truncate(self.cursor + 1);
		}
		self.states.push(g);
		self.cursor = self.states.len() - 1;
	}

	fn step(&mut self, dir: i32) -> Option<PackedGrid> {
		let next = self.cursor.checked_add_signed(dir as isize)?;
		let g = self.states.get(next)?.clone();
		self.cursor = next;
		Some(g)
	}
}
