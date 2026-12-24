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
    private static readonly TimeSpan SilenceLimit = TimeSpan.FromSeconds(60);
    // The repository archive is a few megabytes: a wrong response must not grow the process without bound.
    private const long MaxArchiveBytes = 256L * 1024 * 1024;
    // A real configuration is a few KB with a few identifiers; one file must not fill the memory either.
    private const int MaxConfigBytes = 1024 * 1024;
    private const int MaxIdentifiersPerFile = 256;

    public async Task<OtdProfileIndex> SyncAsync(IProgress<string>? progress, CancellationToken token)
    {
        progress?.Report(SkyFeather.Localization.T("SyncDownloading"));
        using var archive = await DownloadArchiveAsync(token).ConfigureAwait(false);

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
            if (entry.Length > MaxConfigBytes)
                throw new InvalidDataException("A tablet configuration file is larger than 1 MB.");

            using var reader = new StreamReader(entry.DataStream, System.Text.Encoding.UTF8, true, 1024, leaveOpen: true);
            var json = reader.ReadToEnd();
            List<OtdPenProfile> profiles;
            // One more than allowed is enough to tell: the parser is lazy.
            try { profiles = ParseConfig(json).Take(MaxIdentifiersPerFile + 1).ToList(); }
            catch (InvalidOperationException ex)
            {
                // Valid JSON of an unexpected shape: that one file is lost, not the whole sync.
                Log.Write("OTD", $"Skipped {name}", ex);
                continue;
            }
            if (profiles.Count > MaxIdentifiersPerFile)
                throw new InvalidDataException(
                    $"A tablet configuration lists more than {MaxIdentifiersPerFile} devices.");
            foreach (var profile in profiles)
            {
                if (seen.Add((profile.VendorId, profile.ProductId)))
                {
                    index.Profiles.Add(profile);
                    // Stop here, not after the whole archive: the list must not keep growing.
                    if (index.Profiles.Count > OtdProfileIndex.MaxProfiles)
                        throw new InvalidDataException(
                            $"The tablet database has more than {OtdProfileIndex.MaxProfiles} profiles.");
                    if (++count % 25 == 0) progress?.Report(string.Format(SkyFeather.Localization.T("SyncProcessed"), count));
                }
            }
        }

        // Not an update (the repository layout changed, or this was not the repository): the index
        // on disk stays as it is.
        if (index.Profiles.Count == 0)
            throw new InvalidDataException("No tablet configurations found in the downloaded archive.");

        // Refused as a whole, never cut: the index on disk stays as it is.
        index.CheckLimits();
        index.Profiles.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
        index.Save();
        progress?.Report(string.Format(SkyFeather.Localization.T("SyncComplete"), index.Profiles.Count));
        Log.Write("OTD", $"Sync complete: {index.Profiles.Count} profiles");
        return index;
    }

    // Decompresses the whole archive into memory first. TarReader misparses headers when driven
    // asynchronously over GitHub's non-seekable network stream; a seekable MemoryStream read
    // synchronously is reliable.
    private static async Task<MemoryStream> DownloadArchiveAsync(CancellationToken token)
    {
        // HttpClient.Timeout stops counting at the headers, so a stalled body would never end:
        // a limit of our own on silence replaces it, so a slow link that still delivers is not cut off.
        using var http = new HttpClient { Timeout = Timeout.InfiniteTimeSpan };
        http.DefaultRequestHeaders.UserAgent.ParseAdd("PenMenu/1.0");
        using var silence = CancellationTokenSource.CreateLinkedTokenSource(token);
        silence.CancelAfter(SilenceLimit);

        var archive = new MemoryStream();
        try
        {
            await using var network = await http.GetStreamAsync(TarballUrl, silence.Token).ConfigureAwait(false);
            await using var gzip = new GZipStream(network, CompressionMode.Decompress);
            var buffer = new byte[81920];
            int read;
            while ((read = await gzip.ReadAsync(buffer, silence.Token).ConfigureAwait(false)) > 0)
            {
                silence.CancelAfter(SilenceLimit);
                if (archive.Length + read > MaxArchiveBytes)
                    throw new InvalidDataException("The downloaded archive is larger than 256 MB.");
                archive.Write(buffer, 0, read);
            }
        }
        catch (OperationCanceledException ex) when (!token.IsCancellationRequested)
        {
            throw new TimeoutException(
                "No data arrived for 60 seconds. Check the connection and try again.", ex);
        }
        archive.Position = 0;
        return archive;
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
