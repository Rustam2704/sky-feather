namespace SkyFeather.Pens;

/// <summary>
/// How to read one digitizer input report: which report id carries the pen
/// state, where the status/button byte and X/Y live, which bits are the two side
/// buttons and the tip, and the logical X/Y range for screen mapping.
///
/// This replaces the constants that used to be hard-wired for the WACF2200, so
/// the reader is driven by the active pen's profile instead of one device.
/// </summary>
public sealed record PenReportLayout(
    byte ReportId,
    int StatusByteOffset,
    byte Button0Mask,
    byte Button1Mask,
    byte TipMask,
    int XOffset,
    int YOffset,
    double MaxX,
    double MaxY,
    int PressureOffset = -1,
    int MaxPressure = 0,
    byte InRangeMask = 0);

/// <summary>Pairs a device-path keyword (which raw-input device to accept) with
/// the report layout to parse it by.</summary>
public sealed record PenInputBinding(string DeviceKeyword, PenReportLayout Layout);
