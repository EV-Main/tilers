//! The Leptos view over [`PackedState`]. One `RwSignal<PackedState, LocalStorage>` (thread-local:
//! the state holds `Rc`s, so it is `!Send`) drives everything. The tile skeleton is a coarse
//! reactive block — it holds no user content, so rebuilding it on every state change is harmless —
//! while the content overlay is a keyed `<For>` whose per-panel position is a fine-grained reactive
//! style, so a panel's node survives layout restructuring while still tracking its tile. Every
//! `on:*` reads one DOM primitive and forwards it to the identical core reducer method.

use std::{
	collections::HashMap,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use leptos::prelude::*;
#[cfg(target_arch = "wasm32")]
use tilers_core::Keys;
use tilers_core::{Band, CSS, Config, Group, GroupId, Hidden, MinSize, PackedState, PanelId, model::serial::LoadError};

use crate::{lock::Scope, panel::DockPanel};

/// Imperative handle over the packed layout, handed to the host via `on_band`: a thin wrapper over
/// the thread-local `RwSignal<PackedState>` so the host can script tiles, save/load, and read the
/// live band from outside the component. Every method is a `with`/`update` of the one cell.
#[derive(Clone, Copy)]
pub struct PackedApi {
	state: RwSignal<PackedState, LocalStorage>,
	panels: RwSignal<Vec<DockPanel>>,
}
impl PackedApi {
	//#[codestyle::skip(swappable-args)]
	/// `group`'s panels must already be in `panels`: their declared mins floor the tile. `at` is its left
	/// edge's column, `None` to let it pack.
	pub fn place(&self, group: Group, at: Option<u32>, w: u32, h: u32) {
		let mins = self.panels.with_untracked(|ps| mins(ps));
		self.state.update(|s| {
			s.set_panels(mins);
			s.place(group, at, w, h)
		});
	}

	//#[codestyle::skip(swappable-args)]
	/// Open `group` floating above the grid at a wanted `w×h`: centered in the view, on top, focused.
	/// Its panels must already be in `panels`.
	pub fn float(&self, group: Group, w: u32, h: u32) {
		let mins = self.panels.with_untracked(|ps| mins(ps));
		self.state.update(|s| {
			s.set_panels(mins);
			s.float(group, w, h)
		});
	}

	/// Float tile `group` out where it shows, or dock a float where it shows.
	pub fn toggle_float(&self, group: GroupId) {
		self.state.update(|s| s.toggle_float(group));
	}

	pub fn add_tab(&self, group: GroupId, panel: PanelId) {
		let mins = self.panels.with_untracked(|ps| mins(ps));
		self.state.update(|s| {
			s.set_panels(mins);
			s.add_tab(group, panel)
		});
	}

	//#[codestyle::skip(swappable-args)]
	/// A native drag the host started carries `panel`: dropped on this dock it lands where it drops, a
	/// `w×h` tile or a tab of the strip it drops on; a panel already hosted moves there. Call it from
	/// the drag source's `dragstart`. `panel` must already be in `panels`.
	pub fn carry(&self, panel: PanelId, w: u32, h: u32) {
		let mins = self.panels.with_untracked(|ps| mins(ps));
		self.state.update(|s| {
			s.set_panels(mins);
			s.carry(panel, w, h)
		});
	}

	/// Close `panel`'s tab, and its tile with its last one. In a locked dock too: the lock holds the user, not the host.
	pub fn close(&self, panel: &PanelId) {
		self.state.update(|s| s.close(panel));
	}

	/// Toggle `group` filling the dock.
	pub fn maximize(&self, group: GroupId) {
		self.state.update(|s| s.maximize(group));
	}

	//#[codestyle::skip(swappable-args)]
	pub fn resize(&self, idx: usize, new_w: u32, new_h: u32) {
		self.state.update(|s| s.resize(idx, new_w, new_h));
	}

	pub fn mint_group_id(&self) -> GroupId {
		self.state.try_update(|s| s.mint_group_id()).expect("state signal alive")
	}

	pub fn cols(&self) -> u32 {
		self.state.with(|s| s.cols())
	}

	/// Whole rows the container shows.
	pub fn rows(&self) -> u32 {
		self.state.with(|s| s.rows())
	}

	/// The band the layout is stored under.
	pub fn band(&self) -> Band {
		self.state.with(|s| s.band())
	}

	/// Whether `on_band`'s invocation follows a restore from the seed cache. Only meaningful inside
	/// `on_band` — a fresh band arrives with an empty grid, and anything the host places fills it.
	pub fn restored(&self) -> bool {
		self.state.with(|s| !(s.grid().cells.is_empty() && s.grid().floats.is_empty()))
	}

	pub fn reset(&self) {
		self.state.update(|s| s.reset());
	}

	/// Every panel id the live layout hosts, in cell/tab order — for a host rebuilding its panel list.
	pub fn tab_ids(&self) -> Vec<PanelId> {
		self.state.with(|s| {
			let g = s.grid();
			g.cells
				.iter()
				.map(|c| &c.group)
				.chain(g.floats.iter().map(|f| &f.group))
				.flat_map(|g| g.tabs.iter().cloned())
				.collect()
		})
	}

	pub fn save(&self) -> String {
		self.state.with(|s| s.save())
	}

	/// Every panel the payload hosts must already be in `panels`.
	pub fn load(&self, json: &str) -> Result<(), LoadError> {
		let mins = self.panels.with_untracked(|ps| mins(ps));
		self.state
			.try_update(|s| {
				s.set_panels(mins);
				s.load(json)
			})
			.expect("state signal alive")
	}

	/// Say `text` in the dock's toast: a [`Config::on_publish`] host reporting how its publish went.
	pub fn notify(&self, text: String) {
		self.state.update(|s| s.notify(text));
	}

	/// The leaf bound under `id` (`"cache"`, `"undo"`, …), as its keys run it: a host's own button. Panics on an unbound id.
	pub fn run(&self, id: &str) {
		self.state.update(|s| {
			s.run_bound(id);
		});
	}
}

/// Root of the packed layout. Owns the thread-local `RwSignal<PackedState>`, installs the window
/// keydown/blur listeners, measures its own box, and stacks the tile skeleton over the content
/// overlay.
///
/// - `panels` is a signal so windows spawned at runtime appear in the overlay.
/// - `on_band`: invoked with the [`PackedApi`] once per [`Band`] entry — after the first measure and
///   again on every band crossing — *after* the framework has resolved that band's seed cache.
///   [`PackedApi::restored`] says whether it found one; if not, the grid is empty and the host is
///   expected to place its tiles (or load its own default) against the now-real step size.
/// - `on_add`: the header's `+` asks the host to open a tab in that tile; without it there is no `+`.
///   The rest of a header is the framework's: tabs with their `×`, float/dock, `?` and close; the
///   [`LockScope`](crate::LockScope) it sits in hides what would close, move or add one.
#[component]
pub fn PackedArea(
	panels: RwSignal<Vec<DockPanel>>,
	#[prop(optional)] config: Option<Config>,
	#[prop(optional)] on_band: Option<Arc<dyn Fn(PackedApi) + Send + Sync>>,
	#[prop(optional)] on_add: Option<Arc<dyn Fn(GroupId) + Send + Sync>>,
) -> impl IntoView {
	let cfg = config.unwrap_or_default();
	let scroll_x = cfg.scroll_x;
	#[cfg(target_arch = "wasm32")]
	let own_keys = matches!(cfg.keys, Keys::Own);
	let state = RwSignal::new_local(PackedState::new(cfg));
	let api = PackedApi { state, panels };
	let root = NodeRef::<leptos::html::Div>::new();

	// Observing the root rather than the window: a host can resize the container on its own (a
	// sidebar docking, a split pane), and any resize may cross a band, so it runs the latch too.
	#[cfg(target_arch = "wasm32")]
	{
		use wasm_bindgen::{JsCast, closure::Closure};
		let on_resize = Closure::<dyn Fn()>::new({
			let on_band = on_band.clone();
			move || {
				if let Some(el) = root.get_untracked() {
					measure(el.into(), state, api, on_band.as_ref());
				}
			}
		});
		let observer = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()).expect("ResizeObserver is baseline in every browser");
		// Capture phase, so of nested docks the innermost claims last, and a tile's own `stopPropagation` can't skip it.
		let press = std::rc::Rc::new(Closure::<dyn Fn()>::new(move || state.with_untracked(|s| s.claim_keys())));
		// Capture phase, so of nested docks the innermost's tile is the one hovered last.
		let over = std::rc::Rc::new(Closure::<dyn Fn(web_sys::Event)>::new(move |e: web_sys::Event| {
			if let Some(tile) = tilers_core::tile_at(&e) {
				let maximize = move || {
					state.update(|s| {
						s.claim_keys();
						s.focus(tile);
						s.maximize(tile);
					})
				};
				state.with_untracked(|s| s.hover(Some((tile, std::rc::Rc::new(maximize)))));
			}
		}));
		let out = std::rc::Rc::new(Closure::<dyn Fn()>::new(move || state.with_untracked(|s| s.hover(None))));
		root.on_load({
			let (over, out) = (over.clone(), out.clone());
			let observer = observer.clone();
			let on_band = on_band.clone();
			let press = press.clone();
			move |el| {
				el.add_event_listener_with_callback_and_bool("pointerdown", (*press).as_ref().unchecked_ref(), true)
					.expect("add pointerdown listener");
				el.add_event_listener_with_callback_and_bool("pointerover", (*over).as_ref().unchecked_ref(), true)
					.expect("add pointerover listener");
				el.add_event_listener_with_callback("pointerleave", (*out).as_ref().unchecked_ref())
					.expect("add pointerleave listener");
				state.update(|s| s.set_root(el.clone().into()));
				if !own_keys {
					state.with_untracked(|s| {
						s.join_page(
							move |cmd| {
								state.update(|s| {
									s.command(cmd);
								})
							},
							move || {
								state.update(|s| {
									s.escape();
								})
							},
						)
					});
				}
				observer.observe(&el);
				measure(el.into(), state, api, on_band.as_ref())
			}
		});
		let held = send_wrapper::SendWrapper::new((observer, on_resize, press, over, out));
		on_cleanup(move || held.take().0.disconnect());
	}
	#[cfg(not(target_arch = "wasm32"))]
	let _ = (api, &on_band); // nothing measures without a DOM

	// A panel's declared min is host intent the state re-derives floors from.
	Effect::new(move |_| {
		let mins = panels.with(|ps| mins(ps));
		state.update(|s| s.set_panels(mins));
	});

	let scope = use_context::<Scope>();
	Effect::new({
		let scope = scope.clone();
		move |_| {
			let locked = scope.as_ref().is_some_and(Scope::locked);
			state.update(|s| s.set_locked(locked));
		}
	});
	if let Some(scope) = scope {
		let dock = DOCKS.fetch_add(1, Ordering::Relaxed);
		Effect::new({
			let scope = scope.clone();
			move |_| scope.floats(dock, state.with(|s| !s.grid().floats.is_empty()))
		});
		on_cleanup(move || scope.floats(dock, false));
	}

	// What the headers hold; each tile's least width follows it.
	#[cfg(target_arch = "wasm32")]
	{
		let held = Memo::new(move |_| {
			let titles = panel_titles(panels);
			state.with(|s| {
				s.frames(&titles)
					.into_iter()
					.map(|f| format!("{} {} {}", f.gid.0, f.locked, f.tabs.into_iter().map(|t| t.title).collect::<Vec<_>>().join("\n")))
					.collect::<Vec<_>>()
			})
		});
		Effect::new(move |_| {
			held.track();
			if let Some(el) = root.get_untracked() {
				let least = tilers_core::least_widths(&el);
				state.maybe_update(|s| s.set_headers(least));
			}
		});
	}

	// Undo history: snapshot a settled layout after each structural edit. The `wants_undo_snapshot`
	// read subscribes this effect; the guarded update doesn't re-fire it into a loop.
	Effect::new(move |_| {
		if state.with(|s| s.wants_undo_snapshot()) {
			state.update(|s| s.capture_undo());
		}
	});

	// App-level keybinds on `window`, in the capture phase: a descendant (Google Maps, Plotly, …) that
	// `stopPropagation`s a keydown would otherwise silence them. `window_event_listener` is bubble-only.
	#[cfg(target_arch = "wasm32")]
	{
		use wasm_bindgen::{JsCast, closure::Closure};
		let keydown = Closure::<dyn Fn(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
			// Every keystroke typed into any page input lands here; only a change may re-render.
			let out = state
				.try_maybe_update(|s| {
					let o = s.on_key((&e).into());
					(o.changed, o)
				})
				.expect("listener removed with the state's owner");
			if out.prevent_default {
				e.prevent_default();
			}
		});
		let blur = Closure::<dyn Fn()>::new(move || state.update(|s| s.cancel_chord()));
		// A carry's drag ended: dropped here, `drop` came first and released it; anywhere else, it lands nowhere.
		let dragend = Closure::<dyn Fn()>::new(move || {
			if state.with_untracked(|s| s.carrying()) {
				state.update(|s| s.drag_cancel());
			}
		});
		let window = web_sys::window().expect("a browser window");
		window
			.add_event_listener_with_callback("dragend", dragend.as_ref().unchecked_ref())
			.expect("add dragend listener");
		if own_keys {
			window
				.add_event_listener_with_callback_and_bool("keydown", keydown.as_ref().unchecked_ref(), true)
				.expect("add keydown listener");
			window.add_event_listener_with_callback("blur", blur.as_ref().unchecked_ref()).expect("add blur listener");
		} else {
			Effect::new(move |_| state.with(|s| s.page_escapes()));
		}
		let held = send_wrapper::SendWrapper::new((keydown, blur, dragend));
		on_cleanup(move || {
			let (keydown, blur, dragend) = held.take();
			let window = web_sys::window().expect("a browser window");
			window
				.remove_event_listener_with_callback("dragend", dragend.as_ref().unchecked_ref())
				.expect("remove dragend listener");
			if own_keys {
				window
					.remove_event_listener_with_callback_and_bool("keydown", keydown.as_ref().unchecked_ref(), true)
					.expect("remove keydown listener");
				window.remove_event_listener_with_callback("blur", blur.as_ref().unchecked_ref()).expect("remove blur listener");
			}
		});
	}

	// A frame loop for as long as a drag is live, so a pointer held at an edge keeps scrolling.
	#[cfg(target_arch = "wasm32")]
	{
		use std::{cell::RefCell, rc::Rc};

		use wasm_bindgen::{JsCast, closure::Closure};
		let tick: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::default();
		let pending: Rc<RefCell<Option<i32>>> = Rc::default();
		let request = {
			let tick = tick.clone();
			move || {
				let t = tick.borrow();
				let f = t.as_ref().expect("dropped only at cleanup, which cancels the pending frame first");
				web_sys::window()
					.expect("a browser window")
					.request_animation_frame(f.as_ref().unchecked_ref())
					.expect("requestAnimationFrame never throws")
			}
		};
		*tick.borrow_mut() = Some(Closure::new({
			let (pending, request) = (pending.clone(), request.clone());
			move || {
				// An idle frame changes nothing, so it must not re-render.
				let live = state.try_maybe_update(|s| (s.autoscroll(), s.dragging())).expect("loop cancelled with the state's owner");
				*pending.borrow_mut() = live.then(&request);
			}
		}));
		Effect::new({
			let pending = pending.clone();
			move |_| {
				if state.with(|s| s.dragging()) && pending.borrow().is_none() {
					*pending.borrow_mut() = Some(request());
				}
			}
		});
		let held = send_wrapper::SendWrapper::new((tick, pending));
		on_cleanup(move || {
			let (tick, pending) = held.take();
			if let Some(id) = pending.take() {
				web_sys::window()
					.expect("a browser window")
					.cancel_animation_frame(id)
					.expect("cancelAnimationFrame never throws");
			}
			tick.take(); // the closure holds `request`, which holds the closure
		});
	}

	let slots = Memo::new(move |_| state.with(|s| s.content_slots()));

	view! {
		<style>{CSS}</style>
		<div
			class=if scroll_x { "tl-packed tl-scroll-x" } else { "tl-packed" }
			node_ref=root
			style=move || state.with(|s| s.root_style())
			on:scroll=move |_| {
				let root = root.get_untracked().expect("a scroll comes from the mounted root");
				let at = (root.scroll_left() as f64, root.scroll_top() as f64);
				state.update(|s| s.set_scroll(at));
			}
			on:dragover=move |e: web_sys::DragEvent| {
				if state.with_untracked(|s| s.carrying()) {
					e.prevent_default();
					state.update(|s| s.drag_move((e.client_x() as f64, e.client_y() as f64)));
				}
			}
			on:drop=move |e: web_sys::DragEvent| {
				if state.with_untracked(|s| s.carrying()) {
					e.prevent_default();
					state.update(|s| s.drag_release());
				}
			}
			on:dragleave=move |e: web_sys::DragEvent| {
				use wasm_bindgen::JsCast;
				if state.with_untracked(|s| s.carrying()) {
					let into = e.related_target().and_then(|t| t.dyn_into::<web_sys::Node>().ok());
					let root = root.get_untracked().expect("a drag reaches the mounted root");
					if !into.is_some_and(|n| root.contains(Some(&n))) {
						state.update(|s| s.carry_out());
					}
				}
			}
		>
			// Tile skeleton — coarse re-render on any state change (no user content lives here).
			{
				let on_add = on_add.clone();
				move || {
					let titles = panel_titles(panels);
					state
						.with(|s| s.frames(&titles))
						.into_iter()
						.filter(|f| !f.floating)
						.map(|f| render_frame(f, state, on_add.clone()))
						.collect_view()
				}
			}

			// Content overlay — keyed so a panel's node survives; position is a fine-grained reactive style.
			<div class="tl-overlay">
				<For
					each=move || panels.get()
					key=|p| p.id.0.clone()
					children=move |panel| {
						let pid = panel.id.clone();
						let pid_click = panel.id.clone();
						let pid_over = panel.id.clone();
						let pid_mount = panel.id.clone();
						let content = panel.content.clone();
						let keep = panel.hidden == Hidden::Keep;
						let mounted = Memo::new(move |_| {
							keep || slots.with(|m| m.get(&pid_mount).is_some_and(|sl| sl.shown))
						});
						view! {
							<div
								class="tl-render-overlay"
								data-panel=panel.id.0.clone()
								data-tile=move || slots.with(|m| m.get(&pid_over).map(|sl| sl.group.0.to_string()))
								style=move || {
									slots
										.with(|m| {
											m
												.get(&pid)
												.map(|sl| sl.style.clone())
												.unwrap_or_else(|| "display:none;".to_string())
										})
								}
								on:pointerdown=move |_| {
									if let Some(g) = slots.with_untracked(|m| m.get(&pid_click).map(|sl| sl.group)) {
										state.update(|s| s.focus(g));
									}
								}
							>
								{move || mounted.get().then(|| content())}
							</div>
						}
					}
				/>
			</div>

			// The floats' frames, over their content.
			<div class="tl-floats">
				{move || {
					let titles = panel_titles(panels);
					state
						.with(|s| s.frames(&titles))
						.into_iter()
						.filter(|f| f.floating)
						.map(|f| render_frame(f, state, on_add.clone()))
						.collect_view()
				}}
			</div>

			// Inspect popups.
			{move || {
				state
					.with(|s| s.inspect())
					.into_iter()
					.map(|(style, label)| {
						view! {
							<div class="tl-inspect" style=style>
								<span>{label}</span>
							</div>
						}
					})
					.collect_view()
			}}

			// Drag capture surface: owns pointermove/up for the whole gesture so moves over tiles don't leak.
			// A carry's pointer is the browser's: the surface would only take its drop away from the tiles.
			{move || {
				state
					.with(|s| s.dragging() && !s.carrying())
					.then(|| {
						view! {
							<div
								style="position:fixed; inset:0; z-index:1000; cursor:grabbing;"
								on:pointermove=move |e: web_sys::PointerEvent| {
									state.update(|s| { s.drag_move((e.client_x() as f64, e.client_y() as f64)) });
								}
								on:pointerup=move |_| state.update(|s| s.drag_release())
								on:pointercancel=move |_| state.update(|s| s.drag_cancel())
							></div>
						}
					})
			}}

			// Cursor-only scrim while resizing.
			{move || {
				state
					.with(|s| s.resizing())
					.map(|grip| {
						let style = format!("position:fixed; inset:0; z-index:1000; cursor:{};", grip.cursor());
						view! { <div style=style></div> }
					})
			}}

			// Floating drag ghost.
			{move || {
				let titles = panel_titles(panels);
				state
					.with(|s| s.ghost(&titles))
					.map(|g| {
						view! {
							<div
								class="tl-ghost"
								style=format!(
									"left:{}px; top:{}px; width:{}px; height:{}px;",
									g.left,
									g.top,
									g.w,
									g.h,
								)
							>
								<div class="tl-header">
									{g
										.tabs
										.into_iter()
										.map(|t| {
											view! {
												<div class=if t.active {
													"tl-tab tl-active"
												} else {
													"tl-tab"
												}>{t.title}</div>
											}
										})
										.collect_view()}
								</div>
							</div>
						}
					})
			}}

			// A memo, so only a new notice re-renders (and so remounts) it.
			{
				let notice = Memo::new(move |_| state.with(|s| s.notice()));
				move || notice.get().map(|n| view! { <div class="tl-notice">{n.text}</div> })
			}

			// Which-key popup for a pending chord. `.tl-hint` delays its own reveal in CSS.
			{move || {
				state
					.with(|s| s.hint())
					.map(|h| {
						view! {
							<div class="tl-hint">
								<div class="tl-hint-prefix">{h.prefix}</div>
								{h
									.rows
									.into_iter()
									.map(|r| {
										view! {
											<div class="tl-hint-row">
												<span class="tl-help-key">{r.chord}</span>
												<span>{r.label}{r.scope.then_some(" …")}</span>
											</div>
										}
									})
									.collect_view()}
							</div>
						}
					})
			}}

			// The full keymap.
			{move || {
				let titles = panel_titles(panels);
				state
					.with(|s| s.help(&titles))
					.map(|help| {
						view! {
							<div class="tl-help-scrim" on:click=move |_| state.update(|s| s.close_help())>
								<div class="tl-help">
									<div class="tl-help-title">"Keybinds"</div>
									{help.pane.map(|p| view! { <div class="tl-help-pane">{p}</div> })}
									{help
										.rows
										.into_iter()
										.map(|tilers_core::keys::HelpRow { sequence: chord, label, .. }| {
											view! {
												<div class="tl-help-row">
													<span class="tl-help-label">{label}</span>
													<span class="tl-help-key">{chord}</span>
												</div>
											}
										})
										.collect_view()}
									<div class="tl-help-foot">"click anywhere to close"</div>
								</div>
							</div>
						}
					})
			}}
		</div>
	}
}

