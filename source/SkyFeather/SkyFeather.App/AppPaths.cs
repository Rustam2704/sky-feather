namespace SkyFeather;

/// <summary>
/// Every on-disk location the app uses, in one place, so the app-name folder is
/// not spelled out in several files.
/// </summary>
internal static class AppPaths
{
    public static string Root { get; } = Path.Combine(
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
}
