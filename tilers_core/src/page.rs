//! [`Keys::Page`](crate::Keys::Page) / [`Keys::Host`](crate::Keys::Host): of the docks on the page, the one
//! answering the keys has its keymap in the page's, and Esc while it has something to close; the rest have none of it.

use std::{any::Any, cell::RefCell, collections::BTreeMap, rc::Rc};

use crate::keys::{Binding, Leaf, Node};

/// Binds one binding into the page's keymap, until the guard it returns drops.
pub(crate) type Bind = Rc<dyn Fn(Binding<Leaf>) -> Box<dyn Any>>;

pub(crate) struct Dock {
	/// Its root sits inside another dock: with no dock pressed yet, an outer one answers.
	pub nested: bool,
	pub keymap: Vec<Binding<Leaf>>,
	pub escape: Binding<Leaf>,
	pub escapes: bool,
	pub bind: Bind,
}

struct Bound {
	dock: u64,
	keymap: Vec<Box<dyn Any>>,
	escape: Option<Box<dyn Any>>,
}

/// [`Keys::Page`](crate::Keys::Page)'s: the Rust page's own keymap.
pub(crate) fn ev_lib_page() -> Bind {
	fn leaf(b: Binding<Leaf>) -> Binding<ev_lib::keymap::page::Leaf> {
		let node = match b.node {
			Node::Run { id, command: Leaf { label, run } } => Node::Run {
				id,
				command: ev_lib::keymap::page::Leaf::new(label, move || run()),
			},
			Node::Scope { label, children } => Node::Scope {
				label,
				children: children.into_iter().map(leaf).collect(),
			},
			Node::Also { id } => Node::Also { id },
		};
		Binding { on: b.on, node }
	}
	Rc::new(|b| Box::new(ev_lib::keymap::page::bind(leaf(b), ev_lib::keymap::page::Where::Root)))
}

thread_local! {
	static DOCKS: RefCell<BTreeMap<u64, Dock>> = const { RefCell::new(BTreeMap::new()) };
	static BOUND: RefCell<Option<Bound>> = const { RefCell::new(None) };
}

pub(crate) fn join(id: u64, dock: Dock, owner: Option<u64>) {
	DOCKS.with_borrow_mut(|d| assert!(d.insert(id, dock).is_none(), "a dock joins the page's keymap once"));
	settle(owner);
}

pub(crate) fn leave(id: u64, owner: Option<u64>) {
	if DOCKS.with_borrow_mut(|d| d.remove(&id)).is_some() {
		settle(owner);
	}
}

pub(crate) fn escapes(id: u64, on: bool, owner: Option<u64>) {
	let changed = DOCKS.with_borrow_mut(|d| match d.get_mut(&id) {
		Some(dock) if dock.escapes != on => {
			dock.escapes = on;
			true
		}
		_ => false,
	});
	if changed {
		settle(owner);
	}
}

/// Brought to who answers now: `owner`, the dock a pointer last pressed in, if it is one of these; else
/// with none pressed, the first outer one.
pub(crate) fn settle(owner: Option<u64>) {
	let want = DOCKS.with_borrow(|d| {
		let answering = match owner {
			Some(o) => d.contains_key(&o).then_some(o), // another dock hears its keys itself
			None => d.iter().find(|(_, dock)| !dock.nested).map(|(id, _)| *id),
		};
		answering.map(|id| (id, d[&id].escapes))
	});
	// Bound and dropped out of both borrows: the page's hint watcher may run.
	let held = BOUND.with_borrow_mut(Option::take);
	let next = match (held, want) {
		(Some(mut b), Some((dock, escapes))) if b.dock == dock => {
			match (b.escape.is_some(), escapes) {
				(false, true) => {
					let (bind, escape) = DOCKS.with_borrow(|d| (d[&dock].bind.clone(), d[&dock].escape.clone()));
					b.escape = Some(bind(escape));
				}
				(true, false) => b.escape = None,
				_ => {}
			}
			Some(b)
		}
		(held, want) => {
			if let Some(Bound { keymap, escape, .. }) = held {
				drop((keymap, escape)); // before the next dock's are bound: the same chords would collide
			}
			want.map(|(dock, escapes)| {
				let (keymap, escape, bind) = DOCKS.with_borrow(|d| (d[&dock].keymap.clone(), d[&dock].escape.clone(), d[&dock].bind.clone()));
				Bound {
					dock,
					keymap: keymap.into_iter().map(|b| bind(b)).collect(),
					escape: escapes.then(|| bind(escape)),
				}
			})
		}
	};
	BOUND.with_borrow_mut(|b| *b = next);
}
