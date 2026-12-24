//! What waits for a page's next call while a call runs or an answer is on its way: the user's
//! events and the answers to the page's requests, in order. One queue and one set of rules,
//! whether the page is a busy guest or a slow server (`docs/VIEW.md`, section 14, what waits):
//! an event goes last or takes an older one's place, as `rweb_view::waiting` says, and an answer
//! goes last.

use std::collections::VecDeque;
use std::num::NonZeroU32;

use rweb_view::guest::{Input, Response, encode_input};
use rweb_view::vocab::Outcome;
use rweb_view::waiting::Places;
use rweb_view::{Event, Limits, NodeId, decode_events, encode_events};

/// The input record holding `event` alone.
fn event_record(event: &Event) -> Vec<u8> {
    encode_input(&[Input::Events(encode_events(std::slice::from_ref(event)))])
}

/// One record that waits.
enum Waiting {
    /// What one action of the user sends.
    Events(Vec<Event>),
    /// Events an embedder queued as bytes this reader does not decode: the page's to judge.
    Bytes(Vec<u8>),
    /// The answer to a request of the page.
    Answer(Response),
    /// The answer to a request that was never in flight: it was given at once.
    AtOnce(Response),
}

impl Waiting {
    /// Its bytes. Each event is a record of its own, so one that finds its node gone (it raced
    /// what the page drew) takes nothing after it along.
    fn encode(&self) -> Vec<u8> {
        match self {
            Self::Events(events) => events.iter().flat_map(event_record).collect(),
            Self::Bytes(bytes) => encode_input(&[Input::Events(bytes.clone())]),
            Self::Answer(r) | Self::AtOnce(r) => encode_input(&[Input::Response(r.clone())]),
        }
    }

    /// How many events it holds. What does not decode counts as one: its page judges it.
    fn events(&self) -> usize {
        match self {
            Self::Events(events) => events.len(),
            Self::Bytes(_) => 1,
            Self::Answer(_) | Self::AtOnce(_) => 0,
        }
    }

    /// The answer it is, if it is one.
    fn answer(&self) -> Option<&Response> {
        match self {
            Self::Answer(r) | Self::AtOnce(r) => Some(r),
            Self::Events(_) | Self::Bytes(_) => None,
        }
    }

    /// Takes the part that goes first when the whole is over `room`: the leading events that
    /// fit, and at least one if it goes `alone`. `None`: nothing goes yet.
    fn split(&mut self, room: Room, alone: bool) -> Option<Self> {
        let Self::Events(events) = self else {
            return alone.then(|| std::mem::replace(self, Self::Events(Vec::new())));
        };
        let mut bytes = 0;
        let fit = events
            .iter()
            .take(room.events)
            .take_while(|e| {
                bytes += event_record(e).len();
                bytes <= room.bytes
            })
            .count()
            .max(usize::from(alone))
            .min(events.len());
        if fit == 0 {
            return None;
        }
        let rest = events.split_off(fit);
        Some(Self::Events(std::mem::replace(events, rest)))
    }

    /// Whether [`Waiting::split`] took all of it.
    fn is_empty(&self) -> bool {
        matches!(self, Self::Events(events) if events.is_empty())
    }
}

/// What one call carries at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Room {
    /// The bytes of its input.
    pub(crate) bytes: usize,
    /// The events in it, in however many records.
    pub(crate) events: usize,
}

/// The records waiting for a page's next call. See the module documentation.
#[derive(Default)]
pub(crate) struct InputQueue {
    waiting: VecDeque<Waiting>,
}

