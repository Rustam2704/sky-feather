using System.Reflection;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;

namespace SkyFeather;

public sealed class Config
{
    public int Version { get; set; } = 1;
    public bool AutoStartEnabled { get; set; } = true;

    /// <summary>True when no saved settings existed yet, i.e. the first run after
    /// a fresh install. Used to apply on-by-default preferences exactly once.</summary>
    [JsonIgnore] public bool IsFreshInstall { get; set; }

    /// <summary>True when loading changed what an earlier version had saved, so the file
    /// is to be written again.</summary>
    [JsonIgnore] public bool IsMigrated { get; private set; }

    /// <summary>True when the file's ring had not 8 sectors and the default one is in
    /// use.</summary>
    [JsonIgnore] public bool IsRingReplaced { get; private set; }

    /// <summary>Why the settings file could not be read, until a save has put it aside.
    /// Static on purpose: it is a fact about the one file on the disk, and a clone is
    /// what gets saved.</summary>
    public static Exception? ReadError { get; private set; }

    /// <summary>The full path under which the first save keeps the file it replaces (the
    /// word in the name is unread, ring or bad); null when there is nothing to keep. Fixed
    /// at the load, so that the window can name it before any save. Static like ReadError:
    /// a flag in the instance would be cloned and repeat this at every save.</summary>
    public static string? KeepAs { get; private set; }

    public string Language { get; set; } = "EN";
    public int PressurePreset { get; set; } = 3;
    public ButtonBinding LowerButton { get; set; } = new("Undo -", ActionKind.Keys, "CTRL+Z");
    public ButtonBinding UpperButton { get; set; } = new("Radial Menu", ActionKind.RadialMenu, "");
    public ButtonBinding RadialCenter { get; set; } = new("Right Click", ActionKind.RightClick, "");
    public List<RadialBinding> Radial { get; set; } = DefaultRadial();

    /// <summary>Fields this version does not know (the Linux program's, a later version's),
    /// written back as they were read.</summary>
    [JsonExtensionData] public Dictionary<string, JsonElement>? Unknown { get; set; }

    [JsonIgnore] public static string ConfigPath => AppPaths.Settings;

    public static Config Load()
    {
        string text;
        // No File.Exists first: it also says false when access fails, and that must
        // not look like a first run.
        try
        {
            text = File.ReadAllText(ConfigPath);
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            return new Config { IsFreshInstall = true };
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            // Nothing is known to be wrong with the file: it stays where it is, and the
            // first save keeps it under another name.
            Log.Write("CONFIG", "Settings could not be read; defaults in use", ex);
            ReadError = ex;
            KeepAs = KeptName("unread");
            return new Config();
        }
        try
        {
            var parsed = Parse(text);
            if (parsed.IsRingReplaced) KeepAs = KeptName("ring");
            return parsed;
        }
        catch (Exception ex)
        {
            // The file stays where it is until the first save: without it the next start
            // would count as a first run and switch on what the person had switched off.
            Log.Write("CONFIG", "Invalid settings; defaults in use, the file is kept at the first save", ex);
            KeepAs = KeptName("bad");
            return new Config();
        }
    }

    private static string KeptName(string why) => $"{ConfigPath}.{why}-{DateTime.Now:yyyyMMdd-HHmmss}";

    /// <summary>The settings in the text of a settings file. Throws when the text is not
    /// valid.</summary>
    public static Config Parse(string text)
    {
        using var document = JsonDocument.Parse(text);
        var loaded = Tree(document.RootElement, typeof(Config)).Deserialize<Config>(JsonOptions) ?? new();
        if (loaded.Radial.Count != 8)
        {
            loaded.Radial = DefaultRadial();
            loaded.IsRingReplaced = true;
        }
        loaded.FillMissing();
        loaded.DropLeftOverKeys();
        return loaded;
    }

