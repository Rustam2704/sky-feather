using System.Text.Json;

namespace SkyFeather.Pens;

/// <summary>
/// Our own hand-tuned pen profiles, taking priority over the OTD database. Each
/// profile is a bundled JSON file under <c>Profiles/</c> (embedded resource), so
/// adding a stylus is a new file, not a code change.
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

        foreach (var profile in LoadBundledProfiles())
        {
            caps[profile.PathKeyword] = new PenCapabilities(
                profile.Name, profile.ButtonCount, profile.MaxX, profile.MaxY, profile.MaxPressure, PenProfileSource.Builtin);

            var r = profile.Report;
            layouts[profile.PathKeyword] = new PenReportLayout(
                r.ReportId, r.StatusByteOffset, r.Button0Mask, r.Button1Mask, r.TipMask,
                r.XOffset, r.YOffset, profile.MaxX, profile.MaxY, r.PressureOffset, profile.MaxPressure);
        }

        ByPathKeyword = caps;
        LayoutByPathKeyword = layouts;
        DefaultLayout = layouts.Values.FirstOrDefault()
            ?? new PenReportLayout(0, 1, 0, 0, 0, 2, 4, 1, 1, -1, 0);
    }

    private static IEnumerable<DeviceProfileDto> LoadBundledProfiles()
    {
        var options = new JsonSerializerOptions { PropertyNameCaseInsensitive = true };
        var assembly = typeof(KnownPenProfiles).Assembly;
        foreach (var name in assembly.GetManifestResourceNames())
        {
            if (!name.Contains(".Profiles.", StringComparison.Ordinal) ||
                !name.EndsWith(".json", StringComparison.OrdinalIgnoreCase)) continue;

            DeviceProfileDto? dto = null;
            try
            {
                using var stream = assembly.GetManifestResourceStream(name);
                if (stream is not null) dto = JsonSerializer.Deserialize<DeviceProfileDto>(stream, options);
            }
            catch (Exception ex)
            {
                Log.Write("PROFILE", $"Failed to load bundled profile {name}", ex);
            }
            if (dto is not null) yield return dto;
        }
    }
}
