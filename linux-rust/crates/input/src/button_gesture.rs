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

pub struct ButtonInput {
    pub button: usize,
    pub down: bool,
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

    fn press(&mut self, input: &ButtonInput, now: Instant) -> Vec<GestureEvent> {
        let Some(state) = self.state.get_mut(input.button) else { return Vec::new() };
        if !matches!(state, ButtonState::Idle) {
            return Vec::new();
        }
        // No dead time after a press (the original ignores 300 ms): a quick second click is a click.
        // In the log of 179 presses 16 came within 195..285 ms of the one before, none was a bounce.
        *state = ButtonState::Pending { since: now, point: input.point, delay: input.hold_delay };
        Vec::new()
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

pub struct ButtonGestures {
    sender: Option<mpsc::Sender<ButtonInput>>,
    thread: Option<JoinHandle<()>>,
}

impl ButtonGestures {
    pub fn start(mut on_gesture: Box<dyn FnMut(GestureEvent) + Send>) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<ButtonInput>();
        let thread = thread::Builder::new().name("SkyFeather.Buttons".into()).spawn(move || {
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
                // A deadline that passed before this message was taken is a hold already:
                // expire first, so a late release ends the hold instead of firing a tap.
                let now = Instant::now();
                let mut events = machine.expire(now);
                match message {
                    Some(input) if input.down => events.extend(machine.press(&input, now)),
                    Some(input) => events.extend(machine.release(&input)),
                    None => {}
                }
                for event in events { on_gesture(event); }
            }
        })?;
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

    fn input(down: bool) -> ButtonInput {
        ButtonInput { button: 0, down, point: Point::new(12, 34), hold_delay: Duration::from_millis(250) }
    }

    #[test]
    fn short_press_taps_on_release() {
        let now = Instant::now();
        let mut machine = Machine::new();
        assert!(machine.press(&input(true), now).is_empty());
        assert!(machine.expire(now + Duration::from_millis(249)).is_empty());
        assert_eq!(machine.release(&input(false)), vec![GestureEvent { button: 0, gesture: Gesture::Tap, point: Point::new(12, 34) }]);
    }

    #[test]
    fn long_press_starts_and_ends_hold() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.press(&input(true), now);
        assert_eq!(machine.expire(now + Duration::from_millis(250)), vec![GestureEvent { button: 0, gesture: Gesture::HoldStart, point: Point::new(12, 34) }]);
        assert_eq!(machine.release(&input(false)), vec![GestureEvent { button: 0, gesture: Gesture::HoldEnd, point: Point::new(12, 34) }]);
    }

    #[test]
    fn two_quick_clicks_are_two_taps_and_a_click_does_not_eat_the_hold_after_it() {
        let now = Instant::now();
        let mut machine = Machine::new();
        machine.press(&input(true), now);
        assert_eq!(machine.release(&input(false)).len(), 1);
        machine.press(&input(true), now + Duration::from_millis(200));
        assert_eq!(machine.release(&input(false))[0].gesture, Gesture::Tap);
        machine.press(&input(true), now + Duration::from_millis(400));
        assert_eq!(machine.expire(now + Duration::from_millis(650))[0].gesture, Gesture::HoldStart);
    }

    #[test]
    fn release_without_press_does_nothing() {
        assert!(Machine::new().release(&input(false)).is_empty());
    }

    #[test]
    fn deadline_tracks_earliest_pending_button() {
        let now = Instant::now();
        let mut machine = Machine::new();
        assert_eq!(machine.deadline(), None);
        machine.press(&input(true), now);
        let mut upper = input(true);
        upper.button = 1;
        machine.press(&upper, now + Duration::from_millis(50));
        assert_eq!(machine.deadline(), Some(now + Duration::from_millis(250)));
        machine.expire(now + Duration::from_millis(250));
        assert_eq!(machine.deadline(), Some(now + Duration::from_millis(300)));
        machine.release(&upper);
        assert_eq!(machine.deadline(), None);
    }
}