    // The tree is built here and not by JsonNode.Parse because of a key that stands twice
    // (a hand edit): a JsonObject parsed from such a text throws when it is first opened,
    // and the whole file would count as damaged. Here the last one wins.
    // A property set to null is read like an absent one, which keeps its default.
    // Only the properties of the types are followed: a field this version does not know
    // belongs to whoever wrote it, and is written back with its nulls.
    // Null elements of an array stay: they hold a place.
    private static JsonNode? Tree(JsonElement element, Type type)
    {
        if (element.ValueKind == JsonValueKind.Object)
        {
            var result = new JsonObject();
            var ours = type.GetProperties(BindingFlags.Public | BindingFlags.Instance);
            foreach (var field in element.EnumerateObject())
            {
                // The holder of the unknown fields is not itself a field of the file.
                var property = Array.Find(ours, candidate => candidate.Name == field.Name
                    && !candidate.IsDefined(typeof(JsonExtensionDataAttribute), false));
                // Never opened, only written, so what is inside stays as it was.
                if (property is null) result[field.Name] = JsonNode.Parse(field.Value.GetRawText());
                else if (field.Value.ValueKind == JsonValueKind.Null) result.Remove(field.Name);
                else
                {
                    var held = property.PropertyType;
                    if (held.IsGenericType && held.GetGenericTypeDefinition() == typeof(List<>)) held = held.GetGenericArguments()[0];
                    result[field.Name] = Tree(field.Value, held);
                }
            }
            return result;
        }
        if (element.ValueKind == JsonValueKind.Array)
        {
            var result = new JsonArray();
            foreach (var item in element.EnumerateArray()) result.Add(Tree(item, type));
            return result;
        }
        return JsonNode.Parse(element.GetRawText());
    }

    // Text that the file does not give arrives as null in the records, and a sector
    // can be null as a whole. Nothing after the load expects either.
    private void FillMissing()
    {
        static ButtonBinding Filled(ButtonBinding binding) =>
            binding with { Name = binding.Name ?? "", Value = binding.Value ?? "" };
        LowerButton = Filled(LowerButton);
        UpperButton = Filled(UpperButton);
        RadialCenter = Filled(RadialCenter);
        var defaults = DefaultRadial();
        for (var i = 0; i < Radial.Count; i++)
        {
            var sector = Radial[i] ?? defaults[i];
            Radial[i] = sector with
            {
                Position = sector.Position ?? defaults[i].Position,
                Name = sector.Name ?? "",
                Value = sector.Value ?? ""
            };
        }
    }

