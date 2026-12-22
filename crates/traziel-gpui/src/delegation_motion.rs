//! A ticket handed to another chat travels once from where it was seen (its
//! board card or its row on the source chat's strip) to the chat that received
//! it (its sidebar row), then the receiving row stays marked for a moment.
//! Nothing runs unless a delegation is under way: no flight, no animation
//! frames. With reduced motion there is no travel, only the static mark.
use crate::theme::{accent_color, content, shell_fill};
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Global, GlobalElementId, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Point, Styled, Window,
    canvas, div, point, px,
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// The flight: about a third of a second to half a second, eased out.
pub(crate) const DURATION: Duration = Duration::from_millis(420);
/// Waiting for the receiving row to be painted before giving up on travel.
const RESOLVE: Duration = Duration::from_millis(600);
/// How long the receiving row stays marked.
pub(crate) const MARK: Duration = Duration::from_millis(1600);

/// Where something is on screen, as far as a delegation cares.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Spot {
    /// A board card, by its card id.
    Card(String),
    /// A ticket's row on the lead chat's strip: lead chat, ticket id.
    Strip(i64, String),
    /// A chat's row in the sidebar (a thread or one of its agents).
    Row(i64),
}

struct Flight {
    label: String,
    from: Point<Pixels>,
    to: Vec<Spot>,
    created: Instant,
    started: Option<(Instant, Point<Pixels>)>,
}

#[derive(Default)]
pub(crate) struct Delegations {
    anchors: HashMap<Spot, Bounds<Pixels>>,
    flight: Option<Flight>,
    marked: Option<(i64, Instant)>,
    /// Flights begun in this process (a flight never repeats).
    pub(crate) begun: u32,
    /// Animation frames this module asked for.
    pub(crate) frames: u32,
}
impl Global for Delegations {}

pub(crate) enum Began {
    /// The chip will travel; the caller schedules [`Delegations::settle`].
    Travel,
    /// Reduced motion, or nowhere to travel from: the row is only marked.
    Mark,
}

impl Delegations {
    pub(crate) fn record(&mut self, spot: Spot, bounds: Bounds<Pixels>) {
        self.anchors.insert(spot, bounds);
    }
    fn find(&self, spots: &[Spot]) -> Option<Bounds<Pixels>> {
        spots.iter().find_map(|s| self.anchors.get(s).copied())
    }

    /// A ticket was just handed to chat `session`. `from` lists, in order of
    /// preference, where the user saw it; `to` where the chat will appear.
    pub(crate) fn begin(
        &mut self,
        label: &str,
        session: i64,
        from: &[Spot],
        to: Vec<Spot>,
        reduced: bool,
        now: Instant,
    ) -> Began {
        self.marked = Some((session, now));
        let origin = self.find(from).map(|b| b.center());
        let Some(origin) = origin.filter(|_| !reduced) else {
            self.flight = None;
            return Began::Mark;
        };
        self.begun += 1;
        self.flight = Some(Flight {
            label: label.into(),
            from: origin,
            to,
            created: now,
            started: None,
        });
        Began::Travel
    }

    /// Whether anything needs frames or an overlay right now.
    pub(crate) fn flying(&self) -> bool {
        self.flight.is_some()
    }
    pub(crate) fn is_marked(&self, session: i64, now: Instant) -> bool {
        self.marked
            .is_some_and(|(s, since)| s == session && now.saturating_duration_since(since) < MARK)
    }
    /// The chip's centre and whether the flight goes on; ends it when done.
    fn position(&mut self, now: Instant) -> Option<Point<Pixels>> {
        let flight = self.flight.as_ref()?;
        if flight.started.is_none() {
            let Some(to) = self.find(&flight.to).map(|b| b.center()) else {
                if now.saturating_duration_since(flight.created) > RESOLVE {
                    self.flight = None;
                }
                return None;
            };
            let flight = self.flight.as_mut()?;
            flight.started = Some((now, to));
        }
        let flight = self.flight.as_ref()?;
        let (started, to) = flight.started?;
        let elapsed = now.saturating_duration_since(started);
        if elapsed >= DURATION {
            self.flight = None;
            return None;
        }
        let t = crate::reveal::bezier(
            elapsed.as_secs_f32() / DURATION.as_secs_f32(),
            0.22,
            1.,
            0.36,
            1.,
        );
        Some(point(
            flight.from.x + (to.x - flight.from.x) * t,
            flight.from.y + (to.y - flight.from.y) * t,
        ))
    }

    /// Ends the flight and the mark if their time has passed. Returns whether
    /// the window still needs to look at them.
    pub(crate) fn settle(&mut self, now: Instant) -> bool {
        if let Some(flight) = &self.flight
            && now.saturating_duration_since(flight.created) > RESOLVE + DURATION
        {
            self.flight = None;
        }
        if self
            .marked
            .is_some_and(|(_, since)| now.saturating_duration_since(since) >= MARK)
        {
            self.marked = None;
        }
        self.flight.is_some() || self.marked.is_some()
    }
    #[cfg(test)]
    pub(crate) fn has(&self, spot: &Spot) -> bool {
        self.anchors.contains_key(spot)
    }
    #[cfg(test)]
    pub(crate) fn tick(&mut self, now: Instant) -> Option<Point<Pixels>> {
        self.position(now)
    }
}

