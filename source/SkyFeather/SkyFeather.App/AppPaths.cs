namespace SkyFeather;

/// <summary>
/// Every on-disk location the app uses, in one place, so the app-name folder is
/// not spelled out in several files.
/// </summary>
internal static class AppPaths
{
    /// <summary>
    /// %APPDATA%\SkyFeather. Not under %LOCALAPPDATA%: Velopack installs into
    /// %LOCALAPPDATA%\SkyFeather (the package id), and Setup.exe run over an
    /// existing copy deletes that whole folder.
    /// </summary>
    public static string Root { get; private set; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "SkyFeather");

    /// <summary>Where versions up to 1.0.4 kept the data: the installation folder.</summary>
    private static string OldRoot { get; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "SkyFeather");

    public static string Settings => Path.Combine(Root, "settings.json");
    public static string LogDirectory => Path.Combine(Root, "logs");
    public static string PensDirectory => Path.Combine(Root, "pens");

    /// <summary>
    /// Per-model pen profiles (pressure range, coordinate range, report layout),
    /// shipped next to the exe. They are loaded from disk at runtime, so adding or
    /// tuning a stylus is a JSON edit — no rebuild.
    /// </summary>
    public static string ProfilesDirectory => Path.Combine(AppContext.BaseDirectory, "Profiles");

    /// <summary>
    /// Profiles added by the user. This lives outside the installation folder on
    /// purpose: an update replaces the application directory, so anything kept
    /// there would be lost. Profiles here win over the shipped ones with the same
    /// keyword, which also lets a user correct a bundled profile.
    /// </summary>
    public static string UserProfilesDirectory => Path.Combine(Root, "Profiles");

    /// <summary>
    /// Takes over the data of a version up to 1.0.4. Called once at startup, before
    /// anything reads the settings. If the copy fails, this run keeps working in the
    /// old folder, so nothing is replaced by defaults, and the next start tries again.
    /// </summary>
    public static void AdoptOldData()
    {
        try
        {
            CopyData(OldRoot);
        }
        catch (Exception ex)
        {
            Root = OldRoot;
            Log.Write("CONFIG", "Moving the data to the new folder failed", ex);
        }
    }

    /// <summary>
    /// Runs inside Setup.exe, after the new copy is unpacked. Setup has renamed the
    /// folder of the copy it replaces to "SkyFeather.(random)" and deletes it when it
    /// is done; the data of a version up to 1.0.4 is still in there.
    /// </summary>
    public static void RescueReplacedCopy()
    {
        try
        {
            var replaced = Directory.EnumerateDirectories(Path.GetDirectoryName(OldRoot)!, "SkyFeather.*")
                .Where(directory => File.Exists(Path.Combine(directory, "settings.json")))
                .OrderByDescending(directory => File.GetLastWriteTimeUtc(Path.Combine(directory, "settings.json")))
                .FirstOrDefault();
            if (replaced is null || File.Exists(Settings)) return;
            // Setup deletes the folder afterwards, so there is no next time: the settings
            // first, and a file that cannot be copied does not stop the rest.
            Rescue(replaced, Path.Combine(replaced, "settings.json"));
            foreach (var file in FolderFiles(replaced)) Rescue(replaced, file);

            static void Rescue(string from, string file)
            {
                try
                {
                    CopyFile(file, InRoot(from, file));
                }
                catch (Exception ex)
                {
                    Log.Write("CONFIG", $"Could not take over {file}", ex);
                }
            }
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Taking over the data of the replaced copy failed", ex);
        }
    }

    // The settings go last: once they are there, the data counts as taken over.
    private static void CopyData(string from)
    {
        if (File.Exists(Settings)) return;
        foreach (var file in FolderFiles(from)) CopyFile(file, InRoot(from, file));
        var settings = Path.Combine(from, "settings.json");
        if (File.Exists(settings)) CopyFile(settings, Settings);
    }

    // The data beside the settings.
    private static IEnumerable<string> FolderFiles(string from) =>
        new[] { "Profiles", "pens" }
            .Select(name => Path.Combine(from, name))
            .Where(Directory.Exists)
            .SelectMany(directory => Directory.EnumerateFiles(directory, "*", SearchOption.AllDirectories));

    private static string InRoot(string from, string file) => Path.Combine(Root, Path.GetRelativePath(from, file));

    private static void CopyFile(string source, string target)
    {
        if (File.Exists(target)) return;
        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
        File.Copy(source, target + ".part", overwrite: true);
        File.Move(target + ".part", target);
    }
}