/// Names each dock to the lock scopes around it.
static DOCKS: AtomicU64 = AtomicU64::new(0);

fn mins(panels: &[DockPanel]) -> HashMap<PanelId, MinSize> {
	panels.iter().map(|p| (p.id.clone(), p.min)).collect()
}

/// Panel id → tab label, read from the panels signal (tracks it).
fn panel_titles(panels: RwSignal<Vec<DockPanel>>) -> HashMap<PanelId, String> {
	panels.with(|ps| ps.iter().map(|p| (p.id.clone(), p.title.clone())).collect())
}

/// One tile or float of the skeleton. A shadow frame is a bare grey placeholder; a full frame renders
/// its header (move-handle, tabs with their close, the framework's buttons), a body spacer, and the
/// resize grips — each wired to a core reducer method.
fn render_frame(frame: tilers_core::Frame, state: RwSignal<PackedState, LocalStorage>, on_add: Option<Arc<dyn Fn(GroupId) + Send + Sync>>) -> AnyView {
	if frame.shadow {
		return view! { <div class="tl-tile tl-shadow" style=frame.style></div> }.into_any();
	}
	let gid = frame.gid;
	let header_class = if frame.tab_drop { "tl-header tl-tab-drop" } else { "tl-header" };
	let tile_class = [Some("tl-tile"), frame.floating.then_some("tl-float"), frame.locked.then_some("tl-locked")]
		.into_iter()
		.flatten()
		.collect::<Vec<_>>()
		.join(" ");
	let (floating, locked) = (frame.floating, frame.locked);
	let tabs = frame
		.tabs
		.into_iter()
		.map(move |tab| {
			let id = tab.id.clone();
			let entered = tab.id.clone();
			let closed = tab.id.clone();
			let (head, tail) = tab.title.split_at(tab.title.find(' ').unwrap_or(tab.title.len()));
			let (head, tail) = (head.to_string(), tail.to_string());
			view! {
				<div
					data-panel=tab.id.0.clone()
					class=if tab.active { "tl-tab tl-active" } else { "tl-tab" }
					on:pointerdown=move |e: web_sys::PointerEvent| {
						if e.button() != 0 {
							return;
						}
						e.stop_propagation();
						state
							.update(|s| {
								s.press_tab(
									id.clone(),
									gid,
									(e.client_x() as f64, e.client_y() as f64),
									(e.offset_x() as f64, e.offset_y() as f64),
								)
							});
					}
					on:dragenter=move |_| state.update(|s| s.drag_enter_tab(gid, &entered))
				>
					<span class="tl-title">
						<span class="tl-title-head">{head}</span>
						{tail}
					</span>
					{(!locked)
						.then(|| {
							view! {
								<button
									class="tl-tab-close"
									title="Close tab"
									on:pointerdown=move |e: web_sys::PointerEvent| e.stop_propagation()
									on:click=move |_| state.update(|s| s.close(&closed))
								>
									"×"
								</button>
							}
						})}
				</div>
			}
		})
		.collect_view();
	view! {
		<div class=tile_class style=frame.style data-tile=gid.0.to_string()>
			<div class="tl-group">
				<div
					class=header_class
					data-dvg=gid.0
					on:pointerdown=move |e: web_sys::PointerEvent| {
						if e.button() != 0 {
							return;
						}
						e.stop_propagation();
						state
							.update(|s| {
								s.press_tile(
									gid,
									(e.client_x() as f64, e.client_y() as f64),
									(e.offset_x() as f64, e.offset_y() as f64),
								)
							});
					}
				>
					{tabs}
					<div
						class="tl-actions"
						on:pointerdown=move |e: web_sys::PointerEvent| e.stop_propagation()
					>
						// right to left: the first folds last
						<div class="tl-fold">
							<button
								class="tl-action"
								title="Keybinds"
								on:click=move |_| state.update(|s| s.open_help(gid))
							>
								"?"
							</button>
							{(!locked)
								.then(|| {
									view! {
										<button
											class="tl-action"
											title=if floating { "Dock" } else { "Float" }
											on:click=move |_| state.update(|s| s.toggle_float(gid))
										>
											{if floating { "⊟" } else { "⧉" }}
										</button>
									}
								})}
							{on_add
								.filter(|_| !locked)
								.map(|add| {
									view! {
										<button class="tl-action" title="Add a tab" on:click=move |_| add(gid)>
											"+"
										</button>
									}
								})}
						</div>
						{(!locked)
							.then(|| {
								view! {
									<button
										class="tl-action"
										title="Close"
										on:click=move |_| state.update(|s| s.close_tile(gid))
									>
										"✕"
									</button>
								}
							})}
					</div>
				</div>
				<div class="tl-content-slot"></div>
			</div>
			{frame
				.grips
				.into_iter()
				.map(|(grip, style)| {
					view! {
						<div
							class=grip.class()
							style=style
							on:pointerdown=move |e: web_sys::PointerEvent| {
								if e.button() != 0 {
									return;
								}
								e.stop_propagation();
								capture_pointer(&e);
								state
									.update(|s| s.resize_start(gid, grip, e.client_x() as f64, e.client_y() as f64));
							}
							on:pointermove=move |e: web_sys::PointerEvent| {
								state.update(|s| s.resize_move((e.client_x() as f64, e.client_y() as f64)));
							}
							on:pointerup=move |_| state.update(|s| s.resize_end())
							on:pointercancel=move |_| state.update(|s| s.resize_end())
						></div>
					}
				})
				.collect::<Vec<_>>()}
		</div>
	}
	.into_any()
}

