namespace SkyFeather.Pens;

/// <summary>What a device's report descriptor declares as its logical maxima; 0 = it declares none.</summary>
public readonly record struct DeclaredRange(int MaxX, int MaxY, int MaxPressure);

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
    byte InRangeMask = 0,
    byte EraserMask = 0)
{
    // Some pens report a touch with a side button held by the eraser bit instead of the tip bit.
    public bool IsTouch(int bits) => (bits & (TipMask | EraserMask)) != 0;

    // A profile is chosen by a controller name that machines with different digitizers share, so
    // the range the device itself declares wins. A 16-bit 0xFFFF arrives as -1 on Windows: none.
    public PenReportLayout WithRange(DeclaredRange declared) => this with
    {
        MaxX = declared.MaxX > 0 ? declared.MaxX : MaxX,
        MaxY = declared.MaxY > 0 ? declared.MaxY : MaxY,
        MaxPressure = declared.MaxPressure > 0 ? declared.MaxPressure : MaxPressure,
    };
}

/// <summary>Pairs a device-path keyword (which raw-input device to accept) with
/// the report layout to parse it by.</summary>
public sealed record PenInputBinding(string DeviceKeyword, PenReportLayout Layout);
