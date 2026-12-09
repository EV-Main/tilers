//! tilers' commands over [`ev_lib::keymap`]: the default keymap is a root of undo/redo chords and one
//! leader scope. See the footprint invariant in `docs/ARCHITECTURE.md`.

use std::rc::Rc;

pub use ev_lib::keymap::{Binding, Chord, HelpRow, Hint, HintRow, KeyInput, Node, Trigger};

use crate::state::PackedState;

/// A host-registered command: arbitrary code over the live layout. `Rc` (not `Box`) so
/// [`Config`](crate::Config) stays `Clone` for a binding that hands it around by prop.
pub type Action = Rc<dyn Fn(&mut PackedState)>;

pub type Keymap = ev_lib::keymap::Keymap<Command>;

/// What a dock binds into a host's keymap ([`Keys::Host`](crate::Keys::Host)): a command's label, and running it on the dock.
#[derive(Clone)]
pub struct Leaf {
	pub label: String,
	pub run: Rc<dyn Fn()>,
}

#[derive(Clone)]
#[non_exhaustive]
pub enum Command {
	Builtin(Builtin),
	Custom { label: &'static str, run: Action },
}

/// Closures have no identity, so a custom command is equal by its label.
impl PartialEq for Command {
	fn eq(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Builtin(a), Self::Builtin(b)) => a == b,
			(Self::Custom { label: a, .. }, Self::Custom { label: b, .. }) => a == b,
			_ => false,
		}
	}
}

impl std::fmt::Display for Command {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Builtin(b) => b.label(),
			Self::Custom { label, .. } => label,
		})
	}
}

/// Close, float and inspect act on the focused pane; close takes all its tabs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Builtin {
	Undo,
	Redo,
	Close,
	/// Toggle the pane under the pointer filling its dock, of nested docks the innermost; the focused one when it is over none.
	Maximize,
	/// Float the pane above the grid, or dock it where it floats.
	Float,
	Inspect,
	Help,
	/// Save this band's layout to [`Config::store`](crate::Config::store), which unbinds it when `None`.
	Cache,
	/// [`Cache`](Self::Cache) when it is bound, then hand this band's layout to
	/// [`Config::on_publish`](crate::Config::on_publish), which unbinds it when `None`.
	Publish,
}

impl Builtin {
	fn label(self) -> &'static str {
		match self {
			Self::Undo => "Undo",
			Self::Redo => "Redo",
			Self::Close => "Close pane",
			Self::Float => "Float / dock pane",
			Self::Maximize => "Maximize pane",
			Self::Inspect => "Inspect pane",
			Self::Help => "Keybinds",
			Self::Cache => "Save layout",
			Self::Publish => "Save and publish layout",
		}
	}
}

/// What a binding must do after a keydown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyOutcome {
	/// We acted on the key.
	pub prevent_default: bool,
	/// Anything a binding renders may differ; when `false`, the state is untouched.
	pub changed: bool,
}

/// The `?` modal: every bound leaf, and the pane it targets.
#[derive(Clone, Debug, PartialEq)]
pub struct Help {
	pub pane: Option<String>,
	pub rows: Vec<HelpRow>,
}

pub(crate) fn default_keymap() -> Keymap {
	let run = |on: Trigger, id: &str, b: Builtin| Binding {
		on,
		node: Node::Run {
			id: id.to_owned(),
			command: Command::Builtin(b),
		},
	};
	let key = |key: &'static str| Trigger::from(Chord { key, .. });
	let cmd = |key: &'static str| Trigger {
		other: Chord { key, ctrl: true, .. },
		mac: Chord { key, meta: true, .. },
	};
	Keymap {
		root: vec![
			Binding {
				on: Trigger {
					other: Chord { key: "z", alt: true, .. },
					mac: Chord { key: "t", ctrl: true, .. },
				},
				node: Node::Scope {
					label: "leader".to_owned(),
					children: vec![
						run(key("u"), "undo", Builtin::Undo),
						run(key("U"), "redo", Builtin::Redo),
						run(key("f"), "maximize", Builtin::Maximize),
						run(key("z"), "float", Builtin::Float),
						run(key("Backspace"), "close", Builtin::Close),
						run(key("d"), "inspect", Builtin::Inspect),
						run(key("s"), "cache", Builtin::Cache),
						run(key("S"), "publish", Builtin::Publish),
						run(key("?"), "help", Builtin::Help),
					],
				},
			},
			run(cmd("z"), "undo-chord", Builtin::Undo),
			run(Chord { key: "y", ctrl: true, .. }.into(), "redo-chord", Builtin::Redo),
			run(cmd("Z"), "redo-shift-chord", Builtin::Redo),
		],
	}
}
