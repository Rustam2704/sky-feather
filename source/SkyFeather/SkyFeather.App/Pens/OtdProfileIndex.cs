using System.Text.Json;
using System.Text.Json.Serialization;

namespace SkyFeather.Pens;

/// <summary>
/// One pen's metadata distilled from an OpenTabletDriver configuration. We keep
/// only identity + capabilities — never OTD's report parsers or init reports,
/// because Pen Menu reads the device generically through the OS (coexistence
/// mode), not by taking it over the way OTD does.
/// </summary>
public sealed record OtdPenProfile(
    int VendorId,
    int ProductId,
    string Name,
    int ButtonCount,
    int MaxX,
    int MaxY,
    int MaxPressure);

/// <summary>
/// The compact, on-disk index built from an OTD sync: a flat list of
/// <see cref="OtdPenProfile"/> plus a version stamp. Loading it is cheap (tens of
/// KB) and lookup is O(1) by VID/PID, so startup never scans the 350+ source
/// JSONs — it reads this one file.
/// </summary>
public sealed class OtdProfileIndex
{
    public string? SourceVersion { get; set; }
    public DateTimeOffset? Updated { get; set; }
    public List<OtdPenProfile> Profiles { get; set; } = [];

    // What an index may be: the downloaded data is not trusted, and every start reads the saved file before the
    // main window is up.
    public const int MaxProfiles = 5000;
    public const int MaxNameLength = 128;
    // A real index has several hundred profiles and is tens of KB. The largest one within the two limits above
    // fits, also with every character escaped as \uXXXX.
    private const int MaxFileBytes = 8 * 1024 * 1024;

    [JsonIgnore] private Dictionary<(int, int), OtdPenProfile>? _byId;

    public static string Directory => AppPaths.PensDirectory;
    public static string IndexFile => Path.Combine(Directory, "otd-index.json");

    private static readonly JsonSerializerOptions JsonOptions =
        new() { WriteIndented = false, DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull };

    public OtdPenProfile? Find(int vendorId, int productId)
    {
        _byId ??= BuildLookup();
        return _byId.TryGetValue((vendorId, productId), out var p) ? p : null;
    }

    private Dictionary<(int, int), OtdPenProfile> BuildLookup()
    {
        var map = new Dictionary<(int, int), OtdPenProfile>();
        foreach (var p in Profiles) map[(p.VendorId, p.ProductId)] = p;
        return map;
    }

    public static OtdProfileIndex Load()
    {
        try
        {
            if (File.Exists(IndexFile))
            {
                // Before reading, so an oversized file costs no memory and no time.
                if (new FileInfo(IndexFile).Length > MaxFileBytes)
                    throw new InvalidDataException("The profile index file is larger than 8 MB.");
                var index = JsonSerializer.Deserialize<OtdProfileIndex>(File.ReadAllText(IndexFile), JsonOptions);
                if (index is not null)
                {
                    index.CheckLimits();
                    return index;
                }
            }
        }
        catch (Exception ex)
        {
            Log.Write("OTD", "Failed to load profile index; using empty", ex);
        }
        return new OtdProfileIndex();
    }

    public void CheckLimits()
    {
        if (Profiles is null) throw new InvalidDataException("The tablet database has no profile list.");
        if (Profiles.Count > MaxProfiles)
            throw new InvalidDataException($"The tablet database has more than {MaxProfiles} profiles.");
        foreach (var p in Profiles)
        {
            if (p?.Name is null) throw new InvalidDataException("The tablet database has a profile without a name.");
            if (p.Name.Length > MaxNameLength)
                throw new InvalidDataException($"A tablet name is longer than {MaxNameLength} characters.");
        }
    }

    public void Save()
    {
        System.IO.Directory.CreateDirectory(Directory);
        var temporary = IndexFile + ".tmp";
        File.WriteAllText(temporary, JsonSerializer.Serialize(this, JsonOptions));
        File.Move(temporary, IndexFile, true);
        _byId = null;
    }
}
