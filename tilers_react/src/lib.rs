#![feature(default_field_values)]
//! The wasm half of `@evinvest/tilers-react`: panels hosted in the tilers Leptos binding, each a bare
//! slot `index.tsx` portals its React content into. What a host decides (seed, store, keys) comes in
//! through [`mount`]; the React side owns nothing of the layout.

use std::{
	any::Any,
	cell::RefCell,
	collections::{HashMap, HashSet},
	rc::Rc,
	sync::Arc,
};

use js_sys::{Array, Function, Map, Object, Reflect};
use leptos::{
	mount::{UnmountHandle, mount_to},
	prelude::*,
	tachys::view::any_view::AnyViewState,
};
use send_wrapper::SendWrapper;
use tilers_leptos::{
	Band, Config, DockPanel, Group, GroupId, Hidden, Keys, MinSize, PackedApi, PackedArea, PanelId, Store,
	keys::{Binding, Chord, Leaf, Node},
};
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

/// What a [`Seed`]'s min is counted in.
#[wasm_bindgen]
#[derive(Clone, Copy)]
pub enum Unit {
	Px,
	Rem,
}

/// One panel: what its content needs (`0` = nothing beyond the chrome), whether it stays mounted while hidden, and where a fresh layout puts it.
#[wasm_bindgen]
pub struct Seed {
	id: PanelId,
	title: String,
	min: MinSize,
	hidden: Hidden,
	/// `x, y, w, h` in the host's columns; panels sharing one open as the tabs of one tile.
	at: Option<(u32, u32, u32, u32)>,
}

#[wasm_bindgen]
impl Seed {
	//#[codestyle::skip(swappable-args)]
	#[wasm_bindgen(constructor)]
	pub fn new(id: String, title: String, min_w: f64, min_h: f64, unit: Unit, keep: bool) -> Self {
		Self {
			min: min(&id, min_w, min_h, unit),
			hidden: if keep { Hidden::Keep } else { Hidden::Unmount },
			id: PanelId(id),
			title,
			at: None,
		}
	}

	//#[codestyle::skip(swappable-args)]
	pub fn at(mut self, x: u32, y: u32, w: u32, h: u32) -> Self {
		assert!(w >= 1, "rect of {:?} is empty: x={x} y={y} w={w} h={h}", self.id);
		assert!(h >= 1, "rect of {:?} is empty: x={x} y={y} w={w} h={h}", self.id);
		self.at = Some((x, y, w, h));
		self
	}
}

#[wasm_bindgen]
pub struct Dock {
	panels: RwSignal<Vec<DockPanel>>,
	api: StoredValue<Option<PackedApi>>,
	seeds: Arc<Vec<Seed>>,
	columns: Option<u32>,
	view: UnmountHandle<AnyViewState>,
	owner: Owner, // after `view`: field order is drop order too
}
#[wasm_bindgen]
impl Dock {
	/// Retitle every panel in place; order, and so every mounted panel, is untouched. `titles` maps each panel id to its title.
	pub fn set_titles(&self, titles: Map) {
		let next: Vec<String> = self.panels.with_untracked(|ps| {
			assert_eq!(titles.size() as usize, ps.len(), "set_titles carries every panel, and only those");
			ps.iter()
				.map(|p| titles.get(&JsValue::from_str(&p.id.0)).as_string().unwrap_or_else(|| panic!("set_titles is missing {:?}", p.id)))
				.collect()
		});
		if self.panels.with_untracked(|ps| ps.iter().map(|p| &p.title).eq(next.iter())) {
			return;
		}
		self.panels.update(|ps| ps.iter_mut().zip(next).for_each(|(p, t)| p.title = t));
	}

	//#[codestyle::skip(swappable-args)]
	/// Re-declare what `id`'s content needs.
	pub fn set_min(&self, id: String, w: f64, h: f64, unit: Unit) {
		let min = min(&id, w, h, unit);
		let id = PanelId(id);
		let i = self
			.panels
			.with_untracked(|ps| ps.iter().position(|p| p.id == id))
			.unwrap_or_else(|| panic!("set_min of unknown panel {id:?}"));
		if self.panels.with_untracked(|ps| ps[i].min == min) {
			return;
		}
		self.panels.update(|ps| ps[i].min = min);
	}

