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
    /// <remarks>Throws while Windows names no such folder; see <see cref="IsAvailable"/>.
    /// Not an IOException: the settings reader takes a missing file or folder for a first run.</remarks>
    public static string Root => _root
        ?? throw new InvalidOperationException("The application data folder (%APPDATA%) is not available.");

    internal static bool IsAvailable => _root is not null;

    private static string? _root = AppFolder(Environment.SpecialFolder.ApplicationData);

    /// <summary>Where versions up to 1.0.4 kept the data: the installation folder.</summary>
    private static string? OldRoot { get; } = AppFolder(Environment.SpecialFolder.LocalApplicationData);

    // GetFolderPath answers "" for a folder that is not there, as a redirected one on an absent
    // network share. Combined with the name it would be a folder below the working directory.
    private static string? AppFolder(Environment.SpecialFolder parent)
    {
        var path = Environment.GetFolderPath(parent);
        return path.Length == 0 ? null : Path.Combine(path, "SkyFeather");
    }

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
    /// Once the data is in the new folder, the old settings are renamed, so deleting
    /// the new settings later does not bring them back.
    /// </summary>
    public static void AdoptOldData()
    {
        // No such folder, no old data.
        if (OldRoot is not { } oldRoot) return;
        try
        {
            CopyData(oldRoot);
        }
        catch (Exception ex)
        {
            _root = oldRoot;
            Log.Write("CONFIG", "Moving the data to the new folder failed", ex);
            return;
        }
        RetireOldSettings(oldRoot);
    }

    // The old file's name is the record that it was taken over, also by an earlier version.
    // A failed rename does not send this run to the old folder; the next start tries again.
    // RescueReplacedCopy looks for "settings.json", so it does not rescue a renamed one either.
    private static void RetireOldSettings(string oldRoot)
    {
        try
        {
            var old = Path.Combine(oldRoot, "settings.json");
            if (File.Exists(Settings) && File.Exists(old)) File.Move(old, old + ".taken-over", overwrite: true);
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Renaming the old settings failed", ex);
        }
    }

    /// <summary>
    /// Runs inside Setup.exe, after the new copy is unpacked. Setup has renamed the
    /// folder of the copy it replaces to "SkyFeather.(random)" and deletes it when it
    /// is done; the data of a version up to 1.0.4 is still in there.
    /// </summary>
    public static void RescueReplacedCopy()
    {
        if (OldRoot is not { } oldRoot) return;
        try
        {
            var replaced = Directory.EnumerateDirectories(Path.GetDirectoryName(oldRoot)!, "SkyFeather.*")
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

    // The settings go last: once they are there, the data counts as taken over. A folder without them has none to give.
    private static void CopyData(string from)
    {
        var settings = Path.Combine(from, "settings.json");
        if (File.Exists(Settings) || !File.Exists(settings)) return;
        foreach (var file in FolderFiles(from)) CopyFile(file, InRoot(from, file));
        CopyFile(settings, Settings);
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
        // An older target is what a half-failed move left behind: that run went on in the old
        // folder and may have changed the source since. File.Copy keeps the source's time.
        if (File.Exists(target) && File.GetLastWriteTimeUtc(target) >= File.GetLastWriteTimeUtc(source)) return;
        Directory.CreateDirectory(Path.GetDirectoryName(target)!);
        File.Copy(source, target + ".part", overwrite: true);
        File.Move(target + ".part", target, overwrite: true);
    }
}
