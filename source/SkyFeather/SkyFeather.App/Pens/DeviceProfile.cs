using System.Text.Json;

namespace SkyFeather.Pens;

/// <summary>
/// A pen profile as loaded from a JSON file in a <c>Profiles/</c> folder,
/// shipped or the person's own. Adding support for another stylus is a new JSON file — no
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
    // Read raw: a typed byte would make the deserializer refuse the whole file over this optional
    // field. Undefined = the file does not have it.
    JsonElement EraserMask = default);