	/// Panel ids the layout hosts; the rest are closed, and are what `+` offers.
	pub fn hosted(&self) -> Vec<String> {
		self.api().tab_ids().into_iter().map(|p| p.0).collect()
	}

	pub fn add_tab(&self, gid: u64, id: String) {
		let id = PanelId(id);
		assert!(self.panels.with_untracked(|ps| ps.iter().any(|p| p.id == id)), "add_tab of unknown panel {id:?}");
		assert!(!self.api().tab_ids().contains(&id), "add_tab of {id:?}, which is already hosted");
		self.api().add_tab(GroupId(gid), id);
	}

	/// Say `text` in the dock's toast.
	pub fn notify(&self, text: String) {
		self.api().notify(text);
	}

	/// What `leader s` does: this band's layout to the store.
	pub fn save(&self) {
		self.api().run("cache");
	}

	/// Back to the seed. The store keeps what it holds.
	pub fn reset(&self) {
		let api = self.api();
		api.reset();
		seed(api, &self.seeds, self.columns);
	}

	/// The view unmounts before its owner disposes the signals it reads.
	pub fn unmount(self) {
		let Self { view, owner, .. } = self;
		drop(view);
		drop(owner);
	}

	fn api(&self) -> PackedApi {
		self.api.get_value().expect("on_band runs at the first measure, before any tile exists to ask")
	}
}

/// - `columns`: what every seed's `at` is counted in; `None` ⇒ no seed has one, and all open as the tabs of one tile filling the view.
/// - the store: `store_key` (`localStorage`), or `saved` (band → layout JSON the host fetched) with `save(band, json)`, or neither.
/// - `published`: band → a default layout, opened when the store has none; `on_publish(band, json)` binds `leader S`.
/// - `bind(binding) -> unbind`: the page's keymap is the host's, and takes the dock's bindings; `None` ⇒ a listener of its own.
/// - `on_slot(id, el)` fires when a panel's slot mounts, `on_slot(id, null)` when it unmounts; `on_add(gid)` is each tile's `+`.
#[wasm_bindgen]
pub fn mount(
	root: HtmlElement,
	mut seeds: Vec<Seed>,
	columns: Option<u32>,
	store_key: Option<String>,
	saved: Option<Map>,
	save: Option<Function>,
	published: Map,
	on_publish: Option<Function>,
	bind: Option<Function>,
	on_slot: Function,
	on_add: Option<Function>,
) -> Dock {
	console_error_panic_hook::set_once();
	let known: HashSet<PanelId> = seeds.iter().map(|s| s.id.clone()).collect();
	assert!(!seeds.is_empty(), "a dock needs panels, each with its own id");
	assert!(known.len() == seeds.len(), "a dock needs panels, each with its own id");
	match columns {
		Some(columns) => {
			for s in &seeds {
				let (x, _, w, _) = s.at.unwrap_or_else(|| panic!("{:?} has no rect, while its siblings are counted in {columns} columns", s.id));
				assert!(x + w <= columns, "rect of {:?} runs past {columns} columns: x={x} w={w}", s.id);
			}
			seeds.sort_by_key(|s| s.at.map(|(x, y, ..)| (y, x))); // stable: panels sharing a rect keep the host's order
		}
		None => assert!(seeds.iter().all(|s| s.at.is_none()), "a rect needs `columns` to be counted in"),
	}
	let seeds = Arc::new(seeds);

	let store = match (store_key, saved, save) {
		(Some(key), None, None) => Some(Store::Local(key)),
		(None, Some(saved), Some(save)) => {
			let saved = Rc::new(RefCell::new(bands(&saved, "saved")));
			Some(Store::Host {
				read: Rc::new({
					let saved = saved.clone();
					move |band: Band| saved.borrow().get(&band.to_string()).cloned()
				}),
				write: Rc::new(move |band: Band, json: String| {
					saved.borrow_mut().insert(band.to_string(), json.clone());
					save.call2(&JsValue::NULL, &JsValue::from_str(&band.to_string()), &JsValue::from_str(&json))
						.expect("save handler threw");
				}),
			})
		}
		(None, None, None) => None,
		_ => panic!("a store is a key, or the host's saved layouts with its save"),
	};
	let published = bands(&published, "published");
	let config = Config {
		store,
		on_publish: on_publish.map(|f| {
			Rc::new(move |band: Band, json: String| {
				f.call2(&JsValue::NULL, &JsValue::from_str(&band.to_string()), &JsValue::from_str(&json))
					.expect("on_publish handler threw");
			}) as Rc<dyn Fn(Band, String)>
		}),
		keys: match bind {
			Some(bind) => Keys::Host(Rc::new(move |b: Binding<Leaf>| -> Box<dyn Any> {
				let mut held = Vec::new();
				let unbind: Function = bind
					.call1(&JsValue::NULL, &js_binding(b, &mut held))
					.expect("bind handler threw")
					.dyn_into()
					.expect("bind answers its unbind");
				Box::new(Bound { unbind, held })
			})),
			None => Keys::Own,
		},
		keymap: Config::default().keymap.root.into_iter().take(1).collect::<Vec<_>>().into(), // the leader is first; a JS page owns its root undo chords
		..Default::default()
	};
	let on_slot = SendWrapper::new(on_slot);
	let on_add = on_add.map(|f| {
		let f = SendWrapper::new(f);
		Arc::new(move |gid: GroupId| {
			f.call1(&JsValue::NULL, &JsValue::from(gid.0)).expect("on_add handler threw");
		}) as Arc<dyn Fn(GroupId) + Send + Sync>
	});

	let owner = Owner::new();
	let (panels, api, view) = owner.with(|| {
		let panels = RwSignal::new(seeds.iter().map(|s| slot(s, &on_slot)).collect::<Vec<_>>());
		let api = StoredValue::new(None);
		let on_band: Arc<dyn Fn(PackedApi) + Send + Sync> = Arc::new({
			let seeds = seeds.clone();
			move |a: PackedApi| {
				api.set_value(Some(a));
				let band = a.band();
				if !a.restored()
					&& let Some(json) = published.get(&band.to_string())
					&& let Err(e) = a.load(json)
				{
					web_sys::console::error_1(&format!("tilers: published layout for {band} did not load ({e:?}); seeding").into());
				}
				if a.restored() {
					let stale: Vec<PanelId> = a.tab_ids().into_iter().filter(|id| !known.contains(id)).collect();
					if stale.is_empty() {
						return;
					}
					web_sys::console::warn_1(&format!("tilers: saved layout hosts panels the host no longer has ({stale:?}); re-seeding").into());
					a.reset();
				}
				seed(a, &seeds, columns);
			}
		});
		let view = match on_add {
			Some(on_add) => mount_to(root, move || view! { <PackedArea panels=panels config=config on_band=on_band on_add=on_add /> }.into_any()),
			None => mount_to(root, move || view! { <PackedArea panels=panels config=config on_band=on_band /> }.into_any()),
		};
		(panels, api, view)
	});
	Dock {
		panels,
		api,
		seeds,
		columns,
		view,
		owner,
	}
}

