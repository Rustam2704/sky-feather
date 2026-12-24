using System.Text.Json;

namespace SkyFeather.Pens;

/// <summary>A profile file that was found and is not used, why, and whether it is the person's own.</summary>
public sealed record ProfileRefusal(string File, string Reason, bool PersonsOwn);

/// <summary>
/// Our own hand-tuned pen profiles, taking priority over the OTD database. Each
/// profile is a JSON file in the <c>Profiles/</c> folder next to the exe, loaded
/// from disk at runtime, so adding or tuning a stylus is a file edit — no rebuild.
/// A file there is a shipped one only while its bytes equal a profile the build
/// embedded; any other, and every file in the data folder, is the person's own.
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

    /// <summary>The keywords whose profile is a file of the person's own, not a shipped one.</summary>
    public static readonly IReadOnlySet<string> PersonsOwn;

    /// <summary>A layout to start the reader with before the active pen is
    /// resolved. Just needs to be non-null; the real one is set on connect.</summary>
    public static readonly PenReportLayout DefaultLayout;

    /// <summary>The profile files that were found and are not used, in the order met.</summary>
    public static readonly IReadOnlyList<ProfileRefusal> Refused;

    static KnownPenProfiles()
    {
        var caps = new Dictionary<string, PenCapabilities>(StringComparer.OrdinalIgnoreCase);
        var layouts = new Dictionary<string, PenReportLayout>(StringComparer.OrdinalIgnoreCase);

        var refused = new List<ProfileRefusal>();
        var own = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var (profile, eraserMask, personsOwn) in LoadProfiles(refused))
        {
            if (personsOwn) own.Add(profile.PathKeyword);
            // Problem has refused a profile without one of these numbers.
            var maxPressure = profile.MaxPressure.GetValueOrDefault();
            caps[profile.PathKeyword] = new PenCapabilities(
                profile.Name, profile.ButtonCount.GetValueOrDefault(), profile.MaxX, profile.MaxY, maxPressure, PenProfileSource.Builtin);

            var r = profile.Report;
            layouts[profile.PathKeyword] = new PenReportLayout(
                r.ReportId.GetValueOrDefault(), r.StatusByteOffset, r.Button0Mask.GetValueOrDefault(),
                r.Button1Mask.GetValueOrDefault(), r.TipMask.GetValueOrDefault(),
                r.XOffset, r.YOffset, profile.MaxX, profile.MaxY, r.PressureOffset, maxPressure, r.InRangeMask,
                eraserMask);
        }

        ByPathKeyword = caps;
        LayoutByPathKeyword = layouts;
        PersonsOwn = own;
        // Complete only here: the loader is lazy and adds to it while the loop above runs.
        Refused = refused;
        DefaultLayout = layouts.Values.FirstOrDefault()
            ?? new PenReportLayout(0, 1, 0, 0, 0, 2, 4, 1, 1, -1, 0);
    }

    private sealed record LoadedProfile(DeviceProfileDto Profile, byte EraserMask, bool PersonsOwn);

    // A later profile with the same keyword replaces an earlier one, so the order is: the shipped
    // ones, then the person's beside the exe whatever their file names (a shipped file met after one
    // would win while the keyword stays in PersonsOwn), then the data folder, which also survives
    // an update.
    private static IEnumerable<LoadedProfile> LoadProfiles(List<ProfileRefusal> refused) =>
        LoadProfilesFrom(AppPaths.ProfilesDirectory, besideExe: true, refused)
            .OrderBy(p => p.PersonsOwn)
            .Concat(LoadProfilesFrom(AppPaths.UserProfilesDirectory, besideExe: false, refused));

    private static IEnumerable<LoadedProfile> LoadProfilesFrom(
        string directory, bool besideExe, List<ProfileRefusal> refused)
    {
        var options = new JsonSerializerOptions { PropertyNameCaseInsensitive = true };
        if (!Directory.Exists(directory))
        {
            // The folder beside the exe must be there; the user one is optional.
            if (besideExe) Log.Write("PROFILE", $"Profiles folder not found: {directory}");
            yield break;
        }
        // The folder alone does not tell: the person may have put a file of their own beside the exe.
        var shipped = besideExe ? EmbeddedProfiles() : [];
        foreach (var file in Directory.EnumerateFiles(directory, "*.json"))
        {
            LoadedProfile? loaded = null;
            // A file that cannot be read is not known to be a shipped one.
            var personsOwn = true;
            try
            {
                var bytes = File.ReadAllBytes(file);
                personsOwn = !shipped.Any(embedded => bytes.AsSpan().SequenceEqual(embedded));
                // Decoded as File.ReadAllText does it, which honours a byte order mark.
                using var reader = new StreamReader(new MemoryStream(bytes));
                var dto = JsonSerializer.Deserialize<DeviceProfileDto>(reader.ReadToEnd(), options);
                if (Problem(dto) is { } problem)
                {
                    Log.Write("PROFILE", $"Profile {file} is not used: {problem}");
                    refused.Add(new ProfileRefusal(file, problem, personsOwn));
                }
                else
                {
                    loaded = new LoadedProfile(dto!, EraserMaskOf(file, dto!.Report), personsOwn);
                }
            }
            catch (Exception ex)
            {
                Log.Write("PROFILE", $"Failed to load profile {file}", ex);
                refused.Add(new ProfileRefusal(file, ex.Message, personsOwn));
            }
            if (loaded is not null) yield return loaded;
        }
    }

    private static List<byte[]> EmbeddedProfiles()
    {
        var assembly = typeof(KnownPenProfiles).Assembly;
        var profiles = new List<byte[]>();
        foreach (var name in assembly.GetManifestResourceNames())
        {
            if (!name.StartsWith("Profiles/", StringComparison.Ordinal)) continue;
            using var stream = assembly.GetManifestResourceStream(name)!;
            using var bytes = new MemoryStream();
            stream.CopyTo(bytes);
            profiles.Add(bytes.ToArray());
        }
        return profiles;
    }

    // eraserMask is optional and newer than the other fields: a bad one is dropped by itself, the rest
    // of the profile still works. A bit of a side button or of the range flag would count as a touch.
    private static byte EraserMaskOf(string file, DeviceReportDto report)
    {
        var value = report.EraserMask;
        if (value.ValueKind == JsonValueKind.Undefined) return 0;
        string why;
        if (value.ValueKind != JsonValueKind.Number || !value.TryGetByte(out var mask))
            why = "it is not a whole number from 0 to 255";
        else if ((mask & (report.Button0Mask.GetValueOrDefault() | report.Button1Mask.GetValueOrDefault()
                     | report.InRangeMask)) != 0)
            why = "it shares a bit with button0Mask, button1Mask or inRangeMask";
        else
            return mask;
        Log.Write("PROFILE", $"Profile {file}: eraserMask {value.GetRawText()} is not used: {why}");
        return 0;
    }

    // A profile's numbers become report indexes, bit masks and divisors, and its keyword
    // selects which devices are read. It also replaces the shipped profile of the same
    // pen, so one that cannot be right must not get through. A field that is missing
    // from the file is null or 0 here.
    private static string? Problem(DeviceProfileDto? profile)
    {
        // No HID report is longer than this many bytes.
        const int maxOffset = 4096;
        if (profile is null) return "the file is empty";
        if (string.IsNullOrWhiteSpace(profile.Name)) return "name is missing";
        if (profile.PathKeyword is not { } keyword || keyword.Trim().Length < 3)
            return "pathKeyword must be at least 3 characters (an empty one would match every device)";
        if (profile.ButtonCount is null) return "buttonCount is missing";
        if (profile.MaxX <= 0 || profile.MaxY <= 0 || profile.MaxPressure is null or < 0)
            return "maxX and maxY must be positive, maxPressure not negative";
        if (profile.Report is not { } report) return "report is missing";
        if (report.ReportId is null) return "reportId is missing";
        if (report.Button0Mask is null || report.Button1Mask is null) return "button0Mask or button1Mask is missing";
        if (report.TipMask is null or 0) return "tipMask is missing or 0: the menu must know when the pen touches the screen";
        // Byte 0 is the report id, so data starts at 1.
        foreach (var offset in new[] { report.StatusByteOffset, report.XOffset, report.YOffset })
            if (offset is < 1 or >= maxOffset) return $"offset {offset} is outside 1..{maxOffset}";
        if (report.PressureOffset is < -1 or 0 or >= maxOffset)
            return $"pressureOffset {report.PressureOffset} is neither -1 nor inside 1..{maxOffset}";
        return null;
    }
}