impl InputQueue {
    pub(crate) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.waiting.clear();
    }

    /// How many records of events wait.
    pub(crate) fn events(&self) -> usize {
        self.waiting.iter().filter(|w| w.answer().is_none()).count()
    }

    /// The events that wait, in order.
    fn waiting_events(&mut self) -> impl Iterator<Item = &mut Event> {
        self.waiting
            .iter_mut()
            .filter_map(|w| match w {
                Waiting::Events(events) => Some(events),
                _ => None,
            })
            .flatten()
    }

    /// Queues what one action of the user sends.
    pub(crate) fn push(&mut self, events: Vec<Event>) {
        let mut waiting: Vec<&mut Event> = self.waiting_events().collect();
        let mut places = Places::default();
        for (place, event) in waiting.iter().enumerate() {
            places.waits(event, place);
        }
        let mut rest = Vec::with_capacity(events.len());
        for event in events {
            let last = waiting.len() + rest.len();
            let place = places.older(&event).unwrap_or(last);
            places.waits(&event, place);
            if place < waiting.len() {
                *waiting[place] = event;
            } else if place < last {
                rest[place - waiting.len()] = event;
            } else {
                rest.push(event);
            }
        }
        if !rest.is_empty() {
            self.waiting.push_back(Waiting::Events(rest));
        }
    }

    /// Queues events as bytes, by the same rules when they decode within `limits`.
    pub(crate) fn push_bytes(&mut self, bytes: Vec<u8>, limits: &Limits) {
        match decode_events(&bytes, limits) {
            Ok(events) => self.push(events),
            Err(_) => self.waiting.push_back(Waiting::Bytes(bytes)),
        }
    }

    /// Queues events before everything that waits: what the user did before the page ran.
    pub(crate) fn push_front(&mut self, events: Vec<Event>) {
        if !events.is_empty() {
            self.waiting.push_front(Waiting::Events(events));
        }
    }

    /// Queues the answer to a request.
    pub(crate) fn answer(&mut self, answer: Response) {
        self.waiting.push_back(Waiting::Answer(answer));
    }

    /// Queues the answer to a request that was given at once.
    pub(crate) fn answer_at_once(&mut self, answer: Response) {
        self.waiting.push_back(Waiting::AtOnce(answer));
    }

    /// How many bytes the answers given at once hold that wait. Nothing else bounds them: one that
    /// was in flight took one of the places there are for those.
    pub(crate) fn bytes_at_once(&self) -> usize {
        self.waiting
            .iter()
            .map(|w| match w {
                Waiting::AtOnce(r) => r.body.len(),
                _ => 0,
            })
            .sum()
    }

    /// Drops the time of timer `timer` that waits: the page stopped it.
    pub(crate) fn drop_timer(&mut self, timer: NonZeroU32) {
        for w in &mut self.waiting {
            if let Waiting::Events(events) = w {
                events.retain(|e| *e != Event::Timer { timer });
            }
        }
        self.waiting.retain(|w| !w.is_empty());
    }

    /// Whether the rows list `node` needs wait already: newer ones then take no room of their
    /// own.
    pub(crate) fn asks_for_rows(&mut self, node: NodeId) -> bool {
        self.waiting_events()
            .any(|e| matches!(e, Event::Viewport { node: n, .. } if *n == node))
    }

    /// Takes the input of the next call, asking for a whole snapshot too if `resync`: what
    /// waits, in order, as many events and answers as fit in `limit`. What does not fit waits for
    /// the call after; every call takes something, so nothing waits for ever. An answer larger
    /// than a whole call is answered `error` instead, so the page hears of it.
    pub(crate) fn take(&mut self, limit: Room, resync: bool) -> Vec<u8> {
        let resync = if resync {
            encode_input(&[Input::Resync])
        } else {
            Vec::new()
        };
        let mut room = Room {
            bytes: limit.bytes.saturating_sub(resync.len()),
            ..limit
        };
        let mut input = Vec::new();
        while let Some(mut next) = self.waiting.pop_front() {
            // One that is larger by its body alone is not written out to learn that.
            let too_large = next.answer().is_some_and(|r| r.body.len() > limit.bytes);
            let mut record = if too_large { Vec::new() } else { next.encode() };
            if let Some(r) = next.answer()
                && (too_large || record.len() > limit.bytes)
            {
                let why = format!(
                    "the answer's {} bytes are more than the {} the page takes",
                    r.body.len(),
                    limit.bytes
                );
                next = Waiting::Answer(Response::message(r.request, Outcome::Error, &why));
                record = next.encode();
            }
            let alone = input.is_empty() && resync.is_empty();
            if record.len() > room.bytes || next.events() > room.events {
                let Some(first) = next.split(room, alone) else {
                    self.waiting.push_front(next);
                    break;
                };
                input.extend(first.encode());
                if !next.is_empty() {
                    self.waiting.push_front(next);
                }
                break;
            }
            room.bytes -= record.len();
            room.events -= next.events();
            input.extend(record);
        }
        input.extend(resync);
        input
    }
}

#[cfg(test)]
mod tests {
    use rweb_view::guest::decode_input;
    use rweb_view::{ControlValue, Field, RowRange};

    use super::*;

    const LIMIT: Room = bytes(1 << 20);

    /// Room for `bytes` bytes of any number of events.
    const fn bytes(bytes: usize) -> Room {
        Room {
            bytes,
            events: usize::MAX,
        }
    }