/// Records where its parent is, for flights to start from or land on. A chat
/// row that just received a ticket is washed with the accent for a moment: a
/// static mark, painted only while it lasts (no frames are asked for).
pub(crate) fn anchor(spot: Spot) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            cx.default_global::<Delegations>()
                .record(spot.clone(), bounds);
            spot
        },
        |bounds, spot, window, cx| {
            if let Spot::Row(session) = spot
                && cx
                    .try_global::<Delegations>()
                    .is_some_and(|d| d.is_marked(session, Instant::now()))
            {
                window.paint_quad(
                    gpui::fill(bounds, accent_color().opacity(0.2)).corner_radii(px(6.)),
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The overlay: present only while a flight is under way.
pub(crate) fn overlay(cx: &App) -> Option<AnyElement> {
    let flight = cx.try_global::<Delegations>()?.flight.as_ref()?;
    let chip = div()
        .max_w(px(200.))
        .h(px(24.))
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(accent_color())
        .bg(shell_fill())
        .text_size(px(12.))
        .text_color(content(0.9))
        .overflow_hidden()
        .whitespace_nowrap()
        .child(flight.label.clone());
    Some(
        div()
            .id("delegation-flight")
            .absolute()
            .inset_0()
            .child(Flying {
                chip: chip.into_any_element(),
            })
            .into_any_element(),
    )
}

struct Flying {
    chip: AnyElement,
}
impl IntoElement for Flying {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for Flying {
    type RequestLayoutState = ();
    type PrepaintState = bool;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.chip.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let centre = cx.default_global::<Delegations>().position(Instant::now());
        let state = cx.default_global::<Delegations>();
        if centre.is_some() {
            state.frames += 1;
        }
        if centre.is_some() || state.flying() {
            window.request_animation_frame();
        }
        // The chip is laid out at the overlay's top left: move it to the
        // flight's position (or out of sight while the flight waits).
        let offset = match centre {
            Some(centre) => point(centre.x - bounds.center().x, centre.y - bounds.center().y),
            None => point(px(-10_000.), px(-10_000.)),
        };
        window.with_element_offset(offset, |window| self.chip.prepaint(window, cx));
        centre.is_some()
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        visible: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *visible {
            self.chip.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn at(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(100.), px(20.)))
    }
    fn motion() -> Delegations {
        let mut d = Delegations::default();
        d.record(Spot::Card("c1".into()), at(400., 100.));
        d.record(Spot::Row(7), at(0., 300.));
        d
    }
    const FROM: [Spot; 0] = [];

    #[test]
    fn a_flight_runs_once_eased_out_between_the_two_places_and_then_stops() {
        let mut d = motion();
        let t0 = Instant::now();
        let from = [Spot::Card("c1".into())];
        assert!(matches!(
            d.begin("Parse", 7, &from, vec![Spot::Row(7)], false, t0),
            Began::Travel
        ));
        assert!(d.flying());
        // The first frame starts the clock at the origin.
        let start = d.tick(t0).unwrap();
        assert_eq!((start.x, start.y), (px(450.), px(110.)));
        // Ease-out: well past the halfway point at half the time.
        let half = d.tick(t0 + DURATION / 2).unwrap();
        let progress = (450. - f32::from(half.x)) / 400.;
        assert!(progress > 0.7 && progress < 1., "{progress}");
        // Arrives and ends: nothing more to paint or to ask frames for.
        assert!(d.tick(t0 + DURATION).is_none());
        assert!(!d.flying());
        assert!(d.tick(t0 + DURATION * 2).is_none());
        assert_eq!(d.begun, 1, "one delegation, one flight");
        // The receiving row stays marked, then the mark ends by itself.
        assert!(d.is_marked(7, t0 + DURATION));
        assert!(!d.is_marked(8, t0));
        assert!(d.settle(t0 + MARK - Duration::from_millis(1)));
        assert!(!d.settle(t0 + MARK));
        assert!(!d.is_marked(7, t0 + MARK));
    }

    #[test]
    fn reduced_motion_marks_the_row_without_any_flight_or_frame() {
        let mut d = motion();
        let t0 = Instant::now();
        let from = [Spot::Card("c1".into())];
        assert!(matches!(
            d.begin("Parse", 7, &from, vec![Spot::Row(7)], true, t0),
            Began::Mark
        ));
        assert!(!d.flying());
        assert!(d.tick(t0).is_none() && d.tick(t0 + DURATION).is_none());
        assert_eq!((d.begun, d.frames), (0, 0));
        assert!(d.is_marked(7, t0));
    }

    #[test]
    fn nothing_flies_from_nowhere_and_a_missing_destination_gives_up() {
        let mut d = motion();
        let t0 = Instant::now();
        assert!(matches!(
            d.begin("x", 7, &FROM, vec![Spot::Row(7)], false, t0),
            Began::Mark
        ));
        assert!(!d.flying());
        let from = [Spot::Card("c1".into())];
        d.begin("x", 9, &from, vec![Spot::Row(9)], false, t0);
        assert!(d.flying());
        assert!(d.tick(t0 + Duration::from_millis(300)).is_none());
        assert!(d.flying(), "the row may still be painted");
        assert!(d.tick(t0 + RESOLVE + Duration::from_millis(1)).is_none());
        assert!(!d.flying());
        assert!(!d.settle(t0 + MARK));
    }

    #[test]
    fn a_later_row_is_found_when_it_is_painted_while_waiting() {
        let mut d = motion();
        let t0 = Instant::now();
        let from = [Spot::Card("c1".into())];
        d.begin("x", 9, &from, vec![Spot::Row(9), Spot::Row(7)], false, t0);
        // Row 9 is not there yet, its thread's row is: the flight lands there.
        assert!(d.tick(t0).is_some());
    }
}
