//! The lock scope: one switch for every dock inside an area.

use std::{collections::HashSet, rc::Rc};

use dioxus::prelude::*;
use tilers_core::CSS;

/// The area a lock governs: every [`PackedArea`](crate::PackedArea) inside it, nested docks included, is
/// locked while `locked` or an outer scope's is. A locked dock's user can't change which tiles exist, or
/// where or how large they are; maximizing stays open, and the host's calls still act. A float open in a
/// dock lifts its lock, and keeps the switch from locking.
#[component]
pub fn LockScope(locked: Signal<bool>, children: Element) -> Element {
	let floating = use_signal(HashSet::new);
	use_hook(|| {
		let outer = try_consume_context::<Scope>().map(Rc::new);
		provide_context(Scope { own: locked, floating, outer })
	});
	children
}

/// The switch of the [`LockScope`] it sits in, disabled while an outer scope locks, or while unlocked with a
/// float open inside. Panics outside one.
#[component]
pub fn LockToggle() -> Element {
	let mut scope = use_hook(|| try_consume_context::<Scope>().expect("a LockToggle sits in the LockScope it flips"));
	let (locked, held, floats) = (scope.locked(), scope.held(), !scope.floating.read().is_empty());
	let title = match (held, locked, floats) {
		(true, ..) => "Locked by the area around it",
		(false, true, _) => "Unlock the layout",
		(false, false, true) => "Dock the floats to lock the layout",
		(false, false, false) => "Lock the layout",
	};
	rsx! {
		style { dangerous_inner_html: CSS }
		button {
			r#type: "button",
			class: "tl-action tl-lock",
			title,
			"aria-label": title,
			"aria-pressed": if locked { "true" } else { "false" },
			disabled: held || (!locked && floats),
			onclick: move |_| scope.own.toggle(),
		}
	}
}

/// The nearest [`LockScope`], as context.
#[derive(Clone)]
pub(crate) struct Scope {
	own: Signal<bool>,
	/// The docks inside, nested scopes' too, with a float open.
	floating: Signal<HashSet<u64>>,
	outer: Option<Rc<Scope>>,
}
impl Scope {
	pub(crate) fn floats(&self, dock: u64, open: bool) {
		let mut floating = self.floating;
		if floating.peek().contains(&dock) != open {
			if open {
				floating.write().insert(dock);
			} else {
				floating.write().remove(&dock);
			}
		}
		if let Some(o) = &self.outer {
			o.floats(dock, open);
		}
	}

	pub(crate) fn locked(&self) -> bool {
		(self.own)() || self.held()
	}

	fn held(&self) -> bool {
		self.outer.as_ref().is_some_and(|o| o.locked())
	}
}
