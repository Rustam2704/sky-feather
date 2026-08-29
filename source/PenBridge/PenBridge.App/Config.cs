using System.Text.Json;
using System.Text.Json.Serialization;

namespace SkyFeather;

public sealed class Config
{
    public int Version { get; set; } = 1;
    public bool InjectionEnabled { get; set; }
    public bool AutoStartEnabled { get; set; } = true;

    /// <summary>True when no saved settings existed yet (fresh install or the
    /// first run after the rename). Used to apply on-by-default preferences once.</summary>
    [JsonIgnore] public bool IsFreshInstall { get; set; }
    public string Language { get; set; } = "EN";
    public int PressurePreset { get; set; } = 3;
    public ButtonBinding LowerButton { get; set; } = new("Undo -", ActionKind.Keys, "CTRL+Z");
    public ButtonBinding UpperButton { get; set; } = new("Radial Menu", ActionKind.RadialMenu, "");
    public ButtonBinding RadialCenter { get; set; } = new("Right Click", ActionKind.RightClick, "");
    public List<RadialBinding> Radial { get; set; } = DefaultRadial();

    [JsonIgnore] public static string ConfigPath => AppPaths.Settings;

    public static Config Load()
    {
        try
        {
            if (File.Exists(ConfigPath))
            {
                var loaded = JsonSerializer.Deserialize<Config>(File.ReadAllText(ConfigPath), JsonOptions) ?? new();
                if (loaded.Radial.Count != 8) loaded.Radial = DefaultRadial();
                return loaded;
            }
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Invalid settings ignored; defaults loaded", ex);
        }
        var config = TryMigrateFromPreviousApp() ?? new Config();
        config.IsFreshInstall = true;
        return config;
    }

    // First run after the rename: carry the radial-menu layout over from the old
    // app's settings so the user does not lose their bindings. Only the radial
    // menu and its centre are migrated; everything else starts fresh.
    private static Config? TryMigrateFromPreviousApp()
    {
        try
        {
            if (!File.Exists(AppPaths.LegacySettings)) return null;
            var legacy = JsonSerializer.Deserialize<Config>(File.ReadAllText(AppPaths.LegacySettings), JsonOptions);
            if (legacy is null) return null;

            var migrated = new Config
            {
                Radial = legacy.Radial.Count == 8 ? legacy.Radial : DefaultRadial(),
                RadialCenter = legacy.RadialCenter
            };
            migrated.Save();
            Log.Write("CONFIG", "Migrated radial-menu settings from the previous app");
            return migrated;
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Radial-menu migration failed; defaults used", ex);
            return null;
        }
    }

    public void Save()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(ConfigPath)!);
        var temporary = ConfigPath + ".tmp";
        File.WriteAllText(temporary, JsonSerializer.Serialize(this, JsonOptions));
        File.Move(temporary, ConfigPath, true);
    }

    public double TransformPressure(int raw, int maximum = 4095)
    {
        var x = Math.Clamp(raw / (double)maximum, 0, 1);
        var gamma = PressurePreset switch { 0 => 2.20, 1 => 1.60, 2 => 1.25, 4 => 0.80, 5 => 0.64, 6 => 0.50, _ => 1.0 };
        return Math.Pow(x, gamma);
    }

    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true, Converters = { new JsonStringEnumConverter() } };

    private static List<RadialBinding> DefaultRadial() =>
    [
        new("North", "Screenshot", ActionKind.ScreenClip, ""),
        new("NorthEast", "Redo +", ActionKind.Keys, "CTRL+Y"),
        new("East", "PASTE", ActionKind.Keys, "CTRL+V"),
        new("SouthEast", "Esc", ActionKind.Keys, "ESC"),
        new("South", "DELETE", ActionKind.Keys, "DELETE"),
        new("SouthWest", "Undo -", ActionKind.Keys, "CTRL+Z"),
        new("West", "COPY", ActionKind.Keys, "CTRL+C"),
        new("NorthWest", "Backspace", ActionKind.Keys, "BACKSPACE")
    ];
}

public enum ActionKind { None, Keys, ScreenClip, RadialMenu, RightClick }
public sealed record ButtonBinding(string Name, ActionKind Kind, string Value);
public sealed record RadialBinding(string Position, string Name, ActionKind Kind, string Value);
public readonly record struct PenSample(int X, int Y, int Pressure, bool Tip, bool Barrel, bool Eraser, bool Barrel2, bool Invert, bool InRange, int TiltX, int TiltY, ushort ScanTime);
