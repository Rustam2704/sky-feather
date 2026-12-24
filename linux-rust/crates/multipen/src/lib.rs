//! Behaviour for one pen seen by several digitizers (one per screen).
//!
//! Only behaviour that has no meaning with a single digitizer lives here. Anything that also applies to one digitizer
//! belongs in sky-feather-input / sky-feather-radial / the app, so a fix there reaches every machine. Nothing here runs
//! on a machine with one digitizer.
//!
//! It detects the topology, chooses the screen-mapping policy for it and
//! arbitrates which digitizer owns the pen at the hinge.

use sky_feather_base::pens::{PenInputBinding, TabletId};
use sky_feather_input::pen_screen_mapper::Policy;
use sky_feather_input::raw_button_reader::DigitizerArbiter;
use std::collections::HashSet;

/// How many digitizers see the pen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topology {
    Single,
    /// The number of distinct digitizers, at least 2.
    Multi(usize),
}

/// The topology of the bound digitizers: 2 or more distinct ids are `Multi`.
pub fn topology(bindings: &[PenInputBinding]) -> Topology {
    let ids: HashSet<TabletId> = bindings.iter().map(|binding| binding.id).collect();
    match ids.len() {
        n if n >= 2 => Topology::Multi(n),
        _ => Topology::Single,
    }
}

/// The mapping policy for the topology. With several digitizers each one is built
/// into its screen: a missing output means the pen is on a dark panel, and an
/// unbound digitizer must not drive the panel until the compositor binds it.
pub fn policy(topology: Topology) -> Policy {
    match topology {
        Topology::Single => Policy::default(),
        Topology::Multi(_) => Policy { ignore_missing_output: true, ignore_unbound: true },
    }
}

/// The first digitizer that reports the pen in range owns it until it reports
/// out of range or is forgotten; the presses, taps, moves and live data of the
/// others are dropped.
#[derive(Debug, Default)]
pub struct HingeArbiter {
    owner: Option<TabletId>,
}

impl DigitizerArbiter for HingeArbiter {
    fn admit(&mut self, id: TabletId, in_range: Option<bool>) -> bool {
        match self.owner {
            Some(owner) if owner == id => {
                if in_range == Some(false) {
                    self.owner = None;
                }
                true
            }
            Some(_) => false,
            None => {
                if in_range == Some(true) {
                    self.owner = Some(id);
                }
                true
            }
        }
    }

    fn forget(&mut self, id: TabletId) {
        if self.owner == Some(id) {
            self.owner = None;
        }
    }

