namespace SkyFeather.Pens;

/// <summary>What a device's report descriptor declares as its logical maxima; 0 = it declares none.</summary>
public readonly record struct DeclaredRange(int MaxX, int MaxY, int MaxPressure)
{
    /// <summary>Whether the device declares a maximum that is not the profile's.</summary>
    public bool DiffersFrom(PenReportLayout profile) =>
        (MaxX > 0 && MaxX != profile.MaxX) || (MaxY > 0 && MaxY != profile.MaxY)
        || (MaxPressure > 0 && MaxPressure != profile.MaxPressure);
}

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

    // Whose X and Y range is used. A shipped profile is chosen by a controller name that machines
    // with different panels share, so the range the device itself declares wins over it. A profile
    // the person wrote says what they found on their own machine: its numbers stay, or there would
    // be no way to correct a device that declares a wrong range. The pressure maximum is the
    // profile's in both cases: it is the recorded reach of the pen, the device only declares how
    // much the field can carry, and no device was met that declares another one (the log line in
    // ConfigureActivePen shows it when one does). A 16-bit 0xFFFF arrives as -1 on Windows: none.
    public PenReportLayout WithRange(DeclaredRange declared, bool personsOwn) => personsOwn ? this : this with
    {
        MaxX = declared.MaxX > 0 ? declared.MaxX : MaxX,
        MaxY = declared.MaxY > 0 ? declared.MaxY : MaxY,
    };
}

/// <summary>Pairs a device-path keyword (which raw-input device to accept) with
/// the report layout to parse it by. Declared is what the device's own descriptor says
/// about the range, null if it says nothing for this report.</summary>
public sealed record PenInputBinding(string DeviceKeyword, PenReportLayout Layout, DeclaredRange? Declared = null);
