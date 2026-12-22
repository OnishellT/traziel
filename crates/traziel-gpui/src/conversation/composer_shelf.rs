//! Queued messages, tool approvals and the session's changes share the
//! ledge above the composer.
//! Entrances grow upward from its edge without scaling the clipped contents.
use crate::{pane_motion::PaneSlide, reveal::Disclosure, theme::content};
use gpui::{AnyElement, Div, IntoElement, Pixels, Stateful, Window, div, prelude::*, px};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    time::Instant,
};

#[derive(Default)]
pub(super) struct Motion {
    card: RefCell<Option<PaneSlide>>,
    rows: RefCell<HashMap<String, PaneSlide>>,
}

/// The shelves above the composer, in the order they compete for height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shelf {
    Orchestrator,
    Queue,
    Background,
    Changes,
}
const SHELVES: [Shelf; 4] = [
    Shelf::Orchestrator,
    Shelf::Queue,
    Shelf::Background,
    Shelf::Changes,
];
/// The least a shelf keeps: its header and a row.
const SHELF_FLOOR: f32 = 68.;

/// What the shelves may take together, so the chat stays readable and the
/// composer usable. A pending permission request keeps most of the room.
pub(super) fn budget(viewport: Pixels, approval: bool) -> Pixels {
    let share = if approval { 0.2 } else { 0.32 };
    (viewport * share).clamp(px(SHELF_FLOOR), px(380.))
}

/// Each present shelf's ceiling out of `budget`, by weight: the orchestrator,
/// which holds the decisions, gets the most. A shelf past its ceiling scrolls.
pub(super) fn caps(budget: Pixels, present: [bool; 4]) -> [Pixels; 4] {
    let weight = |shelf: Shelf| match shelf {
        Shelf::Orchestrator => 3.,
        _ => 2.,
    };
    let total: f32 = SHELVES
        .into_iter()
        .filter(|shelf| present[*shelf as usize])
        .map(weight)
        .sum();
    let count = SHELVES.into_iter().filter(|s| present[*s as usize]).count();
    // Each shelf keeps its floor; the rest of the budget goes by weight.
    let spare = (budget - px(SHELF_FLOOR) * count as f32).max(px(0.));
    SHELVES.map(|shelf| {
        if total == 0. {
            return budget;
        }
        px(SHELF_FLOOR) + spare * (weight(shelf) / total)
    })
}

pub(super) fn shelf(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .text_size(px(12.))
        .text_color(content(0.55))
}

pub(super) fn card(id: &'static str, classic_layout: bool) -> Stateful<Div> {
    frame(classic_layout).id(id).px(px(10.)).py(px(2.))
}

/// The ledge card's edge and fill, for contents that bring their own padding.
pub(super) fn frame(classic_layout: bool) -> Div {
    let border_alpha = if classic_layout {
        0.1
    } else if content(1.).l > 0.5 {
        0.06
    } else {
        0.08
    };
    div()
        .rounded_t(px(10.))
        .border_1()
        .border_b_0()
        .border_color(content(border_alpha))
        .bg(content(0.03))
}

impl Motion {
    pub(super) fn insert(&self, id: &str, first: bool, animate: bool) {
        if !animate {
            return;
        }
        let slide = PaneSlide::new(0., 1., 40.);
        if first {
            *self.card.borrow_mut() = Some(slide);
            self.rows.borrow_mut().clear();
        } else {
            self.rows.borrow_mut().insert(id.to_owned(), slide);
        }
    }

    pub(super) fn retain<'a>(&self, ids: impl Iterator<Item = &'a str>, animate: bool) {
        let ids: HashSet<_> = ids.collect();
        self.rows
            .borrow_mut()
            .retain(|id, _| animate && ids.contains(id.as_str()));
        if !animate || ids.is_empty() {
            *self.card.borrow_mut() = None;
        }
    }

    pub(super) fn row(
        &self,
        id: &str,
        child: impl IntoElement,
        width: Pixels,
        window: &Window,
    ) -> AnyElement {
        let mut rows = self.rows.borrow_mut();
        let Some(slide) = rows.get(id) else {
            return child.into_any_element();
        };
        let (progress, done) = slide.at(Instant::now());
        if done {
            rows.remove(id);
            child.into_any_element()
        } else {
            reveal(child, width, progress, window)
        }
    }

    pub(super) fn card(
        &self,
        child: impl IntoElement,
        width: Pixels,
        window: &Window,
    ) -> AnyElement {
        let mut card = self.card.borrow_mut();
        let Some(slide) = card.as_ref() else {
            return child.into_any_element();
        };
        let (progress, done) = slide.at(Instant::now());
        if done {
            *card = None;
            child.into_any_element()
        } else {
            reveal(child, width, progress, window)
        }
    }

    #[cfg(test)]
    pub(super) fn elapsed(&self, elapsed: std::time::Duration) {
        if let Some(card) = self.card.borrow().as_ref() {
            card.elapsed(elapsed);
        }
        for row in self.rows.borrow().values() {
            row.elapsed(elapsed);
        }
    }
}

pub(super) fn reveal(
    child: impl IntoElement,
    width: Pixels,
    progress: f32,
    window: &Window,
) -> AnyElement {
    window.request_animation_frame();
    div()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .child(Disclosure::new(child, width, progress))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shelves_share_a_bounded_height_and_each_keeps_a_row() {
        for viewport in [320., 600., 900., 2000.] {
            let budget = budget(px(viewport), false);
            let caps = caps(budget, [true; 4]);
            let sum: f32 = caps.into_iter().map(f32::from).sum();
            assert!(f32::from(budget) <= 380.);
            assert!(caps.into_iter().all(|cap| cap >= px(SHELF_FLOOR)));
            // The total is the budget, or just the floors when it is smaller.
            assert!(
                sum <= f32::from(budget).max(SHELF_FLOOR * 4.) + 0.5,
                "{viewport}: {sum}"
            );
        }
        let only = caps(px(300.), [false, true, false, false]);
        assert_eq!(only[Shelf::Queue as usize], px(300.));
        let two = caps(px(300.), [true, true, false, false]);
        assert!(two[Shelf::Orchestrator as usize] > two[Shelf::Queue as usize]);
    }

    #[test]
    fn a_permission_request_leaves_the_chat_most_of_the_window() {
        assert!(budget(px(800.), true) < budget(px(800.), false));
        assert!(budget(px(800.), true) <= px(800. * 0.2 + 0.5));
    }
}