//#[codestyle::skip(swappable-args)]
fn min(id: &str, w: f64, h: f64, unit: Unit) -> MinSize {
	assert!(w >= 0.0, "min of {id:?} is negative: {w}x{h}");
	assert!(h >= 0.0, "min of {id:?} is negative: {w}x{h}");
	match unit {
		Unit::Px => MinSize::Px { w, h },
		Unit::Rem => MinSize::Rem { w, h },
	}
}

/// A fresh layout. With `columns`, each rect's edges are scaled onto the grid's, so neighbours meet and the
/// last reaches the view's edge; without, every panel is a tab of one tile filling the view.
fn seed(a: PackedApi, seeds: &[Seed], columns: Option<u32>) {
	let cols = a.cols();
	let Some(columns) = columns else {
		let group = Group {
			id: a.mint_group_id(),
			tabs: seeds.iter().map(|s| s.id.clone()).collect(),
			active: 0,
		};
		// half the view's rows, stretched to fill it: a tab torn out inherits its tile's size, so the two still fit the view
		a.place(group, Some(0), cols, a.rows().div_euclid(2).max(1));
		return;
	};
	let edge = |e: u32| (e as f64 * cols as f64 / columns as f64).round() as u32;
	for run in seeds.chunk_by(|a, b| a.at == b.at) {
		let (x, _, w, h) = run[0].at.expect("checked at mount");
		let group = Group {
			id: a.mint_group_id(),
			tabs: run.iter().map(|s| s.id.clone()).collect(),
			active: 0,
		};
		a.place(group, Some(edge(x)), (edge(x + w) - edge(x)).max(1), h);
	}
}