    fn node(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    fn value(n: u32, edits: u32, text: &str) -> Event {
        Event::Value {
            node: node(n),
            edits,
            value: text.to_owned(),
        }
    }

    fn click(n: u32) -> Event {
        Event::Click { node: node(n) }
    }

    /// A submit of form 1 carrying text input `n`.
    fn submit(n: u32, edits: u32, text: &str) -> Event {
        Event::Submit {
            node: node(1),
            fields: vec![Field {
                node: node(n),
                name: "f".to_owned(),
                edits,
                value: ControlValue::Text(text.to_owned()),
            }],
        }
    }

    fn answer(n: u32, bytes: usize) -> Response {
        Response::new(NonZeroU32::new(n).unwrap(), Outcome::Ok, vec![b'x'; bytes])
    }

    fn events_in(input: &[u8]) -> Vec<Event> {
        decode_input(input)
            .unwrap()
            .iter()
            .filter_map(|i| match i {
                Input::Events(e) => Some(decode_events(e, &Limits::DEFAULT).unwrap()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn after(pushes: Vec<Vec<Event>>) -> Vec<Event> {
        let mut q = InputQueue::default();
        for events in pushes {
            q.push(events);
        }
        events_in(&q.take(LIMIT, false))
    }

    #[test]
    fn a_value_takes_the_place_of_the_input_s_older_one_and_only_that() {
        assert_eq!(
            after(vec![
                vec![value(2, 1, "a")],
                vec![click(9)],
                vec![value(3, 1, "x")],
                vec![value(2, 2, "ab")],
                vec![click(9)],
                vec![value(2, 3, "abc")],
            ]),
            [value(2, 3, "abc"), click(9), value(3, 1, "x"), click(9)]
        );
    }

    #[test]
    fn a_value_never_goes_before_a_submit_that_carries_an_older_one() {
        // Enter sends the value and the submit together; what is typed after stays after.
        assert_eq!(
            after(vec![
                vec![value(2, 1, "a"), submit(2, 1, "a")],
                vec![value(2, 2, "ab")],
                vec![value(2, 3, "abc")],
            ]),
            [value(2, 1, "a"), submit(2, 1, "a"), value(2, 3, "abc")]
        );
        // A submit of another form says nothing of this input.
        assert_eq!(
            after(vec![
                vec![value(2, 1, "a")],
                vec![submit(7, 1, "z")],
                vec![value(2, 2, "ab")],
            ]),
            [value(2, 2, "ab"), submit(7, 1, "z")]
        );
        // Submits are never merged, not even two alike.
        assert_eq!(
            after(vec![vec![submit(2, 1, "a")], vec![submit(2, 1, "a")]]),
            [submit(2, 1, "a"), submit(2, 1, "a")]
        );
    }

    #[test]
    fn the_rows_a_list_needs_take_the_place_of_those_it_needed_before() {
        let needs = |n: u32, first: u32| Event::Viewport {
            node: node(n),
            rows: RowRange {
                first,
                last: first + 50,
            },
        };
        assert_eq!(
            after(vec![
                vec![needs(2, 0)],
                vec![click(9)],
                vec![needs(3, 0)],
                vec![needs(2, 40)],
                vec![click(9)],
                // Back where it was: the newest is what counts, not the furthest.
                vec![needs(2, 10)],
            ]),
            [needs(2, 10), click(9), needs(3, 0), click(9)]
        );
        // One that went is not one that waits.
        let mut q = InputQueue::default();
        q.push(vec![needs(2, 0)]);
        assert!(q.asks_for_rows(node(2)) && !q.asks_for_rows(node(3)));
        assert_eq!(events_in(&q.take(LIMIT, false)), [needs(2, 0)]);
        assert!(!q.asks_for_rows(node(2)));
        q.push(vec![needs(2, 40)]);
        assert_eq!(events_in(&q.take(LIMIT, false)), [needs(2, 40)]);
    }

    #[test]
    fn a_timer_s_time_waits_once_and_not_when_the_page_stopped_it() {
        let timer = |n| Event::Timer {
            timer: NonZeroU32::new(n).unwrap(),
        };
        let mut queue = InputQueue::default();
        for event in [timer(3), click(1), timer(4), timer(3)] {
            queue.push(vec![event]);
        }
        queue.push(vec![timer(4), timer(3)]);
        assert_eq!(queue.events(), 3);
        queue.drop_timer(NonZeroU32::new(4).unwrap());
        assert_eq!(events_in(&queue.take(LIMIT, false)), [timer(3), click(1)]);
        // What was taken is no longer in the way.
        queue.push(vec![timer(3)]);
        assert_eq!(events_in(&queue.take(LIMIT, false)), [timer(3)]);
        queue.push(vec![timer(3)]);
        queue.drop_timer(NonZeroU32::new(3).unwrap());
        assert!(queue.is_empty());
    }

    #[test]
    fn an_older_value_never_takes_a_newer_one_s_place() {
        assert_eq!(
            after(vec![vec![value(2, 3, "abc")], vec![value(2, 2, "ab")]]),
            [value(2, 3, "abc"), value(2, 2, "ab")]
        );
    }

    #[test]
    fn an_embedder_s_bytes_follow_the_same_rules_and_undecodable_ones_go_as_they_are() {
        let mut q = InputQueue::default();
        q.push(vec![value(2, 1, "a")]);
        q.push_bytes(vec![0xff], &Limits::DEFAULT);
        q.push_bytes(encode_events(&[value(2, 2, "ab")]), &Limits::DEFAULT);
        assert_eq!(q.events(), 2);
        let input = q.take(LIMIT, false);
        let records = decode_input(&input).unwrap();
        assert_eq!(
            records,
            [
                Input::Events(encode_events(&[value(2, 2, "ab")])),
                Input::Events(vec![0xff]),
            ]
        );
    }

    #[test]
    fn a_call_takes_what_fits_in_order_and_the_rest_waits() {
        let mut q = InputQueue::default();
        let long = "l".repeat(40);
        for n in 2..=4 {
            q.push(vec![value(n, 1, &long)]);
        }
        let one = encode_input(&[Input::Events(encode_events(&[value(2, 1, &long)]))]).len();
        // Two fit; with the ask for a snapshot, which always goes, one does.
        let resync = encode_input(&[Input::Resync]).len();
        let first = q.take(bytes(2 * one + resync - 1), true);
        assert_eq!(events_in(&first), [value(2, 1, &long)]);
        assert_eq!(decode_input(&first).unwrap().last(), Some(&Input::Resync));
        assert_eq!(
            events_in(&q.take(bytes(2 * one), false)),
            [value(3, 1, &long), value(4, 1, &long)]
        );
        assert!(q.is_empty());
        // What one action sent goes in parts when it must, each event whole.
        let events = vec![value(2, 1, &long), value(3, 1, &long), value(4, 1, &long)];
        q.push(events.clone());
        assert_eq!(events_in(&q.take(bytes(2 * one), false)), events[..2]);
        assert_eq!(events_in(&q.take(bytes(2 * one), false)), events[2..]);
        assert!(q.is_empty());
        // A record too large to go with the ask goes after it, and one alone always goes.
        q.push(vec![value(2, 1, &long)]);
        assert_eq!(
            decode_input(&q.take(bytes(one), true)).unwrap(),
            [Input::Resync]
        );
        assert_eq!(events_in(&q.take(bytes(1), false)).len(), 1);
    }

    #[test]
    fn a_call_takes_as_many_events_as_it_may_carry_and_answers_beside_them() {
        let mut q = InputQueue::default();
        let two = Room { events: 2, ..LIMIT };
        q.push(vec![click(1)]);
        q.answer(answer(1, 1));
        q.push(vec![click(2), click(3), click(4)]);
        q.push_bytes(vec![0xff], &Limits::DEFAULT);
        q.answer(answer(2, 1));
        q.push(vec![click(5)]);
        // Neither an answer nor the ask for a snapshot is an event.
        let first = q.take(two, true);
        assert_eq!(events_in(&first), [click(1), click(2)]);
        assert_eq!(decode_input(&first).unwrap().len(), 4);
        assert_eq!(events_in(&q.take(two, false)), [click(3), click(4)]);
        // What does not decode is one, and splits no further.
        let last = [
            Input::Events(vec![0xff]),
            Input::Response(answer(2, 1)),
            Input::Events(encode_events(&[click(5)])),
        ];
        assert_eq!(decode_input(&q.take(two, false)).unwrap(), last);
        assert!(q.is_empty());
    }

    #[test]
    fn an_answer_larger_than_a_call_is_an_error_the_page_hears_of() {
        let mut q = InputQueue::default();
        q.push(vec![click(9)]);
        q.answer(answer(1, 200));
        q.answer(answer(2, 10));
        let mut answers = Vec::new();
        while !q.is_empty() {
            let input = q.take(bytes(120), false);
            assert!(input.len() <= 120);
            answers.extend(decode_input(&input).unwrap());
        }
        let [
            Input::Events(_),
            Input::Response(big),
            Input::Response(small),
        ] = &answers[..]
        else {
            panic!("{answers:?}")
        };
        assert_eq!(big.known_outcome(), Some(Outcome::Error));
        assert!(big.text().contains("200 bytes"), "{}", big.text());
        assert_eq!(*small, answer(2, 10));
    }
}
