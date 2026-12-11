//! What a binding must keep mounted: a panel shown, or carried, never one hidden behind another tab or tile.

use tilers_core::{Config, Group, GroupId, MinSize, PackedState, PanelId};

const WIDTH: f64 = 1600.0;

fn id(s: &str) -> PanelId {
	PanelId(s.into())
}

/// `a` with `c` tabbed in, beside `b`; `d` is declared but not hosted.
fn seeded() -> (PackedState, GroupId, GroupId) {
	let mut s = PackedState::new(Config::default());
	s.set_panels(["a", "b", "c", "d"].into_iter().map(|p| (id(p), MinSize::Px { w: 0.0, h: 0.0 })).collect());
	s.set_measure((0.0, 0.0), (WIDTH, 900.0), false);
	assert_eq!(s.take_band(), Some(false), "first measure is a miss natively");
	let [a, b] = ["a", "b"].map(|p| {
		let gid = s.mint_group_id();
		s.place(Group::new(gid, id(p)), None, 32, 4);
		gid
	});
	s.add_tab(a, id("c"));
	(s, a, b)
}

fn shown(s: &PackedState) -> Vec<String> {
	let mut out: Vec<String> = s.content_slots().into_iter().filter(|(_, slot)| slot.shown).map(|(p, _)| p.0).collect();
	out.sort();
	out
}

#[test]
fn only_what_shows_is_shown() {
	let (mut s, a, b) = seeded();
	let active = s.grid().cells.iter().find(|c| c.group.id == a).unwrap().group.active_panel().0.clone();
	let mut want = vec![active, "b".to_string()];
	want.sort();
	assert_eq!(shown(&s), want, "an inactive tab and an unhosted panel are hidden");
	s.maximize(b);
	assert_eq!(shown(&s), ["b"], "a maximized tile hides every other");
}

#[test]
fn what_showed_at_a_press_stays_shown_until_the_drag_settles() {
	let (mut s, _, b) = seeded();
	let before = shown(&s);
	let press = (WIDTH * 0.75, 8.0);
	s.press_tile(b, press, (100.0, 8.0));
	for at in [(WIDTH * 0.6, 200.0), (100.0, 16.0), (WIDTH * 0.25, 400.0), (100.0, 16.0)] {
		s.drag_move(at);
		assert!(s.dragging());
		let now = shown(&s);
		assert!(before.iter().all(|p| now.contains(p)), "{before:?} shown at the press, only {now:?} at {at:?}");
	}
	s.drag_release();
	let host = s.grid().cells.iter().find(|c| c.group.tabs.contains(&id("b"))).expect("b is hosted").group.clone();
	assert_eq!(
		shown(&s).contains(&"b".to_string()),
		host.active_panel() == &id("b"),
		"settled, b shows only if it is its tile's active tab"
	);
}
