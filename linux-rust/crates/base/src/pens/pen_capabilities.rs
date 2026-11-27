//! Translation of `Pens/PenCapabilities.cs`.

/// Where a resolved capability set came from, best → weakest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenProfileSource {
    /// Our own hand-tuned profile (quirks handled).
    Builtin,
    /// Synced OpenTabletDriver metadata.
    Otd,
    /// Read live from the device's HID descriptor.
    Generic,
    /// Unidentified — "bold" best-effort defaults.
    Unknown,
}

/// The pen-independent facts the rest of the app needs: how many side buttons
/// exist, the coordinate/pressure ranges, and a display name.
#[derive(Debug, Clone, PartialEq)]
pub struct PenCapabilities {
    pub name: String,
    pub button_count: i32,
    pub max_x: i32,
    pub max_y: i32,
    pub max_pressure: i32,
    pub source: PenProfileSource,
}

impl PenCapabilities {
    pub fn new(name: impl Into<String>, button_count: i32, max_x: i32, max_y: i32, max_pressure: i32, source: PenProfileSource) -> Self {
        Self { name: name.into(), button_count, max_x, max_y, max_pressure, source }
    }
}
