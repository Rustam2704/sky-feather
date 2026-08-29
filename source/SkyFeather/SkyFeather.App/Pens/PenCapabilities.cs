namespace SkyFeather.Pens;

/// <summary>Where a resolved capability set came from, best → weakest.</summary>
public enum PenProfileSource
{
    Builtin, // our own hand-tuned profile (quirks handled)
    Otd,     // synced OpenTabletDriver metadata
    Generic, // read live from the device's HID descriptor
    Unknown  // unidentified — "bold" best-effort defaults
}

/// <summary>
/// The pen-independent facts the rest of the app needs: how many side buttons
/// exist, the coordinate/pressure ranges, and a display name. Everything above
/// the input layer consumes this and nothing device-specific.
/// </summary>
public sealed record PenCapabilities(
    string Name,
    int ButtonCount,
    int MaxX,
    int MaxY,
    int MaxPressure,
    PenProfileSource Source);
