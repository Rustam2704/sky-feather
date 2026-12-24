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

#[cfg(test)]
mod gesture_random {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Rng(u64);
    impl Rng {
        fn new(seed: u64) -> Self { Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1) }
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 { self.next() % n }
    }

    const HOUR: u64 = 3_600_000_000_000;

    #[derive(Clone, Copy, Debug)]
    struct Step {
        button: usize,
        change: ButtonChange,
        /// Time passed since the previous input, ns.
        gap: u64,
        /// How long before the clock a press was read, ns.
        back: u64,
        delay: u64,
        /// The thread wakes before this input: this long after the deadline (only if the deadline passed).
        wake: Option<u64>,
        id: i32,
    }

    fn delay(r: &mut Rng) -> u64 {
        match r.below(8) {
            0 => 0,
            1 => 1,
            2 => 100_000_000,
            3 => 2_000_000_000,
            4 | 5 => 250_000_000,
            _ => (100 + r.below(1901)) * 1_000_000,
        }
    }

    fn steps(r: &mut Rng) -> Vec<Step> {
        let n = 5 + r.below(36);
        let mut last = 250_000_000u64;
        (0..n).map(|id| {
            let d = delay(r);
            let gap = match r.below(9) {
                0 => 0,
                1 => last,
                2 => last + 1,
                3 => last.saturating_sub(1),
                4 => HOUR * (1 + r.below(5)),
                5 => r.below(3),
                _ => r.below(700) * 1_000_000,
            };
            last = d;
            Step {
                button: if r.below(25) == 0 { 2 + r.below(3) as usize } else { r.below(2) as usize },
                change: match r.below(10) { 0..=4 => ButtonChange::Down, 5..=8 => ButtonChange::Up, _ => ButtonChange::Cancelled },
                gap,
                back: if r.below(6) == 0 { r.below(300_000_000) } else { 0 },
                delay: d,
                wake: match r.below(3) { 0 => None, 1 => Some(0), _ => Some(r.below(500_000_000)) },
                id: id as i32,
            }
        }).collect()
    }

    #[derive(Clone, Copy, Default)]
    struct Ref { press: Option<(u64, u64, i32)>, started: bool }

    fn model_expire(m: &mut [Ref; 2], now: u64, out: &mut Vec<(usize, Gesture, i32)>) {
        for (b, r) in m.iter_mut().enumerate() {
            if let Some((t0, d, id)) = r.press {
                if !r.started && now >= t0 + d {
                    r.started = true;
                    out.push((b, Gesture::HoldStart, id));
                }
            }
        }
    }

    /// `prompt`: the thread wakes at every deadline before a later input.
    /// Returns the gestures (button, kind, id of the step the point came from) and an error.
    fn run(list: &[Step], prompt: bool) -> (Vec<(usize, Gesture, i32)>, Option<String>) {
        let base = Instant::now();
        let at = |t: u64| base + Duration::from_nanos(t);
        let mut machine = Machine::new();
        let mut m = [Ref::default(); 2];
        let mut clock = 1_000_000_000u64;
        let mut floor = [0u64; 2];
        let mut all: Vec<(usize, Gesture, i32)> = Vec::new();
        let mut open = [false; 2];
        let mut cancelled = [false; 2];
        let mut pressed: [Option<i32>; 2] = [None; 2];
        let mut last_time = 0u64;
        for step in list {
            clock += step.gap;
            let b = step.button;
            let mut t = clock;
            if step.change == ButtonChange::Down {
                t = clock.saturating_sub(step.back).max(if b < 2 { floor[b] } else { 0 });
            }
            let mut got = Vec::new();
            let mut want = Vec::new();
            let mut times = Vec::new();
            // thread wake-ups
            #[allow(clippy::while_let_loop)]
            loop {
                let Some(d) = machine.deadline() else { break };
                let dn = d.duration_since(base).as_nanos() as u64;
                if dn > clock { break; }
                let now = if prompt { dn } else {
                    let Some(extra) = step.wake else { break };
                    (dn + extra).min(clock)
                };
                got.extend(machine.expire(at(now)));
                times.resize(got.len(), now);
                model_expire(&mut m, now, &mut want);
                if machine.deadline().is_some_and(|next| next <= at(now)) {
                    return (all, Some("deadline not advanced after expire: busy loop".into()));
                }
                if !prompt { break; }
            }
            let input = ButtonInput { button: b, change: step.change, at: at(t), point: Point::new(step.id, -step.id), hold_delay: Duration::from_nanos(step.delay) };
            got.extend(machine.input(&input));
            times.resize(got.len(), t);
            if step.change == ButtonChange::Cancelled {
                if b < 2 {
                    if m[b].started { want.push((b, Gesture::HoldEnd, step.id)); }
                    m[b] = Ref::default();
                }
                model_expire(&mut m, t, &mut want);
            } else {
                model_expire(&mut m, t, &mut want);
                if b < 2 {
                    if step.change == ButtonChange::Down {
                        if m[b].press.is_none() { m[b] = Ref { press: Some((t, step.delay, step.id)), started: false }; }
                    } else {
                        if let Some((_, _, id)) = m[b].press {
                            want.push(if m[b].started { (b, Gesture::HoldEnd, step.id) } else { (b, Gesture::Tap, id) });
                        }
                        m[b] = Ref::default();
                    }
                }
            }
            if b < 2 { floor[b] = t; }
            let got_short: Vec<_> = got.iter().map(|e| (e.button, e.gesture, e.point.x)).collect();
            if got_short != want {
                return (all, Some(format!("machine {got_short:?} model {want:?} at step {step:?}")));
            }
            // invariants on the stream; time order holds for a thread on time and no backdated claims
            if prompt && list.iter().all(|s| s.back == 0) {
                for &time in &times {
                    if time < last_time { return (all, Some("events out of time order".into())); }
                    last_time = time;
                }
            }
            for &(eb, g, id) in &got_short {
                match g {
                    Gesture::HoldStart => {
                        if open[eb] || pressed[eb] != Some(id) || cancelled[eb] { return (all, Some(format!("bad HoldStart {eb}"))); }
                        open[eb] = true;
                        pressed[eb] = None;
                    }
                    Gesture::HoldEnd => {
                        if !open[eb] { return (all, Some(format!("HoldEnd without start {eb}"))); }
                        open[eb] = false;
                    }
                    Gesture::Tap => {
                        if open[eb] || pressed[eb] != Some(id) || cancelled[eb] { return (all, Some(format!("bad Tap {eb}"))); }
                        pressed[eb] = None;
                    }
                }
            }
            if b < 2 {
                match step.change {
                    ButtonChange::Down => { cancelled[b] = false; if !open[b] && pressed[b].is_none() { pressed[b] = Some(step.id); } }
                    ButtonChange::Cancelled => { cancelled[b] = true; pressed[b] = None; }
                    ButtonChange::Up => {}
                }
            }
            let expected_deadline = m.iter().filter(|r| !r.started).filter_map(|r| r.press.map(|(t0, d, _)| at(t0 + d))).min();
            if machine.deadline() != expected_deadline { return (all, Some("deadline differs".into())); }
            all.extend(got_short);
        }
        for e in machine.end_holds() {
            if !open[e.button] { return (all, Some("end_holds without start".into())); }
            open[e.button] = false;
            all.push((e.button, e.gesture, -1));
        }
        if open != [false; 2] { return (all, Some("hold left open after end_holds".into())); }
        (all, None)
    }

    fn shrink(mut list: Vec<Step>, fails: impl Fn(&[Step]) -> bool) -> Vec<Step> {
        let mut i = 0;
        while i < list.len() {
            let mut shorter = list.clone();
            let removed = shorter.remove(i);
            if let Some(next) = shorter.get_mut(i) { next.gap += removed.gap; }
            if fails(&shorter) { list = shorter; } else { i += 1; }
        }
        list
    }

    #[test]
    fn random_sequences_match_the_model() {
        for seed in 0..30_000u64 {
            let list = steps(&mut Rng::new(seed));
            for prompt in [false, true] {
                if run(&list, prompt).1.is_some() {
                    let small = shrink(list.clone(), |l| run(l, prompt).1.is_some());
                    panic!("seed {seed} prompt {prompt}: {:?}\n{small:#?}", run(&small, prompt).1);
                }
            }
        }
    }

    /// With a thread that wakes on time, a button's gestures do not depend on the other one.
    #[test]
    fn random_buttons_are_independent() {
        let gestures = |l: &[Step], b: usize| run(l, true).0.into_iter().filter(|e| e.0 == b && e.2 >= 0).map(|e| (e.1, e.2)).collect::<Vec<_>>();
        let alone = |l: &[Step], b: usize| {
            // keep the other button's time passing
            let only: Vec<Step> = l.iter().map(|s| if s.button == b { *s } else { Step { button: 7, ..*s } }).collect();
            gestures(&only, b)
        };
        for seed in 0..15_000u64 {
            let list = steps(&mut Rng::new(seed));
            for b in 0..2 {
                if gestures(&list, b) != alone(&list, b) {
                    let small = shrink(list.clone(), |l| gestures(l, b) != alone(l, b));
                    panic!("seed {seed} button {b}: together {:?} alone {:?}\n{small:#?}", gestures(&small, b), alone(&small, b));
                }
            }
        }
    }

    fn input(button: usize, change: ButtonChange, hold_ms: u64) -> ButtonInput {
        ButtonInput { button, change, at: Instant::now(), point: Point::new(1, 2), hold_delay: Duration::from_millis(hold_ms) }
    }

    #[test]
    #[ignore = "sleeps for real; run by hand"]
    fn random_real_thread_balances_holds_through_drop() {
        let started = Instant::now();
        for seed in 0..400u64 {
            if started.elapsed() > Duration::from_secs(4) { println!("thread cases: {seed}"); break; }
            let mut r = Rng::new(seed);
            let log: Arc<Mutex<Vec<(usize, Gesture)>>> = Arc::default();
            let sink = Arc::clone(&log);
            let mut slow = Rng::new(seed + 1000);
            let gestures = ButtonGestures::start(Box::new(move |e| {
                sink.lock().unwrap().push((e.button, e.gesture));
                if slow.below(3) == 0 { thread::sleep(Duration::from_millis(slow.below(11))); }
            })).unwrap();
            let mut downs = [0usize; 2];
            for _ in 0..(1 + r.below(8)) {
                let button = r.below(2) as usize;
                let change = match r.below(10) { 0..=4 => ButtonChange::Down, 5..=8 => ButtonChange::Up, _ => ButtonChange::Cancelled };
                if change == ButtonChange::Down { downs[button] += 1; }
                gestures.send(input(button, change, 5 + r.below(16)));
                if r.below(2) == 0 { thread::sleep(Duration::from_millis(r.below(25))); }
            }
            drop(gestures);
            let events = log.lock().unwrap().clone();
            assert_eq!(Arc::strong_count(&log), 1, "seed {seed}: handler outlived the drop");
            for (b, &downs) in downs.iter().enumerate() {
                let mut open = false;
                let mut presses = 0;
                for &(eb, g) in &events {
                    if eb != b { continue; }
                    match g {
                        Gesture::HoldStart => { assert!(!open, "seed {seed}: {events:?}"); open = true; presses += 1; }
                        Gesture::HoldEnd => { assert!(open, "seed {seed}: {events:?}"); open = false; }
                        Gesture::Tap => { assert!(!open, "seed {seed}: {events:?}"); presses += 1; }
                    }
                }
                assert!(!open, "seed {seed}: hold left after drop {events:?}");
                assert!(presses <= downs, "seed {seed}: more gestures than presses {events:?}");
            }
        }
    }

    #[test]
    #[ignore = "sleeps for real; run by hand"]
    fn what_drop_does_with_queued_inputs_behind_a_slow_handler() {
        let log: Arc<Mutex<Vec<Gesture>>> = Arc::default();
        let sink = Arc::clone(&log);
        let gestures = ButtonGestures::start(Box::new(move |e| {
            sink.lock().unwrap().push(e.gesture);
            thread::sleep(Duration::from_millis(40));
        })).unwrap();
        for change in [ButtonChange::Down, ButtonChange::Up, ButtonChange::Down, ButtonChange::Up, ButtonChange::Down] {
            gestures.send(input(0, change, 10));
        }
        thread::sleep(Duration::from_millis(20));
        drop(gestures);
        // Queued taps still fire; the last press, never released, is at most a hold that ends.
        let events = log.lock().unwrap().clone();
        println!("queued at drop gave {events:?}");
        assert_eq!(&events[..2], &[Gesture::Tap, Gesture::Tap]);
        assert!(events.len() == 2 || events[2..] == [Gesture::HoldStart, Gesture::HoldEnd], "{events:?}");
    }

    #[test]
    #[ignore = "sleeps for real; run by hand"]
    fn a_panic_in_the_handler_drops_what_the_handler_holds() {
        struct Held(Arc<Mutex<bool>>);
        impl Drop for Held { fn drop(&mut self) { *self.0.lock().unwrap() = true; } }
        let released = Arc::new(Mutex::new(false));
        let held = Held(Arc::clone(&released));
        let gestures = ButtonGestures::start(Box::new(move |_| {
            let _keep = &held;
            panic!("handler panic on purpose");
        })).unwrap();
        gestures.send(input(0, ButtonChange::Down, 5));
        thread::sleep(Duration::from_millis(100));
        assert!(*released.lock().unwrap(), "the held chord stays");
        gestures.send(input(0, ButtonChange::Up, 5));
        drop(gestures);
    }
}
