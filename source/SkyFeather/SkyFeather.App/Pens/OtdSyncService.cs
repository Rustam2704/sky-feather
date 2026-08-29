using System.Formats.Tar;
using System.IO.Compression;
using System.Net.Http;
using System.Text.Json;

namespace SkyFeather.Pens;

/// <summary>
/// Downloads the OpenTabletDriver configuration set and distils it into a
/// <see cref="OtdProfileIndex"/>. Only a handful of metadata fields are kept per
/// device; OTD's own runtime, parsers and init reports are ignored entirely.
///
/// The whole repository is pulled once as a gzip tarball (a few MB) rather than
/// fetching 350+ files individually, then only the configuration JSONs are read
/// out of it.
/// </summary>
public sealed class OtdSyncService
{
    // codeload serves the branch as a .tar.gz; the archive root is
    // "OpenTabletDriver-master/…".
    private const string TarballUrl =
        "https://codeload.github.com/OpenTabletDriver/OpenTabletDriver/tar.gz/refs/heads/master";
    private const string ConfigMarker = "/OpenTabletDriver.Configurations/Configurations/";

    public async Task<OtdProfileIndex> SyncAsync(IProgress<string>? progress, CancellationToken token)
    {
        progress?.Report(SkyFeather.Localization.T("SyncDownloading"));
        using var http = new HttpClient { Timeout = TimeSpan.FromMinutes(3) };
        http.DefaultRequestHeaders.UserAgent.ParseAdd("PenMenu/1.0");

        // Decompress the whole archive into memory first. TarReader misparses
        // headers when driven asynchronously over GitHub's non-seekable network
        // stream; a seekable MemoryStream read synchronously is reliable.
        using var archive = new MemoryStream();
        await using (var network = await http.GetStreamAsync(TarballUrl, token).ConfigureAwait(false))
        await using (var gzip = new GZipStream(network, CompressionMode.Decompress))
            await gzip.CopyToAsync(archive, token).ConfigureAwait(false);
        archive.Position = 0;

        progress?.Report(SkyFeather.Localization.T("SyncParsing"));
        using var tar = new TarReader(archive);

        var index = new OtdProfileIndex { Updated = DateTimeOffset.Now, SourceVersion = "master" };
        var seen = new HashSet<(int, int)>();
        var count = 0;

        while (tar.GetNextEntry() is { } entry)
        {
            if (entry.EntryType is not (TarEntryType.RegularFile or TarEntryType.V7RegularFile)) continue;
            var name = entry.Name.Replace('\\', '/');
            if (!name.Contains(ConfigMarker, StringComparison.OrdinalIgnoreCase) ||
                !name.EndsWith(".json", StringComparison.OrdinalIgnoreCase)) continue;
            if (entry.DataStream is null) continue;

            using var reader = new StreamReader(entry.DataStream, System.Text.Encoding.UTF8, true, 1024, leaveOpen: true);
            var json = reader.ReadToEnd();
            foreach (var profile in ParseConfig(json))
            {
                if (seen.Add((profile.VendorId, profile.ProductId)))
                {
                    index.Profiles.Add(profile);
                    if (++count % 25 == 0) progress?.Report(string.Format(SkyFeather.Localization.T("SyncProcessed"), count));
                }
            }
        }

        index.Profiles.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
        index.Save();
        progress?.Report(string.Format(SkyFeather.Localization.T("SyncComplete"), index.Profiles.Count));
        Log.Write("OTD", $"Sync complete: {index.Profiles.Count} profiles");
        return index;
    }

    // One OTD config can list several DigitizerIdentifiers (several VID/PID); we
    // emit one profile per identifier so lookup by either pair works.
    private static IEnumerable<OtdPenProfile> ParseConfig(string json)
    {
        JsonDocument doc;
        try { doc = JsonDocument.Parse(json); }
        catch { yield break; }

        using (doc)
        {
            var root = doc.RootElement;
            var name = root.TryGetProperty("Name", out var n) ? n.GetString() ?? "" : "";

            int buttonCount = 0, maxX = 0, maxY = 0, maxPressure = 0;
            if (root.TryGetProperty("Specifications", out var spec))
            {
                if (spec.TryGetProperty("Pen", out var pen))
                {
                    buttonCount = ReadInt(pen, "ButtonCount");
                    maxPressure = ReadInt(pen, "MaxPressure");
                }
                if (spec.TryGetProperty("Digitizer", out var dig))
                {
                    maxX = ReadInt(dig, "MaxX");
                    maxY = ReadInt(dig, "MaxY");
                }
            }

            if (!root.TryGetProperty("DigitizerIdentifiers", out var ids) ||
                ids.ValueKind != JsonValueKind.Array) yield break;

            foreach (var id in ids.EnumerateArray())
            {
                var vid = ReadInt(id, "VendorID");
                var pid = ReadInt(id, "ProductID");
                if (vid == 0 && pid == 0) continue;
                yield return new OtdPenProfile(vid, pid, name, buttonCount, maxX, maxY, maxPressure);
            }
        }
    }

    private static int ReadInt(JsonElement element, string property) =>
        element.TryGetProperty(property, out var v) && v.ValueKind == JsonValueKind.Number && v.TryGetInt32(out var i)
            ? i : 0;
}