    // Earlier versions kept the old keys when a binding was changed to "Program /
    // screenshot", and took the screenshot because no such file exists.
    private void DropLeftOverKeys()
    {
        bool LeftOver(ActionKind kind, string value)
        {
            var leftOver = kind == ActionKind.ScreenClip && !string.IsNullOrEmpty(value) && ActionExecutor.IsValidChord(value);
            IsMigrated |= leftOver;
            return leftOver;
        }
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
            file.Write(Encoding.UTF8.GetBytes(ToJson()));
            file.Flush(true);
        }
        var kept = KeepAs;
        if (kept is null)
        {
            File.Move(temporary, ConfigPath, true);
            return;
        }
        // A file that could not be read, whose ring was not taken over, or that is not
        // valid is kept under another name. It is COPIED there and synced first; only
        // then the new file replaces settings.json in one move. At no moment is there no
        // settings.json (the next start would take that for a first run), and a failure
        // leaves it as it was. File.Replace is not used: it is not promised to be atomic,
        // and one of its failures leaves the old file renamed.
        FileStream? old = null;
        var mayNotRead = false;
        try
        {
            old = new FileStream(ConfigPath, FileMode.Open, FileAccess.Read, FileShare.Read);
        }
        catch (FileNotFoundException)
        {
            // There is no settings.json any more, so there is nothing to keep. No
            // File.Exists first, for the same reason as in Load.
        }
        catch (UnauthorizedAccessException)
        {
            // No right to read it, now or later. An IOException is not caught: another
            // program holds the file for a moment, and the next save tries again.
            mayNotRead = true;
        }
        if (mayNotRead) ReplaceUnreadable(temporary, kept);
        else
        {
            if (old is not null)
            {
                using (old)
                using (var copy = File.Create(kept))
                {
                    old.CopyTo(copy);
                    copy.Flush(true);
                }
                // At once, whatever happens to the move: another program can write
                // settings.json before the next save, which would then copy THAT file over
                // the only copy of the person's one.
                KeepAs = null;
                ReadError = null;
                Log.Write("CONFIG", $"Previous settings kept as {Path.GetFileName(kept)}");
                try
                {
                    File.Move(temporary, ConfigPath, true);
                }
                catch (Exception moving)
                {
                    throw new IOException(
                        string.Format(Localization.T("SettingsKept"), kept, moving.Message), moving);
                }
            }
            else File.Move(temporary, ConfigPath, true);
        }
        // Only now: after a failure with the file still to keep, the next save tries again.
        KeepAs = null;
        ReadError = null;
    }

    private static void ReplaceUnreadable(string temporary, string kept)
    {
        // Here there IS a moment without settings.json. It is accepted because there is
        // no other way to keep a file one may not read: a rename needs no right to read.
        // Overwriting is safe: the name can hold an earlier attempt's copy of this file.
        File.Move(ConfigPath, kept, true);
        try
        {
            File.Move(temporary, ConfigPath, true);
        }
        catch (Exception moving)
        {
            try
            {
                File.Move(kept, ConfigPath);
            }
            catch (Exception back)
            {
                // The old file stays under the kept name, so nothing is left to keep:
                // with the name still set, a later save would write another file over
                // the only copy. What stands at settings.json by then is an ordinary
                // file, or there is none and the new one is moved in.
                KeepAs = null;
                ReadError = null;
                Log.Write("CONFIG", $"Previous settings stay as {Path.GetFileName(kept)}", back);
                throw new IOException(
                    string.Format(Localization.T("SettingsKept"), kept, moving.Message), moving);
            }
            throw;
        }
        Log.Write("CONFIG", $"Previous settings kept as {Path.GetFileName(kept)}");
    }

    /// <summary>The text that Save writes and Parse reads.</summary>
    public string ToJson() => JsonSerializer.Serialize(this, JsonOptions);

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

    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true, Converters = { new ActionKindConverter() } };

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
public sealed record ButtonBinding(string Name, ActionKind Kind, string Value)
{
    /// <summary>Fields this version does not know (the Linux program's, a later version's),
    /// written back as they were read.</summary>
    [JsonExtensionData] public Dictionary<string, JsonElement>? Unknown { get; init; }
}
public sealed record RadialBinding(string Position, string Name, ActionKind Kind, string Value)
{
    /// <summary>Fields this version does not know (the Linux program's, a later version's),
    /// written back as they were read.</summary>
    [JsonExtensionData] public Dictionary<string, JsonElement>? Unknown { get; init; }
}

// An action name this version does not know must not cost the whole file: it becomes a
// value below None, which does nothing, and is written back as it was read.
internal sealed class ActionKindConverter : JsonConverter<ActionKind>
{
    private static readonly List<string> Unknown = [];

    public override ActionKind Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
    {
        var text = reader.TokenType switch
        {
            JsonTokenType.String => reader.GetString()!,
            JsonTokenType.Number when reader.TryGetInt32(out var number) => number.ToString(),
            _ => throw new JsonException("An action is a name or a number")
        };
        // TryParse alone accepts any number.
        if (Enum.TryParse<ActionKind>(text, ignoreCase: true, out var kind) && Enum.IsDefined(kind)) return kind;
        var index = Unknown.IndexOf(text);
        if (index < 0)
        {
            index = Unknown.Count;
            Unknown.Add(text);
        }
        return (ActionKind)(-1 - index);
    }

    public override void Write(Utf8JsonWriter writer, ActionKind value, JsonSerializerOptions options) =>
        writer.WriteStringValue(value < 0 ? Unknown[-1 - (int)value] : value.ToString());
}
