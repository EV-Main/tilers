//! [`Keys::Page`](crate::Keys::Page): of the docks on the page, the one answering the keys has its keymap in
//! the page's, and Esc while it has something to close; the rest have none of it.

use std::{cell::RefCell, collections::BTreeMap};

use ev_lib::keymap::page::{Leaf, PageBinding, bind};

use crate::keys::Binding;

pub(crate) struct Dock {
	/// Its root sits inside another dock: with no dock pressed yet, an outer one answers.
	pub nested: bool,
	pub keymap: Vec<Binding<Leaf>>,
	pub escape: Binding<Leaf>,
	pub escapes: bool,
}

struct Bound {
	dock: u64,
	keymap: Vec<PageBinding>,
	escape: Option<PageBinding>,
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
				(false, true) => b.escape = Some(bind(DOCKS.with_borrow(|d| d[&dock].escape.clone()))),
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
				let (keymap, escape) = DOCKS.with_borrow(|d| (d[&dock].keymap.clone(), d[&dock].escape.clone()));
				Bound {
					dock,
					keymap: keymap.into_iter().map(bind).collect(),
					escape: escapes.then(|| bind(escape)),
				}
			})
		}
	};
	BOUND.with_borrow_mut(|b| *b = next);
}