    fn owner(&self) -> Option<TabletId> {
        self.owner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_feather_base::pens::{PenCapabilities, PenProfileSource, PenReportLayout};
    use std::path::PathBuf;

    const A: TabletId = TabletId::new(0x04F3, 0x4063);
    const B: TabletId = TabletId::new(0x04F3, 0x4068);

    fn binding(id: TabletId, node: &str) -> PenInputBinding {
        PenInputBinding {
            device_keyword: format!("kw{}", id.product_id),
            id,
            capabilities: PenCapabilities::new("pen", 2, 0, 0, 0, PenProfileSource::Builtin),
            layout: PenReportLayout {
                report_id: 7,
                status_byte_offset: 1,
                button0_mask: 0x02,
                button1_mask: 0x04,
                tip_mask: 0x01,
                eraser_mask: 0,
                x_offset: 2,
                y_offset: 4,
                max_x: 20000.0,
                max_y: 6144.0,
                pressure_offset: None,
                max_pressure: 0,
                in_range_mask: 0x20,
            },
            nodes: vec![PathBuf::from(node)],
        }
    }

    #[test]
    fn topology_counts_distinct_digitizers() {
        assert_eq!(topology(&[]), Topology::Single);
        assert_eq!(topology(&[binding(A, "/dev/hidraw0")]), Topology::Single);
        // Two interfaces of one digitizer are still one digitizer.
        assert_eq!(topology(&[binding(A, "/dev/hidraw0"), binding(A, "/dev/hidraw1")]), Topology::Single);
        assert_eq!(topology(&[binding(A, "/dev/hidraw0"), binding(B, "/dev/hidraw1")]), Topology::Multi(2));
    }

    #[test]
    fn two_identical_digitizers_are_multi_and_arbitrated_as_two() {
        let twin = TabletId { instance: 1, ..A };
        assert_eq!(topology(&[binding(A, "/dev/hidraw0"), binding(twin, "/dev/hidraw1")]), Topology::Multi(2));
        let mut arbiter = HingeArbiter::default();
        assert!(arbiter.admit(A, Some(true)));
        assert!(!arbiter.admit(twin, Some(true)));
        assert_eq!(arbiter.owner, Some(A));
        // The twin leaving while it does not own the pen changes nothing; the owner leaving frees it.
        assert!(arbiter.admit(A, Some(false)));
        assert!(arbiter.admit(twin, Some(true)));
        assert_eq!(arbiter.owner, Some(twin));
    }

    #[test]
    fn policy_ignores_missing_and_unbound_only_with_several_digitizers() {
        assert_eq!(policy(Topology::Single), Policy::default());
        assert_eq!(policy(Topology::Multi(2)), Policy { ignore_missing_output: true, ignore_unbound: true });
    }

    #[test]
    fn first_in_range_digitizer_owns_until_it_leaves() {
        let mut arbiter = HingeArbiter::default();
        // A comes in range and owns the pen.
        assert!(arbiter.admit(A, Some(true)));
        assert_eq!(arbiter.owner, Some(A));
        // B comes in range while A owns: rejected, A keeps it.
        assert!(!arbiter.admit(B, Some(true)));
        assert_eq!(arbiter.owner, Some(A));
        // A report of A without range data passes.
        assert!(arbiter.admit(A, None));
        // A leaves: the owner is cleared, the leaving report passes.
        assert!(arbiter.admit(A, Some(false)));
        assert_eq!(arbiter.owner, None);
        // B comes in range and owns now.
        assert!(arbiter.admit(B, Some(true)));
        assert_eq!(arbiter.owner, Some(B));
        // A tap or press from A (not the owner) is rejected.
        assert!(!arbiter.admit(A, Some(true)));
        assert!(!arbiter.admit(A, None));
        // The seam tells the same: the owner after a report, nobody after it leaves or is forgotten.
        assert_eq!(arbiter.owner(), Some(B));
        assert!(arbiter.admit(B, Some(false)));
        assert_eq!(arbiter.owner(), None);
        assert!(arbiter.admit(A, Some(true)));
        assert_eq!(arbiter.owner(), Some(A));
        arbiter.forget(A);
        assert_eq!(arbiter.owner(), None);
    }

    #[test]
    fn nothing_to_arbitrate_without_an_in_range_report() {
        let mut arbiter = HingeArbiter::default();
        assert!(arbiter.admit(A, None));
        assert!(arbiter.admit(B, Some(false)));
        assert_eq!(arbiter.owner, None);
    }

    #[test]
    fn forgetting_the_owner_frees_the_pen() {
        let mut arbiter = HingeArbiter::default();
        assert!(arbiter.admit(A, Some(true)));
        // Forgetting another digitizer changes nothing.
        arbiter.forget(B);
        assert_eq!(arbiter.owner, Some(A));
        arbiter.forget(A);
        assert_eq!(arbiter.owner, None);
        assert!(arbiter.admit(B, Some(true)));
        assert_eq!(arbiter.owner, Some(B));
    }

    #[test]
    fn single_digitizer_is_never_rejected() {
        let mut arbiter = HingeArbiter::default();
        for in_range in [Some(true), None, Some(false), None, Some(true), Some(true), Some(false)] {
            assert!(arbiter.admit(A, in_range));
        }
    }
}
