//! The consumer-facing content seam. Equivalent of `dockview-core/src/framwork.ts`
//! + the framework adapters (`docs/refs/dockview-react`, `dockview-vue`): the point
//! where an app injects its own widget for each panel id while the library owns layout.

use dioxus::prelude::*;
use tilers_core::{Hidden, MinSize, PanelId};

/// One widget the consumer hands to [`PackedArea`](crate::view::PackedArea). The `content`
/// `Element` is rendered in its panel's wrapper in a stable, id-keyed list inside the content-overlay
/// layer — never re-parented when the layout changes — so while shown its component instance (and any
/// inner JS state, e.g. a live map) is preserved. While hidden it is mounted only if `hidden` says [`Hidden::Keep`].
///
/// `label` is what its tab shows, `title` when `None`; the drag ghost and the help name it by `title`.
/// A press on a control in it (a button, a link, a field) is the control's, never the tab's. The tab's
/// close is the framework's, after the label. Short of room the tab narrows to the label's min-content, so
/// what must stay whole is unbreakable (`white-space: nowrap`) and the rest breaks anywhere (`word-break: break-all`); one line shows.
///
/// `content` is an eagerly-built `VNode`: what is costly belongs in its component, which runs only while mounted.
#[derive(Clone, PartialEq)]
pub struct DockPanel {
	pub id: PanelId,
	pub title: String,
	pub content: Element,
	/// What the content needs to stay legible; every tile hosting it is floored to fit.
	pub min: MinSize,
	pub hidden: Hidden,
	pub label: Option<Element> = None,
}
