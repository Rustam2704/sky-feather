namespace SkyFeather.Pens;

/// <summary>
/// Small helpers around the pen-profile database: the "offer sync on the very
/// first launch only" marker, and a shared handle to the loaded index.
/// </summary>
public static class PenDatabase
{
    private static string MarkerPath =>
        Path.Combine(OtdProfileIndex.Directory, "firstrun.done");

    /// <summary>True only until <see cref="MarkFirstRunDone"/> is called once —
    /// i.e. the genuine first launch after install, not later restarts.</summary>
    public static bool IsFirstRun => !File.Exists(MarkerPath);

    public static void MarkFirstRunDone()
    {
        try
        {
            Directory.CreateDirectory(OtdProfileIndex.Directory);
            File.WriteAllText(MarkerPath, DateTimeOffset.Now.ToString("O"));
        }
        catch (Exception ex)
        {
            Log.Write("OTD", "Failed to write first-run marker", ex);
        }
    }
}
