#![feature(default_field_values)]
//! `tilers_core` — the framework-agnostic engine behind the `tilers` packed-grid
//! tiling layout. No Dioxus, no Leptos: a pure data **model** ([`model`]), a gesture **reducer**
//! ([`state`]) over a plain [`PackedState`] struct, the built-in per-[`Band`] seed cache, and the
//! structural **[`CSS`]**. Both the Dioxus and Leptos bindings drive this same core.
//!
//! Tiles have a fixed starting size, snap to a step grid, never overlap, and fill the view down to
//! its bottom (InsilicoTerminal's look). Every field the old Signal-driven renderer split across ~14
//! reactive cells lives here as a plain field of [`PackedState`], so the whole gesture machine
//! (drag/resize/undo/fit) is unit-testable without a DOM — see `tests/integration`.

pub mod config;
pub mod keys;
pub mod model;
pub mod state;

mod css;
#[cfg(target_arch = "wasm32")]
mod page;
mod persist;
pub use config::{Band, Config, Keys, Store};
pub use css::CSS;
pub use model::{
	Group, GroupId, PanelId,
	packed::{Floating, MinSize, PackedGrid, Step},
};
pub use state::{ContentSlot, Frame, Ghost, Grip, Notice, PackedState};
#[cfg(target_arch = "wasm32")]
pub use state::{framed, least_widths, tile_at};

/// What a panel's content does while it isn't shown (an inactive tab, under a maximized tile, not in the layout).
/// Shown content is never remounted by a gesture either way.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hidden {
	/// Unmounted, and mounted afresh when shown: its state lives in the host.
	Unmount,
	/// Stays mounted under `display:none`, keeping inner state (a live map, scroll, focus).
	Keep,
}
