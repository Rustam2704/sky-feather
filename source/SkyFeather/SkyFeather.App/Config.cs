using System.Text.Json;
using System.Text.Json.Serialization;

namespace SkyFeather;

public sealed class Config
{
    public int Version { get; set; } = 1;
    public bool AutoStartEnabled { get; set; } = true;

    /// <summary>True when no saved settings existed yet, i.e. the first run after
    /// a fresh install. Used to apply on-by-default preferences exactly once.</summary>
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
                loaded.DropLeftOverKeys();
                return loaded;
            }
        }
        catch (Exception ex)
        {
            // The file is set aside, not lost: the next save would replace it. This
            // is no first run, so nothing is switched on by default either.
            Log.Write("CONFIG", "Invalid settings set aside; defaults loaded", ex);
            try
            {
                File.Move(ConfigPath, $"{ConfigPath}.bad-{DateTime.Now:yyyyMMdd-HHmmss}", true);
            }
            catch (Exception moveError)
            {
                Log.Write("CONFIG", "Could not set the bad settings aside", moveError);
            }
            return new Config();
        }
        var config = new Config { IsFreshInstall = true };
        return config;
    }

    // Earlier versions kept the old keys when a binding was changed to "Program /
    // screenshot", and took the screenshot because no such file exists.
    private void DropLeftOverKeys()
    {
        static bool LeftOver(ActionKind kind, string value) => kind == ActionKind.ScreenClip && !string.IsNullOrEmpty(value) && ActionExecutor.IsValidChord(value);
        if (LeftOver(LowerButton.Kind, LowerButton.Value)) LowerButton = LowerButton with { Value = "" };
        if (LeftOver(UpperButton.Kind, UpperButton.Value)) UpperButton = UpperButton with { Value = "" };
        if (LeftOver(RadialCenter.Kind, RadialCenter.Value)) RadialCenter = RadialCenter with { Value = "" };
        for (var i = 0; i < Radial.Count; i++)
            if (LeftOver(Radial[i].Kind, Radial[i].Value)) Radial[i] = Radial[i] with { Value = "" };
    }

    /// <summary>A copy that can be changed without the pen threads seeing it.</summary>
    public Config Clone()
    {
        var copy = (Config)MemberwiseClone();
        copy.Radial = [.. Radial];
        return copy;
    }

    public void Save()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(ConfigPath)!);
        var temporary = ConfigPath + ".tmp";
        // On the disk before it replaces the old file: a power cut right after a
        // save must not leave an empty one.
        using (var file = File.Create(temporary))
        {
            JsonSerializer.Serialize(file, this, JsonOptions);
            file.Flush(true);
        }
        File.Move(temporary, ConfigPath, true);
    }

    public double TransformPressure(int raw, int maximum = 4095)
    {
        var x = Math.Clamp(raw / (double)maximum, 0, 1);
        return Math.Pow(x, PressureGamma(PressurePreset));
    }

    /// <summary>Maps a pressure preset (0 = fast, 3 = linear, 6 = soft) to the
    /// gamma exponent applied to the normalised pressure. Shared by the runtime
    /// transform and the settings-window curve preview so they never drift apart.</summary>
    public static double PressureGamma(int preset) =>
        preset switch { 0 => 2.20, 1 => 1.60, 2 => 1.25, 4 => 0.80, 5 => 0.64, 6 => 0.50, _ => 1.0 };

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
