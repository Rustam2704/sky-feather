//! Tap and hold recognition for the two pen side buttons.
//!
//! A press shorter than the hold delay is a tap and fires on release; a press that
//! lasts past the delay is a hold, which starts at the delay and ends on release. A
//! long press never fires the tap — so a button whose hold is disabled still does
//! nothing on a long press (the lower button's long press is the pen's own eraser).

use sky_feather_base::Point;
use std::io;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture { Tap, HoldStart, HoldEnd }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GestureEvent {
    pub button: usize,
    pub gesture: Gesture,
    pub point: Point,
}

/// What a side button did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonChange {
    Down,
    Up,
    /// Nobody let it go: the digitizer stopped, its reader died or the machine slept, so no
    /// report says what the button does now.
    Cancelled,
}

pub struct ButtonInput {
    pub button: usize,
    pub change: ButtonChange,
    /// When the report was read.
    pub at: Instant,
    pub point: Point,
    pub hold_delay: Duration,
}

#[derive(Clone, Copy)]
enum ButtonState {
    Idle,
    Pending { since: Instant, point: Point, delay: Duration },
    Holding,
}

struct Machine {
    state: [ButtonState; 2],
}

impl Machine {
    fn new() -> Self {
        Self { state: [ButtonState::Idle; 2] }
    }

    /// One button change, timed by when its report was read, not by when it is handled.
    fn input(&mut self, input: &ButtonInput) -> Vec<GestureEvent> {
        match input.change {
            // A deadline that passed before the report was read is a hold already:
            // expire first, so a late release ends the hold instead of firing a tap.
            ButtonChange::Down => {
                let events = self.expire(input.at);
                self.press(input);
                events
            }
            ButtonChange::Up => {
                let mut events = self.expire(input.at);
                events.extend(self.release(input));
                events
            }
            // Cancel first: a press nobody let go must not become a hold, however late.
            ButtonChange::Cancelled => {
                let mut events = self.cancel(input);
                events.extend(self.expire(input.at));
                events
            }
        }
    }

    fn press(&mut self, input: &ButtonInput) {
        let Some(state) = self.state.get_mut(input.button) else { return };
        if !matches!(state, ButtonState::Idle) {
            return;
        }
        // No dead time after a press (the original ignores 300 ms): a quick second click is a click.
        // In the log of 179 presses 16 came within 195..285 ms of the one before, none was a bounce.
        *state = ButtonState::Pending { since: input.at, point: input.point, delay: input.hold_delay };
    }

    /// Drops a pending press without a gesture; a hold ends, so its chord is let go.
    fn cancel(&mut self, input: &ButtonInput) -> Vec<GestureEvent> {
        let Some(state) = self.state.get_mut(input.button) else { return Vec::new() };
        match std::mem::replace(state, ButtonState::Idle) {
            ButtonState::Holding => vec![GestureEvent { button: input.button, gesture: Gesture::HoldEnd, point: input.point }],
            ButtonState::Pending { .. } | ButtonState::Idle => Vec::new(),
        }
    }

    fn release(&mut self, input: &ButtonInput) -> Vec<GestureEvent> {
        let Some(state) = self.state.get_mut(input.button) else { return Vec::new() };
        let previous = std::mem::replace(state, ButtonState::Idle);
        match previous {
            ButtonState::Pending { point, .. } => vec![GestureEvent { button: input.button, gesture: Gesture::Tap, point }],
            ButtonState::Holding => vec![GestureEvent { button: input.button, gesture: Gesture::HoldEnd, point: input.point }],
            ButtonState::Idle => Vec::new(),
        }
    }

    fn expire(&mut self, now: Instant) -> Vec<GestureEvent> {
        let mut events = Vec::new();
        for (button, state) in self.state.iter_mut().enumerate() {
            if let ButtonState::Pending { since, point, delay } = *state {
                if since + delay <= now {
                    *state = ButtonState::Holding;
                    events.push(GestureEvent { button, gesture: Gesture::HoldStart, point });
                }
            }
        }
        events
    }

    fn deadline(&self) -> Option<Instant> {
        self.state.iter().filter_map(|state| match state {
            ButtonState::Pending { since, delay, .. } => Some(*since + *delay),
            _ => None,
        }).min()
    }

    fn end_holds(&mut self) -> Vec<GestureEvent> {
        let mut events = Vec::new();
        for (button, state) in self.state.iter_mut().enumerate() {
            if matches!(state, ButtonState::Holding) {
                *state = ButtonState::Idle;
                events.push(GestureEvent { button, gesture: Gesture::HoldEnd, point: Point::default() });
            }
        }
        events
    }
}

/// The gesture thread's loop: until the sender is gone, then the holds end.
fn serve(receiver: &mpsc::Receiver<ButtonInput>, on_gesture: &mut dyn FnMut(GestureEvent)) {
    let mut machine = Machine::new();
    loop {
        let message = match machine.deadline() {
            Some(deadline) => match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(input) => Some(input),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    for event in machine.end_holds() { on_gesture(event); }
                    break;
                }
            },
            None => match receiver.recv() {
                Ok(input) => Some(input),
                Err(_) => {
                    for event in machine.end_holds() { on_gesture(event); }
                    break;
                }
            },
        };
        let events = match message {
            Some(input) => machine.input(&input),
            None => machine.expire(Instant::now()),
        };
        for event in events { on_gesture(event); }
    }
}

pub struct ButtonGestures {
    sender: Option<mpsc::Sender<ButtonInput>>,
    thread: Option<JoinHandle<()>>,
}

