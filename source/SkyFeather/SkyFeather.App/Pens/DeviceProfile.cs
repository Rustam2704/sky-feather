namespace SkyFeather.Pens;

/// <summary>
/// A built-in pen profile as loaded from a bundled JSON file under
/// <c>Profiles/</c>. Adding support for another stylus is a new JSON file — no
/// code change. Mirrors the JSON shape one-to-one. A nullable number is one whose
/// absence could not be told from a 0: null means the file does not have it.
/// </summary>
public sealed record DeviceProfileDto(
    string Name,
    string PathKeyword,
    int? ButtonCount,
    int MaxX,
    int MaxY,
    int? MaxPressure,
    DeviceReportDto Report);

/// <summary>Byte layout of the device's input report (see <see cref="PenReportLayout"/>).</summary>
public sealed record DeviceReportDto(
    byte? ReportId,
    int StatusByteOffset,
    byte? Button0Mask,
    byte? Button1Mask,
    byte? TipMask,
    int XOffset,
    int YOffset,
    int PressureOffset,
    byte InRangeMask = 0,
    byte EraserMask = 0);