/// `m`'s `sm`/`md`/`xl` entries, each a layout JSON string.
fn bands(m: &Map, what: &str) -> HashMap<String, String> {
	m.for_each(&mut |_, k| {
		let k = k.as_string().unwrap_or_else(|| panic!("{what} is keyed by band"));
		assert!(["sm", "md", "xl"].contains(&k.as_str()), "{what}[{k:?}] is not a band (sm, md, xl)");
	});
	["sm", "md", "xl"]
		.into_iter()
		.filter_map(|band| {
			let layout = m.get(&JsValue::from_str(band));
			(!layout.is_undefined()).then(|| (band.to_string(), layout.as_string().unwrap_or_else(|| panic!("{what}[{band:?}] is not a string"))))
		})
		.collect()
}

/// A binding in the host's keymap until dropped.
struct Bound {
	unbind: Function,
	held: Vec<Closure<dyn Fn()>>,
}
impl Drop for Bound {
	fn drop(&mut self) {
		self.unbind.call0(&JsValue::NULL).expect("unbind handler threw");
		self.held.clear(); // after: the host no longer runs them
	}
}

/// As `@evinvest/keymap` spells one: `{ on: { other, mac }, id, run: { label, run } }` or `{ on, label, children }` or `{ on, also }`.
fn js_binding(b: Binding<Leaf>, held: &mut Vec<Closure<dyn Fn()>>) -> Object {
	let set = |o: &Object, k: &str, v: &JsValue| {
		Reflect::set(o, &JsValue::from_str(k), v).expect("a plain object takes any key");
	};
	let chord = |c: Chord| {
		let o = Object::new();
		set(&o, "key", &JsValue::from_str(c.key));
		set(&o, "ctrl", &JsValue::from_bool(c.ctrl));
		set(&o, "alt", &JsValue::from_bool(c.alt));
		set(&o, "meta", &JsValue::from_bool(c.meta));
		o
	};
	let out = Object::new();
	let on = Object::new();
	set(&on, "other", &chord(b.on.other));
	set(&on, "mac", &chord(b.on.mac));
	set(&out, "on", &on);
	match b.node {
		Node::Run { id, command: Leaf { label, run } } => {
			let f = Closure::<dyn Fn()>::new(move || run());
			let leaf = Object::new();
			set(&leaf, "label", &JsValue::from_str(&label));
			set(&leaf, "run", f.as_ref());
			held.push(f);
			set(&out, "id", &JsValue::from_str(&id));
			set(&out, "run", &leaf);
		}
		Node::Scope { label, children } => {
			set(&out, "label", &JsValue::from_str(&label));
			set(&out, "children", &children.into_iter().map(|c| js_binding(c, held)).collect::<Array>());
		}
		Node::Also { id } => set(&out, "also", &JsValue::from_str(&id)),
	}
	out
}

/// A panel whose content is a bare slot the React side portals into; its content scrolls inside it.
fn slot(seed: &Seed, on_slot: &SendWrapper<Function>) -> DockPanel {
	let id = seed.id.clone();
	let on_slot = on_slot.clone();
	DockPanel {
		id: seed.id.clone(),
		title: seed.title.clone(),
		min: seed.min,
		hidden: seed.hidden,
		content: Arc::new(move || {
			let node = NodeRef::<leptos::html::Div>::new();
			let (id, on_slot) = (id.clone(), on_slot.clone());
			let key = id.0.clone();
			on_cleanup({
				let (id, on_slot) = (id.clone(), on_slot.clone());
				move || {
					on_slot.call2(&JsValue::NULL, &JsValue::from_str(&id.0), &JsValue::NULL).expect("on_slot handler threw");
				}
			});
			node.on_load(move |el| {
				on_slot.call2(&JsValue::NULL, &JsValue::from_str(&id.0), &el).expect("on_slot handler threw");
			});
			view! {
				<div
					class="tl-slot"
					data-panel=key
					style="width:100%;height:100%;overflow:auto"
					node_ref=node
				></div>
			}
			.into_any()
		}),
		..
	}
}