impl ButtonGestures {
    pub fn start(mut on_gesture: Box<dyn FnMut(GestureEvent) + Send>) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<ButtonInput>();
        let thread = thread::Builder::new()
            .name("SkyFeather.Buttons".into())
            .spawn(move || serve(&receiver, &mut *on_gesture))?;
        Ok(Self { sender: Some(sender), thread: Some(thread) })
    }

    pub fn send(&self, input: ButtonInput) {
        if let Some(sender) = &self.sender { let _ = sender.send(input); }
    }
}

impl Drop for ButtonGestures {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(change: ButtonChange, at: Instant) -> ButtonInput {
        ButtonInput { button: 0, change, at, point: Point::new(12, 34), hold_delay: Duration::from_millis(250) }
    }

    fn event(gesture: Gesture) -> GestureEvent {
        GestureEvent { button: 0, gesture, point: Point::new(12, 34) }
    }

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn short_press_taps_on_release() {
        let now = Instant::now();
        let mut machine = Machine::new();
        assert!(machine.input(&input(ButtonChange::Down, now)).is_empty());
        assert!(machine.expire(now + ms(249)).is_empty());
        assert_eq!(machine.input(&input(ButtonChange::Up, now + ms(249))), vec![event(Gesture::Tap)]);
    }

    #[test]
    fn long_press_starts_and_ends_hold() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.input(&input(ButtonChange::Down, now));
        assert_eq!(machine.expire(now + ms(250)), vec![event(Gesture::HoldStart)]);
        assert_eq!(machine.input(&input(ButtonChange::Up, now + ms(400))), vec![event(Gesture::HoldEnd)]);
    }

    #[test]
    fn a_release_is_timed_by_its_report_not_by_when_it_is_handled() {
        // The machine is told no other time than the reports', however late it hears them.
        let read = Instant::now();
        let mut machine = Machine::new();
        machine.input(&input(ButtonChange::Down, read));
        assert_eq!(machine.input(&input(ButtonChange::Up, read + ms(100))), vec![event(Gesture::Tap)]);
        machine.input(&input(ButtonChange::Down, read + ms(200)));
        assert_eq!(
            machine.input(&input(ButtonChange::Up, read + ms(500))),
            vec![event(Gesture::HoldStart), event(Gesture::HoldEnd)]
        );
    }

    #[test]
    fn a_queued_release_is_heard_before_the_clock_judges_the_press() {
        // Both reports wait for a thread that comes to them a second late.
        let read = Instant::now() - ms(1000);
        let (sender, receiver) = mpsc::channel();
        sender.send(input(ButtonChange::Down, read)).unwrap();
        sender.send(input(ButtonChange::Up, read + ms(100))).unwrap();
        drop(sender);
        let mut events = Vec::new();
        serve(&receiver, &mut |event| events.push(event));
        assert_eq!(events, vec![event(Gesture::Tap)]);
    }

    #[test]
    fn a_cancelled_press_fires_nothing_even_past_its_deadline() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.input(&input(ButtonChange::Down, now));
        assert!(machine.input(&input(ButtonChange::Cancelled, now + ms(100))).is_empty());
        machine.input(&input(ButtonChange::Down, now + ms(200)));
        assert!(machine.input(&input(ButtonChange::Cancelled, now + ms(900))).is_empty());
        assert_eq!(machine.deadline(), None);
    }

    #[test]
    fn a_cancelled_hold_ends_and_the_next_press_is_a_normal_one() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.input(&input(ButtonChange::Down, now));
        machine.expire(now + ms(250));
        let upper = |change, at| ButtonInput { button: 1, ..input(change, at) };
        assert!(machine.input(&upper(ButtonChange::Down, now + ms(260))).is_empty());
        assert_eq!(machine.input(&input(ButtonChange::Cancelled, now + ms(300))), vec![event(Gesture::HoldEnd)]);
        // The other button's press is still pending: a release would tap here.
        assert!(machine.input(&upper(ButtonChange::Cancelled, now + ms(300))).is_empty());
        assert_eq!(machine.deadline(), None);
        assert!(machine.input(&input(ButtonChange::Down, now + ms(400))).is_empty());
        assert_eq!(machine.input(&input(ButtonChange::Up, now + ms(500))), vec![event(Gesture::Tap)]);
    }

    #[test]
    fn two_quick_clicks_are_two_taps_and_a_click_does_not_eat_the_hold_after_it() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.input(&input(ButtonChange::Down, now));
        assert_eq!(machine.input(&input(ButtonChange::Up, now + ms(100))).len(), 1);
        machine.input(&input(ButtonChange::Down, now + ms(200)));
        assert_eq!(machine.input(&input(ButtonChange::Up, now + ms(300)))[0].gesture, Gesture::Tap);
        machine.input(&input(ButtonChange::Down, now + ms(400)));
        assert_eq!(machine.expire(now + ms(650))[0].gesture, Gesture::HoldStart);
    }

    #[test]
    fn release_without_press_does_nothing() {
        let now = Instant::now();
        assert!(Machine::new().input(&input(ButtonChange::Up, now)).is_empty());
        assert!(Machine::new().input(&input(ButtonChange::Cancelled, now)).is_empty());
    }

    #[test]
    fn deadline_tracks_earliest_pending_button() {
        let now = Instant::now();
        let mut machine = Machine::new();
        assert_eq!(machine.deadline(), None);
        machine.input(&input(ButtonChange::Down, now));
        let upper = |change, at| ButtonInput { button: 1, ..input(change, at) };
        machine.input(&upper(ButtonChange::Down, now + ms(50)));
        assert_eq!(machine.deadline(), Some(now + ms(250)));
        machine.expire(now + ms(250));
        assert_eq!(machine.deadline(), Some(now + ms(300)));
        machine.input(&upper(ButtonChange::Up, now + ms(260)));
        assert_eq!(machine.deadline(), None);
    }
}
