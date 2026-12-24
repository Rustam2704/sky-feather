using System.Text.Json;

namespace SkyFeather.Pens;

/// <summary>
/// Our own hand-tuned pen profiles, taking priority over the OTD database. Each
/// profile is a JSON file in the <c>Profiles/</c> folder next to the exe, loaded
/// from disk at runtime, so adding or tuning a stylus is a file edit — no rebuild.
///
/// Integrated AES/I2C pens (like the WACF2200) are not enumerated with a normal
/// VID/PID — their hardware id is a bare name — so profiles are matched by a
/// substring of the device path. That also lets one profile pin a device quirk:
/// the WACF2200's lower button rides the Invert bit, which generic discovery
/// would misread as "pen inverted".
/// </summary>
public static class KnownPenProfiles
{
    /// <summary>Hand-tuned profiles keyed by VID/PID, for USB pens that expose them.</summary>
    public static readonly IReadOnlyDictionary<(int Vid, int Pid), PenCapabilities> Profiles =
        new Dictionary<(int, int), PenCapabilities>();

    /// <summary>Capabilities keyed by a substring of the device path.</summary>
    public static readonly IReadOnlyDictionary<string, PenCapabilities> ByPathKeyword;

    /// <summary>Input report layouts keyed by device-path keyword. Only devices
    /// with an entry here can have their buttons captured.</summary>
    public static readonly IReadOnlyDictionary<string, PenReportLayout> LayoutByPathKeyword;

    /// <summary>A layout to start the reader with before the active pen is
    /// resolved. Just needs to be non-null; the real one is set on connect.</summary>
    public static readonly PenReportLayout DefaultLayout;

    static KnownPenProfiles()
    {
        var caps = new Dictionary<string, PenCapabilities>(StringComparer.OrdinalIgnoreCase);
        var layouts = new Dictionary<string, PenReportLayout>(StringComparer.OrdinalIgnoreCase);

        foreach (var profile in LoadProfiles())
        {
            caps[profile.PathKeyword] = new PenCapabilities(
                profile.Name, profile.ButtonCount, profile.MaxX, profile.MaxY, profile.MaxPressure, PenProfileSource.Builtin);

            var r = profile.Report;
            layouts[profile.PathKeyword] = new PenReportLayout(
                r.ReportId, r.StatusByteOffset, r.Button0Mask, r.Button1Mask, r.TipMask,
                r.XOffset, r.YOffset, profile.MaxX, profile.MaxY, r.PressureOffset, profile.MaxPressure, r.InRangeMask);
        }

        ByPathKeyword = caps;
        LayoutByPathKeyword = layouts;
        DefaultLayout = layouts.Values.FirstOrDefault()
            ?? new PenReportLayout(0, 1, 0, 0, 0, 2, 4, 1, 1, -1, 0);
    }

    // Shipped profiles first, then the user's. A user profile with the same
    // keyword overwrites the bundled one, and because it lives outside the
    // installation folder it also survives an update.
    private static IEnumerable<DeviceProfileDto> LoadProfiles()
    {
        foreach (var profile in LoadProfilesFrom(AppPaths.ProfilesDirectory, shipped: true))
            yield return profile;
        foreach (var profile in LoadProfilesFrom(AppPaths.UserProfilesDirectory, shipped: false))
            yield return profile;
    }

    private static IEnumerable<DeviceProfileDto> LoadProfilesFrom(string directory, bool shipped)
    {
        var options = new JsonSerializerOptions { PropertyNameCaseInsensitive = true };
        if (!Directory.Exists(directory))
        {
            // The shipped folder must be there; the user one is optional.
            if (shipped) Log.Write("PROFILE", $"Profiles folder not found: {directory}");
            yield break;
        }
        foreach (var file in Directory.EnumerateFiles(directory, "*.json"))
        {
            DeviceProfileDto? dto = null;
            try
            {
                dto = JsonSerializer.Deserialize<DeviceProfileDto>(File.ReadAllText(file), options);
                if (Problem(dto) is { } problem)
                {
                    Log.Write("PROFILE", $"Profile {file} is not used: {problem}");
                    dto = null;
                }
            }
            catch (Exception ex)
            {
                Log.Write("PROFILE", $"Failed to load profile {file}", ex);
            }
            if (dto is not null) yield return dto;
        }
    }

    // A profile's numbers become report indexes and divisors, and its keyword selects
    // which devices are read. A field that is missing from the file is null or 0 here.
    private static string? Problem(DeviceProfileDto? profile)
    {
        // No HID report is longer than this many bytes.
        const int maxOffset = 4096;
        if (profile is null) return "the file is empty";
        if (string.IsNullOrWhiteSpace(profile.Name)) return "name is missing";
        if (profile.PathKeyword is not { } keyword || keyword.Trim().Length < 3)
            return "pathKeyword must be at least 3 characters (an empty one would match every device)";
        if (profile.MaxX <= 0 || profile.MaxY <= 0 || profile.MaxPressure < 0)
            return "maxX and maxY must be positive, maxPressure not negative";
        if (profile.Report is not { } report) return "report is missing";
        // Byte 0 is the report id, so data starts at 1.
        foreach (var offset in new[] { report.StatusByteOffset, report.XOffset, report.YOffset })
            if (offset is < 1 or >= maxOffset) return $"offset {offset} is outside 1..{maxOffset}";
        if (report.PressureOffset is < -1 or 0 or >= maxOffset)
            return $"pressureOffset {report.PressureOffset} is neither -1 nor inside 1..{maxOffset}";
        return null;
    }
}
