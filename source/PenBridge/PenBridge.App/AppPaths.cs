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
    /// The previous app's settings file. Kept only so the radial-menu layout can
    /// be migrated across the rename on first run; nothing else reads it.
    /// </summary>
    public static string LegacySettings => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "PenBridge", "settings.json");
}