/// Hand the root's origin + content box to the core measure, then resolve the band: the latch has
/// already restored-or-reset the grid by the time `on_band` runs, so the host only fills in what it
/// left behind — and only then lists every panel a restored layout hosts, so its floors land after.
#[cfg(target_arch = "wasm32")]
fn measure(el: web_sys::Element, state: RwSignal<PackedState, LocalStorage>, api: PackedApi, on_band: Option<&Arc<dyn Fn(PackedApi) + Send + Sync>>) {
	let rect = el.get_bounding_client_rect();
	let framed = tilers_core::framed(&el);
	state.update(|s| s.set_measure((rect.x(), rect.y()), (el.client_width() as f64, el.client_height() as f64), framed));
	if state.try_update(|s| s.take_band()).expect("state signal alive").is_some() {
		if let Some(cb) = on_band {
			cb(api);
		}
		let mins = api.panels.with_untracked(|ps| mins(ps));
		state.update(|s| s.set_panels(mins));
	}
}

/// `setPointerCapture` on the resize grip so its pointermove keeps firing past the viewport edge.
fn capture_pointer(e: &web_sys::PointerEvent) {
	use wasm_bindgen::JsCast;
	if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
		// A live element with an active pointer — a failed capture just means a non-captured resize.
		let _ = el.set_pointer_capture(e.pointer_id());
	}
}
