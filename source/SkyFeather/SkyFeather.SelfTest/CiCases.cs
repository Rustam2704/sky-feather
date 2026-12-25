using System.Collections;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using SkyFeather;
using SkyFeather.Pens;
using Point = System.Drawing.Point;

// The logic checks that run on a real Windows, one case per process (scripts/Test-Logic.ps1). A case works on
// the account's real data folders and leaves files behind, so it runs on a GitHub Actions runner only. The
// number in front of a name is the case's number in the harness the checks come from.
internal static class CiCases
{
    private static readonly (string Name, Action Body)[] All =
    [
        ("2-no-settings-file", Case2),
        ("3-locked-settings", Case3),
        ("4-damaged-settings", Case4),
        ("5-left-over-keys", Case5),
        ("6-rescue-replaced-copy", Case6),
        ("8-parse-config", Case8),
        ("9-action-kind-forms", Case9),
        ("10-index-limits", Case10),
        ("11-index-file-refused", Case11),
        ("14-adopt-old-data", Case14),
        ("15-adopt-locked-settings", Case15),
        ("15b-adopt-next-start", Case15b),
        ("16-user-profile-without-in-range", Case16),
        ("18-chord-names", Case18),
        ("19-short-ring-kept", Case19),
        ("19b-full-ring-not-kept", Case19b),
        ("20-damaged-two-starts", Case20),
        ("22-program-with-arguments", Case22),
        ("23-kept-name-exists", Case23),
        ("24-replace-fails", Case24),
        ("25-settings-always-there", Case25),
        ("26-unknown-fields-kept", Case26),
        ("27-kept-name-announced", Case27),
        ("28-declared-range", Case28),
        ("28c-declared-range-controls", Case28c),
        ("29-eraser-mask", Case29),
        ("30-refused-profiles", Case30),
        ("32-log-rotation-fails", Case32),
        ("33c-locked-save", Case33c),
        ("35-pen-time", Case35),
        ("39-persons-command", Case39),
        ("40-kept-settings-autostart", Case40),
        ("41-added-profile-is-persons", Case41),
        ("41b-changed-shipped-profile", Case41b),
        ("41c-override-read-first", Case41c),
        ("41d-override-read-last", Case41d),
        ("42-bad-eraser-mask", Case42),
        ("43-refused-is-persons", Case43),
        ("44-duplicate-keys", Case44),
        ("autostart-without-run-key", AutoStartWithoutRunKey),
        ("name-limit", NameLimit),
        ("raw-input-clock", RawInputClock),
    ];

    public static readonly string[] Names = All.Select(c => c.Name).ToArray();

    private static int _failures;

    public static int Run(string name)
    {
        if (Environment.GetEnvironmentVariable("GITHUB_ACTIONS") != "true")
        {
            Console.WriteLine("refused: CI only");
            return 2;
        }
        var body = All.FirstOrDefault(c => c.Name == name).Body;
        if (body is null)
        {
            Console.WriteLine($"FAIL  no case named {name}");
            return 2;
        }
        try
        {
            body();
        }
        catch (Exception ex)
        {
            Check($"case {name} threw", false, ex.ToString());
        }
        return _failures == 0 ? 0 : 1;
    }

    private static void Check(string name, bool ok, string? detail = null)
    {
        Console.WriteLine(ok ? $"PASS  {name}" : $"FAIL  {name}{(detail is null ? "" : " — " + detail)}");
        if (!ok) _failures++;
    }

    // %APPDATA%\SkyFeather, fixed before a case moves the program's root elsewhere.
    private static readonly string Root =
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "SkyFeather");

    private static string Local => Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);

    private static string[] Files(string pattern) => Directory.Exists(Root) ? Directory.GetFiles(Root, pattern) : [];

    private static void Write(string path, string text)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        File.WriteAllText(path, text);
    }

    private static string LogText() => File.Exists(Log.CurrentPath) ? File.ReadAllText(Log.CurrentPath) : "";

    private static void Case2()
    {
        var c = Config.Load();
        Check("2 no file: IsFreshInstall", c.IsFreshInstall);
        Check("2 no file: ReadError null", Config.ReadError is null, Config.ReadError?.Message);
    }

    private static void Case3()
    {
        var saved = new Config { LowerButton = new("Mine", ActionKind.Keys, "CTRL+Q") };
        var old = saved.ToJson();
        Write(Config.ConfigPath, old);
        Config c;
        using (new FileStream(Config.ConfigPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            c = Config.Load();
        Check("3 locked: defaults", c.LowerButton == new Config().LowerButton, c.LowerButton.ToString());
        Check("3 locked: not a fresh install", !c.IsFreshInstall);
        Check("3 locked: ReadError set", Config.ReadError is not null);
        Console.WriteLine($"      error: {Config.ReadError?.GetType().Name}");
        Check("3 locked: file unchanged, no .bad-", File.ReadAllText(Config.ConfigPath) == old && Files("*.bad-*").Length == 0);
        var copy = c.Clone();
        copy.Language = "RU";
        copy.Save();
        var unread = Files("settings.json.unread-*");
        Check("3 save: old content in exactly one .unread-", unread.Length == 1 && File.ReadAllText(unread[0]) == old, $"{unread.Length}");
        Check("3 save: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        Check("3 save: ReadError null", Config.ReadError is null);
        Thread.Sleep(1100);
        copy.Save();
        Check("3 second save: still one .unread-", Files("settings.json.unread-*").Length == 1);
    }

    private static void Case4()
    {
        var old = "this is { no JSON";
        Write(Config.ConfigPath, old);
        var c = Config.Load();
        Check("4 no JSON: defaults", c.LowerButton == new Config().LowerButton && c.Radial.SequenceEqual(new Config().Radial));
        Check("4 no JSON: not a fresh install", !c.IsFreshInstall);
        Check("4 load: file unchanged, no .bad-", File.Exists(Config.ConfigPath) && File.ReadAllText(Config.ConfigPath) == old && Files("settings.json.bad-*").Length == 0);
        Check("4 no JSON: ReadError null", Config.ReadError is null, Config.ReadError?.Message);
        var copy = c.Clone();
        copy.Language = "RU";
        copy.Save();
        var bad = Files("settings.json.bad-*");
        Check("4 save: old content in exactly one .bad-", bad.Length == 1 && File.ReadAllText(bad[0]) == old, $"{bad.Length}");
        Check("4 save: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        Thread.Sleep(1100);
        copy.Save();
        Check("4 second save: still one .bad-", Files("settings.json.bad-*").Length == 1);
    }

    private static void Case5()
    {
        var node = JsonNode.Parse(new Config().ToJson())!;
        node["Radial"]![0]!["Kind"] = "ScreenClip";
        node["Radial"]![0]!["Value"] = "CTRL+Z";
        Write(Config.ConfigPath, node.ToJsonString());
        var c = Config.Load();
        Check("5 left-over keys: IsMigrated", c.IsMigrated);
        Check("5 left-over keys: value emptied", c.Radial[0].Kind == ActionKind.ScreenClip && c.Radial[0].Value == "", c.Radial[0].ToString());
        Check("5 default file: not migrated", !Config.Parse(new Config().ToJson()).IsMigrated);
    }

    private static void Case6()
    {
        var root = Root;
        var from = Path.Combine(Local, "SkyFeather.abc123");
        if (Directory.Exists(from)) Directory.Delete(from, recursive: true);
        try
        {
            foreach (var f in new[] { "settings.json", "Profiles/a.json", "Profiles/b.json", "pens/otd-index.json" })
                Write(Path.Combine(from, f), f);
            using (new FileStream(Path.Combine(from, "Profiles/a.json"), FileMode.Open, FileAccess.ReadWrite, FileShare.None))
                AppPaths.RescueReplacedCopy();
            bool Arrived(string f) => File.Exists(Path.Combine(root, f)) && File.ReadAllText(Path.Combine(root, f)) == f;
            Check("6 rescue: settings arrived", Arrived("settings.json"));
            Check("6 rescue: b.json arrived", Arrived("Profiles/b.json"));
            Check("6 rescue: index arrived", Arrived("pens/otd-index.json"));
            Check("6 rescue: locked a.json did not arrive", !File.Exists(Path.Combine(root, "Profiles/a.json")));
            var log = Path.Combine(AppPaths.LogDirectory, "sky-feather.log");
            Check("6 rescue: the failure is logged", File.Exists(log) && File.ReadAllText(log).Contains("Could not take over"));
        }
        finally
        {
            Directory.Delete(from, recursive: true);
        }
    }

    private static void Case8()
    {
        var parse = typeof(OtdSyncService).GetMethod("ParseConfig", BindingFlags.NonPublic | BindingFlags.Static)!;
        object[] Items(string json) => ((IEnumerable)parse.Invoke(null, [json])!).Cast<object>().ToArray();
        foreach (var json in new[] { "{\"Name\": 5, \"DigitizerIdentifiers\": []}", "[]" })
        {
            try { Items(json); Check($"8 {json}: InvalidOperationException", false, "no exception"); }
            catch (Exception ex) { Check($"8 {json}: InvalidOperationException", ex is InvalidOperationException, ex.GetType().Name); }
        }
        var good = Items("{\"Name\":\"T\",\"Specifications\":{\"Pen\":{\"ButtonCount\":2,\"MaxPressure\":8191},\"Digitizer\":{\"MaxX\":10,\"MaxY\":20}},\"DigitizerIdentifiers\":[{\"VendorID\":1386,\"ProductID\":1}]}");
        Check("8 normal file: one profile", good.Length == 1, $"{good.Length}");
    }

    private static void Case9()
    {
        Config With(JsonNode kind)
        {
            var node = JsonNode.Parse(new Config().ToJson())!;
            node["LowerButton"]!["Kind"] = kind;
            return Config.Parse(node.ToJsonString());
        }
        Check("9 \"keys\" reads as Keys", With("keys").LowerButton.Kind == ActionKind.Keys);
        Check("9 number 1 reads as Keys", With(1).LowerButton.Kind == ActionKind.Keys);
        Check("9 number 99 is undefined, no throw", !Enum.IsDefined(With(99).LowerButton.Kind));
    }

    private static void Case10()
    {
        OtdPenProfile P(int i, string? name = "Pen") => new(1, i, name!, 2, 10, 20, 8191);
        OtdProfileIndex Of(IEnumerable<OtdPenProfile> p) => new() { Profiles = p.ToList() };
        void Refused(string what, OtdProfileIndex index)
        {
            try { index.CheckLimits(); Check($"10 {what}: InvalidDataException", false, "no exception"); }
            catch (Exception ex) { Check($"10 {what}: InvalidDataException", ex is InvalidDataException, ex.GetType().Name); }
        }
        Of([P(1), P(2)]).CheckLimits();
        Of(Enumerable.Range(0, 5000).Select(i => P(i, new string('n', 128)))).CheckLimits();
        Check("10 ordinary index, and 5000 profiles with names of 128: pass", true);
        Refused("5001 profiles", Of(Enumerable.Range(0, 5001).Select(i => P(i))));
        Refused("name of 129 characters", Of([P(1, new string('n', 129))]));
        Refused("null name", Of([P(1, null)]));
        Refused("null element", Of([P(1), null!]));
    }

    private static void Case11()
    {
        var path = OtdProfileIndex.IndexFile;
        void Empty(string what, string text)
        {
            Write(path, text);
            var index = OtdProfileIndex.Load();
            Check($"11 {what}: empty index", index.Profiles.Count == 0, $"{index.Profiles.Count}");
            Check($"11 {what}: file stays", File.ReadAllText(path) == text);
        }
        var one = "{\"Profiles\":[{\"VendorId\":1,\"ProductId\":2,\"Name\":\"A\",\"ButtonCount\":2,\"MaxX\":1,\"MaxY\":1,\"MaxPressure\":1}]}";
        Write(path, one);
        Check("11 control: a small file loads", OtdProfileIndex.Load().Profiles.Count == 1);
        Empty("file over 8 MB", one + new string(' ', 8 * 1024 * 1024));
        var many = new OtdProfileIndex { Profiles = Enumerable.Range(0, 5001).Select(i => new OtdPenProfile(1, i, "A", 2, 1, 1, 1)).ToList() };
        Empty("5001 profiles", JsonSerializer.Serialize(many));
    }

    private static void Case14()
    {
        var root = Root;
        var local = Local;
        var old = Path.Combine(local, "SkyFeather");
        var oldSettings = Path.Combine(old, "settings.json");
        var taken = oldSettings + ".taken-over";
        var profile = Path.Combine(root, "Profiles/a.json");
        foreach (var f in new[] { "settings.json", "Profiles/a.json", "pens/otd-index.json" })
            Write(Path.Combine(old, f), f);
        AppPaths.AdoptOldData();
        bool Arrived(string f) => File.Exists(Path.Combine(root, f)) && File.ReadAllText(Path.Combine(root, f)) == f;
        Check("14 takeover: all three arrived",
            Arrived("settings.json") && Arrived("Profiles/a.json") && Arrived("pens/otd-index.json"));
        Check("14 takeover: old settings renamed",
            !File.Exists(oldSettings) && File.Exists(taken) && File.ReadAllText(taken) == "settings.json");
        Directory.Delete(root, recursive: true);
        AppPaths.AdoptOldData();
        Check("14 new folder deleted: nothing comes back", !File.Exists(Config.ConfigPath) && !File.Exists(profile));
        Write(oldSettings, "old");
        Write(Config.ConfigPath, "new");
        AppPaths.AdoptOldData();
        Check("14 both there: new settings kept", File.ReadAllText(Config.ConfigPath) == "new");
        Check("14 both there: old settings renamed", !File.Exists(oldSettings) && File.ReadAllText(taken) == "old");
    }

    private static void Case15()
    {
        var root = Root;
        var local = Local;
        var old = Path.Combine(local, "SkyFeather");
        foreach (var f in new[] { "settings.json", "Profiles/a.json", "Profiles/b.json" })
            Write(Path.Combine(old, f), f);
        using (new FileStream(Path.Combine(old, "settings.json"), FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            AppPaths.AdoptOldData();
        Check("15 locked settings: Profiles copied, settings not",
            File.Exists(Path.Combine(root, "Profiles/a.json")) && File.Exists(Path.Combine(root, "Profiles/b.json"))
            && !File.Exists(Path.Combine(root, "settings.json")));
        Check("15 locked settings: the run stays in the old folder", AppPaths.Root == old, AppPaths.Root);
    }

    private static void Case15b()
    {
        var root = Root;
        var local = Local;
        // The state a failed takeover (case 15) leaves behind.
        foreach (var f in new[] { "settings.json", "Profiles/a.json", "Profiles/b.json" })
            Write(Path.Combine(Local, "SkyFeather", f), f);
        foreach (var f in new[] { "Profiles/a.json", "Profiles/b.json" })
            Write(Path.Combine(Root, f), f);
        var changed = Path.Combine(local, "SkyFeather/Profiles/a.json");
        Write(changed, "changed in the old folder");
        File.SetLastWriteTimeUtc(changed, DateTime.UtcNow.AddSeconds(10));
        var newer = Path.Combine(root, "Profiles/b.json");
        Write(newer, "newer in the new folder");
        File.SetLastWriteTimeUtc(newer, DateTime.UtcNow.AddSeconds(20));
        AppPaths.AdoptOldData();
        Check("15b next start: changed a.json taken", File.ReadAllText(Path.Combine(root, "Profiles/a.json")) == "changed in the old folder");
        Check("15b next start: newer b.json kept", File.ReadAllText(newer) == "newer in the new folder");
        Check("15b next start: settings arrived", File.Exists(Config.ConfigPath) && File.ReadAllText(Config.ConfigPath) == "settings.json");
    }

    private static void Case16()
    {
        var root = Root;
        var shipped = File.ReadAllText(Directory.GetFiles(AppPaths.ProfilesDirectory, "*.json").Single());
        void User(string keyword, bool inRange)
        {
            var node = JsonNode.Parse(shipped)!;
            node["pathKeyword"] = keyword;
            if (!inRange) node["report"]!.AsObject().Remove("inRangeMask");
            Write(Path.Combine(root, "Profiles", keyword + ".json"), node.ToJsonString());
        }
        User("COMPLETE", true);
        User("NOINRANGE", false);
        var layouts = KnownPenProfiles.LayoutByPathKeyword;
        Check("16 complete user profile is used", layouts.ContainsKey("COMPLETE"));
        // Its refusal was withdrawn: such a pen works, only its leaving of the range is never reported.
        Check("16 profile without inRangeMask is used too", layouts.ContainsKey("NOINRANGE"));
    }

    private static void Case18()
    {
        foreach (var chord in new[] { "CAPITAL", "PAUSE", "IMEPROCESSED", "DEADCHARPROCESSED", "VOLUMEUP", "OEMBACKSLASH", "OEM8" })
            Check($"18 {chord} refused", !ActionExecutor.IsValidChord(chord));
        foreach (var chord in new[] { "ESC", "WIN+SHIFT+S", "PRINT", "1", "NUM0", "OEM_PLUS", ";" })
            Check($"18 {chord} accepted", ActionExecutor.IsValidChord(chord));
    }

    private static void Case19()
    {
        var node = JsonNode.Parse(new Config { LowerButton = new("Mine", ActionKind.Keys, "CTRL+Q") }.ToJson())!;
        var ring = node["Radial"]!.AsArray();
        ring.RemoveAt(7);
        ring.RemoveAt(6);
        ring[0]!["Name"] = "MySector";
        var old = node.ToJsonString();
        Write(Config.ConfigPath, old);
        var log = Path.Combine(AppPaths.LogDirectory, "sky-feather.log");
        int LogLines() => File.Exists(log) ? File.ReadAllLines(log).Count(line => line.Contains(".ring-")) : 0;
        var c = Config.Load();
        Check("19 6 sectors: ring of 8", c.Radial.Count == 8, $"{c.Radial.Count}");
        Check("19 6 sectors: LowerButton kept", c.LowerButton == new ButtonBinding("Mine", ActionKind.Keys, "CTRL+Q"), c.LowerButton.ToString());
        Check("19 6 sectors: ReadError null", Config.ReadError is null, Config.ReadError?.Message);
        Check("19 6 sectors: not a fresh install", !c.IsFreshInstall);
        Check("19 load: file unchanged, no .ring-", File.ReadAllText(Config.ConfigPath) == old && Files("settings.json.ring-*").Length == 0);
        var copy = c.Clone();
        copy.Language = "RU";
        copy.Save();
        var kept = Files("settings.json.ring-*");
        Check("19 save: old content in exactly one .ring-", kept.Length == 1 && File.ReadAllText(kept[0]) == old, $"{kept.Length}");
        Check("19 save: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        Check("19 save: no .unread-", Files("settings.json.unread-*").Length == 0);
        Check("19 save: one log line with .ring-", LogLines() == 1, $"{LogLines()}");
        Thread.Sleep(1100);
        copy.Save();
        Check("19 second save: still one .ring-", Files("settings.json.ring-*").Length == 1);
        Check("19 second save: still one log line", LogLines() == 1, $"{LogLines()}");
    }

    private static void Case19b()
    {
        Write(Config.ConfigPath, new Config().ToJson());
        var c = Config.Load();
        c.Clone().Save();
        Check("19b 8 sectors: no .ring-", Files("settings.json.ring-*").Length == 0);
    }

    private static void Case20()
    {
        const string old = "this is { no JSON";
        Write(Config.ConfigPath, old);
        foreach (var start in new[] { "20", "20b" })
        {
            var c = Config.Load();
            var why = start == "20" ? "" : " (no first run: autostart's default is not applied)";
            Check($"{start} not a fresh install{why}", !c.IsFreshInstall);
            Check($"{start} not migrated{why}", !c.IsMigrated);
            Check($"{start} file still there, unchanged{why}", File.Exists(Config.ConfigPath) && File.ReadAllText(Config.ConfigPath) == old);
            if (start == "20") continue;
            var copy = c.Clone();
            copy.Language = "RU";
            copy.Save();
            var bad = Files("settings.json.bad-*");
            Check("20b save: old content in exactly one .bad-", bad.Length == 1 && File.ReadAllText(bad[0]) == old, $"{bad.Length}");
            Check("20b save: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        }
    }

    private static void Case22()
    {
        void Row(string value, bool expected) =>
            Check($"22 {value}: {expected}", BindingEditorWindow.HasArguments(value) == expected);
        foreach (var value in new[] { "explorer /n", "cmd /c x", "powershell -File x.ps1", "explorer.exe /n", "notepad C:\\x.txt", "explorer shell:startup" })
            Row(value, true);
        var dir = Path.Combine(Path.GetTempPath(), "sky feather args 22");
        var file = Path.Combine(dir, "my file.txt");
        var folder = Path.Combine(dir, "my folder");
        Write(file, "x");
        Directory.CreateDirectory(folder);
        foreach (var value in new[] { "calc", "ms-settings:display", "https://example.com/a b", "search-ms:query=a b", file, folder })
            Row(value, false);
        Directory.Delete(dir, recursive: true);
    }

    private static void Case23()
    {
        var node = JsonNode.Parse(new Config { LowerButton = new("Mine", ActionKind.Keys, "CTRL+Q") }.ToJson())!;
        var ring = node["Radial"]!.AsArray();
        ring.RemoveAt(7);
        ring.RemoveAt(6);
        var old = node.ToJsonString();
        Write(Config.ConfigPath, old);
        var c = Config.Load();
        var now = DateTime.Now;
        // The name may come from the load, a moment before `now`.
        var taken = Enumerable.Range(-2, 8).Select(s => $"{Config.ConfigPath}.ring-{now.AddSeconds(s):yyyyMMdd-HHmmss}").ToList();
        foreach (var path in taken) Write(path, "older");
        var copy = c.Clone();
        copy.Language = "RU";
        copy.Save();
        Check("23 kept name exists: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        var texts = taken.Select(File.ReadAllText).ToList();
        Check("23 kept name exists: previous settings in exactly one, the others untouched",
            texts.Count(t => t == old) == 1 && texts.Count(t => t == "older") == taken.Count - 1,
            $"{texts.Count(t => t == old)} previous, {texts.Count(t => t == "older")} older");
    }

    private static void Case24()
    {
        var old = new Config { LowerButton = new("Mine", ActionKind.Keys, "CTRL+Q") }.ToJson();
        Write(Config.ConfigPath, old);
        Config c;
        using (new FileStream(Config.ConfigPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
            c = Config.Load();
        var now = DateTime.Now;
        // The name may come from the load, a moment before `now`.
        var blocked = Enumerable.Range(-2, 8).Select(s => $"{Config.ConfigPath}.unread-{now.AddSeconds(s):yyyyMMdd-HHmmss}").ToList();
        foreach (var path in blocked) Write(Path.Combine(path, "x"), "x");
        var copy = c.Clone();
        copy.Language = "RU";
        try
        {
            copy.Save();
            Check("24 replace fails: Save throws", false, "no exception");
        }
        catch (Exception ex)
        {
            Check("24 replace fails: Save throws", ex is IOException or UnauthorizedAccessException, ex.GetType().Name);
        }
        Check("24 replace fails: settings.json unchanged", File.Exists(Config.ConfigPath) && File.ReadAllText(Config.ConfigPath) == old);
        Check("24 replace fails: ReadError still set", Config.ReadError is not null);
        foreach (var path in blocked) Directory.Delete(path, recursive: true);
        copy.Save();
        Check("24 next save: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        var unread = Files("settings.json.unread-*");
        Check("24 next save: old content in exactly one .unread-", unread.Length == 1 && File.ReadAllText(unread[0]) == old, $"{unread.Length}");
        Check("24 next save: ReadError null", Config.ReadError is null);
    }

    private static void Case25()
    {
        var node = JsonNode.Parse(new Config().ToJson())!;
        var ring = node["Radial"]!.AsArray();
        ring.RemoveAt(7);
        ring.RemoveAt(6);
        var old = node.ToJsonString();
        int counting = 0, stop = 0, misses = 0;
        long spins = 0;
        // Looked for in the folder's listing. File.Exists opens the file for an instant, and Windows refuses to
        // replace a file that anyone holds open: the save itself then fails with "Access to the path is denied".
        var folder = Path.GetDirectoryName(Config.ConfigPath)!;
        var name = Path.GetFileName(Config.ConfigPath);
        var watcher = new Thread(() =>
        {
            while (Volatile.Read(ref stop) == 0)
            {
                var inside = Volatile.Read(ref counting) == 1;
                var there = Directory.EnumerateFiles(folder, name).Any();
                // Counted only when the whole look fell into a save.
                if (inside && !there && Volatile.Read(ref counting) == 1) misses++;
                Interlocked.Increment(ref spins);
            }
        });
        watcher.Start();
        try
        {
            for (var round = 0; round < 40; round++)
            {
                // The kept files of earlier rounds go, so that every round is the same.
                foreach (var path in Files("settings.json.ring-*")) File.Delete(path);
                Write(Config.ConfigPath, old);
                var c = Config.Load();
                Volatile.Write(ref counting, 1);
                var seen = Interlocked.Read(ref spins);
                while (Interlocked.Read(ref spins) < seen + 2) Thread.Yield();
                c.Save();
                Volatile.Write(ref counting, 0);
            }
        }
        finally
        {
            Volatile.Write(ref stop, 1);
            watcher.Join();
        }
        Check("25 40 saves: settings.json there at every moment", misses == 0, $"{misses} misses");
    }

    private static void Case26()
    {
        // Fields of the Linux program and of later versions, as raw JSON.
        const string hold = """{"Name":"","Kind":"SomethingNew","Value":"","Later":null}""";
        var top = new (string Name, string Json)[]
        {
            ("LowerButtonHold", hold), ("UpperButtonHold", hold), ("HoldDelayMs", "1234"), ("SystemTitleBar", "true"),
            ("PressureCustom", "true"), ("LaterNumber", "250.50"), ("LaterText", "\"Привет, перо\""), ("LaterNull", "null"),
            ("LaterObject", """{"A":null,"B":[1,null,{"C":null}],"N":250.50}""")
        };
        var inner = new (string Name, string Json)[] { ("Later", """{"X":null,"Y":250.50}"""), ("LaterNull", "null") };
        JsonObject[] Bindings(JsonNode file) =>
            [file["LowerButton"]!.AsObject(), file["RadialCenter"]!.AsObject(), file["Radial"]![3]!.AsObject()];
        void Same(string where, JsonObject holder, (string Name, string Json)[] fields)
        {
            foreach (var (name, json) in fields)
            {
                var there = holder.TryGetPropertyValue(name, out var value);
                var expected = JsonNode.Parse(json);
                // The raw text of the numbers too: 250.50 must not become 250.5.
                var ok = there && JsonNode.DeepEquals(value, expected)
                    && (!json.Contains("250.50") || value!.ToJsonString().Contains("250.50"));
                Check($"26 {where}{name} kept", ok, there ? value?.ToJsonString() ?? "null" : "missing");
            }
        }
        var node = JsonNode.Parse(new Config().ToJson())!.AsObject();
        foreach (var (name, json) in top) node[name] = JsonNode.Parse(json);
        foreach (var binding in Bindings(node))
            foreach (var (name, json) in inner) binding[name] = JsonNode.Parse(json);
        Write(Config.ConfigPath, node.ToJsonString());
        var copy = Config.Load().Clone();
        copy.Language = "RU";
        copy.Save();
        var saved = JsonNode.Parse(File.ReadAllText(Config.ConfigPath))!.AsObject();
        Check("26 save: new Language", (string?)saved["Language"] == "RU");
        Same("", saved, top);
        foreach (var binding in Bindings(saved)) Same($"{binding.GetPath()} ", binding, inner);
        var again = Config.Load();
        again.LowerButton = again.LowerButton with { Name = "Changed" };
        again.RadialCenter = again.RadialCenter with { Name = "Changed" };
        again.Radial[3] = again.Radial[3] with { Name = "Changed" };
        again.Save();
        foreach (var binding in Bindings(JsonNode.Parse(File.ReadAllText(Config.ConfigPath))!))
        {
            Check($"26 {binding.GetPath()} changed", (string?)binding["Name"] == "Changed");
            Same($"{binding.GetPath()} after the change ", binding, inner);
        }
        node["Language"] = null;
        node["LowerButton"] = null;
        node["PressurePreset"] = null;
        node["Radial"]![2]!["Name"] = null;
        Write(Config.ConfigPath, node.ToJsonString());
        var c = Config.Load();
        var defaults = new Config();
        Check("26 null Language: default", c.Language == defaults.Language, c.Language);
        Check("26 null LowerButton: default", c.LowerButton == defaults.LowerButton, c.LowerButton?.ToString() ?? "null");
        Check("26 null sector Name: empty", c.Radial[2].Name == "", c.Radial[2].Name);
        Check("26 null PressurePreset: default", c.PressurePreset == defaults.PressurePreset, $"{c.PressurePreset}");
    }

    private static void Case27()
    {
        string? KeepAs() => Config.KeepAs;
        var shortRing = JsonNode.Parse(new Config().ToJson())!;
        var ring = shortRing["Radial"]!.AsArray();
        ring.RemoveAt(7);
        ring.RemoveAt(6);
        // One after another in one process: KeepAs is static, and each way ends with its save.
        foreach (var (why, old) in new[] { ("bad", "this is { no JSON"), ("ring", shortRing.ToJsonString()), ("unread", new Config().ToJson()) })
        {
            Write(Config.ConfigPath, old);
            Config c;
            using (why == "unread" ? new FileStream(Config.ConfigPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None) : null)
                c = Config.Load();
            var kept = KeepAs();
            Check($"27 {why} load: KeepAs names a .{why}- file", kept?.StartsWith($"{Config.ConfigPath}.{why}-") == true, kept ?? "null");
            Check($"27 {why} load: no such file yet", Files($"settings.json.{why}-*").Length == 0);
            Thread.Sleep(1100);
            c.Clone().Save();
            var files = Files($"settings.json.{why}-*");
            Check($"27 {why} save: old text under that name, the only one",
                files.Length == 1 && files[0] == kept && File.ReadAllText(files[0]) == old, string.Join(", ", files));
            Check($"27 {why} save: KeepAs null", KeepAs() is null, KeepAs());
        }
        Config.Load();
        Check("27 good file: KeepAs null", KeepAs() is null, KeepAs());
    }

    private static void Case28()
    {
        // Report descriptor of one application collection: tip and two barrel bits, then the fields given.
        static byte[] Digitizer(string usage, string reportId, string fields) => Convert.FromHexString((
            "05 0D" +                       // usage page: digitizer
            "09 " + usage +                 // usage: 02 pen, 04 touch screen
            "A1 01" +                       // collection: application
            "85 " + reportId +              // report id (14 = 20)
            "09 20 A1 00" +                 // usage stylus, collection: physical
            "09 42 09 44 09 5A" +           // tip, barrel, secondary barrel
            "15 00 25 01 75 01 95 03 81 02" + // logical 0..1, three 1-bit inputs
            "95 05 81 03" +                 // five bits of padding
            fields +
            "C0 C0").Replace(" ", ""));
        // Each value field is 16 bits. Above 127 a logical maximum needs 26 xx xx,
        // above 32767 the 4-byte item 27 xx xx xx xx (little endian).
        static string X(string max) => "05 01 09 30" + max + "75 10 95 01 81 02";
        static string Y(string max) => "05 01 09 31" + max + "75 10 95 01 81 02";
        static string Pressure(string max) => "05 0D 09 30" + max + "75 10 95 01 81 02";
        var other = X("27 A4 86 00 00")      // 34468
            + Y("26 26 54")                  // 21542
            + Pressure("26 FF 0F");          // 4095
        var same = X("26 E6 75")             // 30182
            + Y("26 B0 49")                  // 18864
            + Pressure("26 C4 09");          // 2500

        FakeHidDevice Device(int collection, byte[] descriptor) =>
            new($@"\\?\hid#WACF2200&col{collection:00}", 0x1111, 0x0001, "Fake", descriptor);
        // Three mouse buttons and relative X/Y: no pen, no report id.
        var mouse = Device(1, Convert.FromHexString(
            "05010902A1010901A10005091901290315002501950375018102950175058103050109300931158125" +
            "7F750895028106C0C0"));
        var shipped = KnownPenProfiles.LayoutByPathKeyword["WACF2200"];
        void Range(string name, PenReportLayout expected, params FakeHidDevice[] devices)
        {
            var got = new PenProfileResolver(new OtdProfileIndex(), devices).ResolveActiveInput()?.Layout;
            Check(name, got == expected,
                got is null ? "no binding" : $"got {got.MaxX}/{got.MaxY}/{got.MaxPressure}" +
                    (got with { MaxX = expected.MaxX, MaxY = expected.MaxY, MaxPressure = expected.MaxPressure } == expected
                        ? "" : ", other fields differ too"));
        }

        Range("28a the device's X and Y, the pressure maximum from the profile (since 9530a33)",
            shipped with { MaxX = 34468, MaxY = 21542 }, mouse, Device(2, Digitizer("02", "14", other)));
        Range("28e only X declared: only X replaced",
            shipped with { MaxX = 34468 }, Device(2, Digitizer("02", "14", X("27 A4 86 00 00"))));
    }

    private static void Case28c()
    {
        // Report descriptor of one application collection: tip and two barrel bits, then the fields given.
        static byte[] Digitizer(string usage, string reportId, string fields) => Convert.FromHexString((
            "05 0D" +                       // usage page: digitizer
            "09 " + usage +                 // usage: 02 pen, 04 touch screen
            "A1 01" +                       // collection: application
            "85 " + reportId +              // report id (14 = 20)
            "09 20 A1 00" +                 // usage stylus, collection: physical
            "09 42 09 44 09 5A" +           // tip, barrel, secondary barrel
            "15 00 25 01 75 01 95 03 81 02" + // logical 0..1, three 1-bit inputs
            "95 05 81 03" +                 // five bits of padding
            fields +
            "C0 C0").Replace(" ", ""));
        // Each value field is 16 bits. Above 127 a logical maximum needs 26 xx xx,
        // above 32767 the 4-byte item 27 xx xx xx xx (little endian).
        static string X(string max) => "05 01 09 30" + max + "75 10 95 01 81 02";
        static string Y(string max) => "05 01 09 31" + max + "75 10 95 01 81 02";
        static string Pressure(string max) => "05 0D 09 30" + max + "75 10 95 01 81 02";
        var other = X("27 A4 86 00 00")      // 34468
            + Y("26 26 54")                  // 21542
            + Pressure("26 FF 0F");          // 4095
        var same = X("26 E6 75")             // 30182
            + Y("26 B0 49")                  // 18864
            + Pressure("26 C4 09");          // 2500

        FakeHidDevice Device(int collection, byte[] descriptor) =>
            new($@"\\?\hid#WACF2200&col{collection:00}", 0x1111, 0x0001, "Fake", descriptor);
        // Three mouse buttons and relative X/Y: no pen, no report id.
        var mouse = Device(1, Convert.FromHexString(
            "05010902A1010901A10005091901290315002501950375018102950175058103050109300931158125" +
            "7F750895028106C0C0"));
        var shipped = KnownPenProfiles.LayoutByPathKeyword["WACF2200"];
        void Range(string name, PenReportLayout expected, params FakeHidDevice[] devices)
        {
            var got = new PenProfileResolver(new OtdProfileIndex(), devices).ResolveActiveInput()?.Layout;
            Check(name, got == expected,
                got is null ? "no binding" : $"got {got.MaxX}/{got.MaxY}/{got.MaxPressure}" +
                    (got with { MaxX = expected.MaxX, MaxY = expected.MaxY, MaxPressure = expected.MaxPressure } == expected
                        ? "" : ", other fields differ too"));
        }

        // Without these the controls could pass because a descriptor above cannot be read at all.
        static string Declared(FakeHidDevice device)
        {
            var found = "";
            foreach (var report in device.GetReportDescriptor().InputReports)
            {
                found += $"id{report.ReportID}";
                foreach (var item in report.DataItems)
                    foreach (var usage in item.Usages.GetAllValues())
                        if (usage is 0x00010030 or 0x00010031 or 0x000D0030) found += $" {item.LogicalMaximum}";
            }
            return found;
        }
        Check("28c premise: the shipped profile",
            shipped is { ReportId: 20, MaxX: 30182, MaxY: 18864, MaxPressure: 2500 }, shipped.ToString());
        foreach (var (name, fields, id, expected) in new[]
        {
            ("other", other, "14", "id20 34468 21542 4095"), ("same", same, "14", "id20 30182 18864 2500"),
            ("bits only", "", "14", "id20"), ("report id 1", other, "01", "id1 34468 21542 4095"),
        })
        {
            var got = Declared(Device(2, Digitizer("02", id, fields)));
            Check($"28c premise: descriptor {name}", got == expected, got);
        }
        Range("28b declared equal to the profile's: the profile's", shipped, Device(2, Digitizer("02", "14", same)));
        Range("28c no X/Y/pressure fields: the profile's", shipped, Device(2, Digitizer("02", "14", "")));
        Range("28d another report id: the profile's", shipped, Device(2, Digitizer("02", "01", other)));
        Range("28f a touch screen collection is ignored", shipped, Device(2, Digitizer("04", "14", other)));
    }

    private static void Case29()
    {
        var folder = AppPaths.UserProfilesDirectory;
        const string report = "\"reportId\":1,\"statusByteOffset\":1,\"button0Mask\":8,\"button1Mask\":2,\"tipMask\":1," +
            "\"inRangeMask\":32,\"xOffset\":2,\"yOffset\":4,\"pressureOffset\":6";
        foreach (var (keyword, extra) in new[] { ("ERASER29", ",\"eraserMask\":16"), ("PLAIN29", "") })
            Write(Path.Combine(folder, keyword + ".json"),
                $"{{\"name\":\"{keyword}\",\"pathKeyword\":\"{keyword}\",\"buttonCount\":2,\"maxX\":100,\"maxY\":100," +
                $"\"maxPressure\":100,\"report\":{{{report}{extra}}}}}");
        var eraser = KnownPenProfiles.LayoutByPathKeyword["ERASER29"];
        var plain = KnownPenProfiles.LayoutByPathKeyword["PLAIN29"];
        Check("29 eraserMask 16 read", eraser.EraserMask == 16, $"{eraser.EraserMask}");
        foreach (var (bits, expected) in new[] { (1, true), (16, true), (17, true), (8, false), (32, false), (0, false) })
            Check($"29 IsTouch({bits}) {expected}", eraser.IsTouch(bits) == expected);
        Check("29 no key: EraserMask 0", plain.EraserMask == 0, $"{plain.EraserMask}");
        Check("29 no key: IsTouch(16) false", !plain.IsTouch(16));
    }

    private static void Case30()
    {
        var folder = AppPaths.UserProfilesDirectory;
        string Profile(string keyword, int maxX, string inRange) =>
            $"{{\"name\":\"{keyword}\",\"pathKeyword\":\"{keyword}\",\"buttonCount\":2,\"maxX\":{maxX},\"maxY\":100," +
            "\"maxPressure\":100,\"report\":{\"reportId\":1,\"statusByteOffset\":1,\"button0Mask\":8,\"button1Mask\":2," +
            $"\"tipMask\":1,{inRange}\"xOffset\":2,\"yOffset\":4,\"pressureOffset\":6}}}}";
        Write(Path.Combine(folder, "good.json"), Profile("GOOD30", 100, "\"inRangeMask\":32,"));
        Write(Path.Combine(folder, "zero.json"), Profile("ZERO30", 0, "\"inRangeMask\":32,"));
        Write(Path.Combine(folder, "text.json"), "this is { no JSON");
        Write(Path.Combine(folder, "noinrange.json"), Profile("NORANGE30", 100, ""));
        var layouts = KnownPenProfiles.LayoutByPathKeyword;
        Check("30 good profile in use", layouts.ContainsKey("GOOD30"));
        Check("30 profile without inRangeMask in use", layouts.ContainsKey("NORANGE30"));
        Check("30 maxX 0 not in use", !layouts.ContainsKey("ZERO30"));
        var entries = KnownPenProfiles.Refused;
        var names = string.Join(", ", entries.Select(e => Path.GetFileName(e.File)).OrderBy(n => n, StringComparer.Ordinal));
        Check("30 Refused lists the two bad files", names == "text.json, zero.json", names);
        Check("30 every refusal has a reason", entries.Count > 0 && entries.All(e => !string.IsNullOrWhiteSpace(e.Reason)));
    }

    private static void Case32()
    {
        var current = Log.CurrentPath;
        var previous = Path.Combine(AppPaths.LogDirectory, "sky-feather.previous.log");
        Write(current, new string('x', 2_000_100));
        // A folder that is not empty under the name of the previous log: the move fails.
        Write(Path.Combine(previous, "held"), "held");
        bool Has(string path, string text) => File.Exists(path) && File.ReadAllText(path).Contains(text);
        Log.Write("TEST", "first-line");
        Check("32 rotation fails: the line is written", Has(current, "first-line"));
        Log.Write("TEST", "second-line");
        Check("32 rotation fails: a second line too", Has(current, "second-line"));
        Directory.Delete(previous, recursive: true);
        Log.Write("TEST", "third-line");
        Check("32 control: the next write rotates",
            File.Exists(previous) && new FileInfo(previous).Length > 2_000_000 &&
            Has(current, "third-line") && new FileInfo(current).Length < 10_000);
    }

    private static void Case33c()
    {
        var old = new Config { LowerButton = new("Mine", ActionKind.Keys, "CTRL+Q") }.ToJson();
        Write(Config.ConfigPath, old);
        Config copy;
        using (new FileStream(Config.ConfigPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            copy = Config.Load().Clone();
            copy.Language = "RU";
            try
            {
                copy.Save();
                Check("33c locked: Save throws IOException", false, "no exception");
            }
            catch (Exception ex)
            {
                Check("33c locked: Save throws IOException", ex is IOException, ex.GetType().Name);
            }
        }
        Check("33c locked: settings.json unchanged", File.Exists(Config.ConfigPath) && File.ReadAllText(Config.ConfigPath) == old);
        // A partial kept file is allowed; it is named. A whole one would mean the save went on.
        var partial = Files("settings.json.unread-*");
        foreach (var path in partial)
            Console.WriteLine($"      partial kept file: {Path.GetFileName(path)}, {new FileInfo(path).Length} bytes");
        Check("33c locked: no whole kept file", partial.All(p => File.ReadAllText(p) != old), $"{partial.Length}");
        copy.Save();
        Check("33c unlocked: new content in settings.json", File.ReadAllText(Config.ConfigPath) == copy.ToJson());
        var unread = Files("settings.json.unread-*");
        Check("33c unlocked: old content in a .unread-", unread.Count(p => File.ReadAllText(p) == old) == 1, $"{unread.Length} files");
    }

    private static void Case35()
    {
        void After3(string name, int time, int other, bool want) =>
            Check($"35 IsAfter {name}", PenTime.IsAfter(time, other) == want, $"({time}, {other}) is not {want}");
        void Bounce3(string name, int? last, int press, bool want) =>
            Check($"35 IsBounce {name}", PenTime.IsBounce(last, press) == want, $"({last?.ToString() ?? "null"}, {press}) is not {want}");
        After3("1 ms after", 1001, 1000, true);
        After3("equal", 1000, 1000, false);
        After3("1 ms before", 999, 1000, false);
        var low = int.MaxValue - 10;
        var high = unchecked(int.MaxValue + 20);
        After3("across the wrap", high, low, true);
        After3("across the wrap, reversed", low, high, false);
        After3("across zero", 5, -5, true);
        After3("across zero, reversed", -5, 5, false);
        Bounce3("never", null, 1000, false);
        Bounce3("never, press 0", null, 0, false);
        Bounce3("never, press 50", null, 50, false);
        Bounce3("30 ms", 1000, 1030, true);
        Bounce3("0 ms", 1000, 1000, true);
        Bounce3("99 ms", 1000, 1099, true);
        Bounce3("100 ms", 1000, 1100, false);
        Bounce3("250 ms", 1000, 1250, false);
        Bounce3("30 ms across the wrap", low, unchecked(low + 30), true);
        Bounce3("250 ms across the wrap", low, unchecked(low + 250), false);
        Bounce3("30 days", 1000, unchecked(1000 + (int)2_592_000_000u), false);
        Bounce3("5 ms backwards", 1005, 1000, true);
    }

    private static void Case39()
    {
        foreach (var (entry, expected) in new (string?, bool)[]
        {
            (@"""C:\Users\me\AppData\Local\SkyFeather\current\sky-feather.exe"" --autostart", false),
            (@"""D:\old\SKY-FEATHER.EXE""", false),
            (@"C:\Program Files\Sky Feather\sky-feather.exe --autostart", false),
            ("sky-feather.exe", false), ("", false), ("   ", false), (null, false),
            (@"wscript.exe ""C:\me\start-later.vbs""", true),
            (@"""C:\Program Files\Later\later.exe"" 30 ""C:\x\sky-feather.exe""", true),
            (@"wscript.exe ""C:\me\later.vbs"" ""C:\x\sky-feather.exe""", true),
            (@"cmd /c C:\x\sky-feather.exe", true),
            (@"""C:\Windows\System32\cmd.exe"" /c ""C:\x\sky-feather.exe""", true),
            (@"C:\Windows\System32\cmd /c C:\x\sky-feather.exe", true),
            (@"C:\me\sky-feather.exe.bak\run.cmd", true),
        })
        {
            var got = AutoStartManager.IsPersonsCommand(entry);
            Check($"39 {entry ?? "null"} -> {expected}", got == expected, $"{got}");
        }
    }

    private static void Case40()
    {
        var got = AutoStartManager.KeptSettingsSayOn();
        Check("40 no settings file: false", !got && Files("settings.json*").Length == 0, $"{got}");
        foreach (var on in new[] { true, false })
        {
            Write(Config.ConfigPath, new Config { AutoStartEnabled = on }.ToJson());
            got = AutoStartManager.KeptSettingsSayOn();
            Check($"40 saved {on}: {on}", got == on, $"{got}");
        }
        const string damaged = "{ this is no JSON";
        Write(Config.ConfigPath, damaged);
        try
        {
            got = AutoStartManager.KeptSettingsSayOn();
            Check("40 damaged file: throws", false, $"returned {got}");
        }
        catch (Exception)
        {
            Check("40 damaged file: throws", true);
        }
        Check("40 settings.json unchanged", File.ReadAllText(Config.ConfigPath) == damaged);
        Check("40 no other settings.json* file", Files("settings.json*").Length == 1, $"{Files("settings.json*").Length}");
    }

    private static void Case41()
    {
        var beside = AppPaths.ProfilesDirectory;
        var shippedFile = Path.Combine(beside, "wacf2200.json");
        var text = File.ReadAllText(shippedFile);
        Check("41 premise: the shipped file has 30182 once", text.Split("30182").Length == 2);
        var pen = JsonNode.Parse(text)!;
        pen["pathKeyword"] = "NEWPEN41";
        var added = Path.Combine(beside, "newpen.json");
        Write(added, pen.ToJsonString());
        try
        {
            var layouts = KnownPenProfiles.LayoutByPathKeyword;
            bool Own(string keyword) => KnownPenProfiles.PersonsOwn.Contains(keyword, StringComparer.OrdinalIgnoreCase);
            Check("41 both in use", layouts.ContainsKey("NEWPEN41") && layouts.ContainsKey("WACF2200"));
            Check("41 the added file is the person's", Own("NEWPEN41"));
            Check("41 the unchanged shipped file is not", !Own("WACF2200"));
        }
        finally
        {
            File.Delete(added);
        }
    }

    private static void Case41b()
    {
        var beside = AppPaths.ProfilesDirectory;
        var shippedFile = Path.Combine(beside, "wacf2200.json");
        var text = File.ReadAllText(shippedFile);
        Check("41b premise: the shipped file has 30182 once", text.Split("30182").Length == 2);
        File.WriteAllText(shippedFile, text.Replace("30182", "30000"));
        try
        {
            var layouts = KnownPenProfiles.LayoutByPathKeyword;
            bool Own(string keyword) => KnownPenProfiles.PersonsOwn.Contains(keyword, StringComparer.OrdinalIgnoreCase);
            Check("41b WACF2200 is the person's", Own("WACF2200"));
            Check("41b layout MaxX 30000", layouts["WACF2200"].MaxX == 30000, $"{layouts["WACF2200"].MaxX}");
            // As in case 28: a pen collection that declares X 34468, Y 21542, pressure 4095.
            var descriptor = Convert.FromHexString((
                "05 0D 09 02 A1 01 85 14 09 20 A1 00 09 42 09 44 09 5A 15 00 25 01 75 01 95 03 81 02 95 05 81 03" +
                "05 01 09 30 27 A4 86 00 00 75 10 95 01 81 02" +
                "05 01 09 31 26 26 54 75 10 95 01 81 02" +
                "05 0D 09 30 26 FF 0F 75 10 95 01 81 02" +
                "C0 C0").Replace(" ", ""));
            var device = new FakeHidDevice(@"\\?\hid#WACF2200&col02", 0x1111, 0x0001, "Fake", descriptor);
            var got = new PenProfileResolver(new OtdProfileIndex(), new[] { device }).ResolveActiveInput()?.Layout;
            Check("41b resolved range stays 30000 x 18864", got is { MaxX: 30000, MaxY: 18864 },
                got is null ? "no binding" : $"got {got.MaxX}/{got.MaxY}");
        }
        finally
        {
            File.WriteAllText(shippedFile, text);
        }
    }

    private static void Case41c()
    {
        var beside = AppPaths.ProfilesDirectory;
        var shippedFile = Path.Combine(beside, "wacf2200.json");
        var text = File.ReadAllText(shippedFile);
        Check("41c premise: the shipped file has 30182 once", text.Split("30182").Length == 2);
        var added = Path.Combine(beside, "aaa.json");
        Write(added, text.Replace("30182", "29000"));
        try
        {
            var layouts = KnownPenProfiles.LayoutByPathKeyword;
            bool Own(string keyword) => KnownPenProfiles.PersonsOwn.Contains(keyword, StringComparer.OrdinalIgnoreCase);
            Check("41c WACF2200 is the person's", Own("WACF2200"));
            Check("41c layout MaxX 29000", layouts["WACF2200"].MaxX == 29000, $"{layouts["WACF2200"].MaxX}");
        }
        finally
        {
            File.Delete(added);
        }
    }

    private static void Case41d()
    {
        var beside = AppPaths.ProfilesDirectory;
        var shippedFile = Path.Combine(beside, "wacf2200.json");
        var text = File.ReadAllText(shippedFile);
        Check("41d premise: the shipped file has 30182 once", text.Split("30182").Length == 2);
        var added = Path.Combine(beside, "zzz.json");
        Write(added, text.Replace("30182", "29000"));
        try
        {
            var layouts = KnownPenProfiles.LayoutByPathKeyword;
            bool Own(string keyword) => KnownPenProfiles.PersonsOwn.Contains(keyword, StringComparer.OrdinalIgnoreCase);
            Check("41d WACF2200 is the person's", Own("WACF2200"));
            Check("41d layout MaxX 29000", layouts["WACF2200"].MaxX == 29000, $"{layouts["WACF2200"].MaxX}");
        }
        finally
        {
            File.Delete(added);
        }
    }

    private static void Case42()
    {
        var folder = AppPaths.UserProfilesDirectory;
        // File letter, the eraserMask text (null: no key), expected mask, whether the log must say so.
        var profiles = new (string Id, string? Text, byte Mask, bool Bad)[]
        {
            ("a", "null", 0, true), ("b", "\"16\"", 0, true), ("c", "256", 0, true), ("d", "-1", 0, true),
            ("e", "1.5", 0, true), ("f", "true", 0, true), ("g", "8", 0, true), ("h", "2", 0, true),
            ("i", "48", 0, true), ("j", "16", 16, false), ("k", "0", 0, false), ("l", null, 0, false),
        };
        foreach (var p in profiles)
            Write(Path.Combine(folder, $"mask-{p.Id}.json"),
                $"{{\"name\":\"M\",\"pathKeyword\":\"MASK-{p.Id}\",\"buttonCount\":2,\"maxX\":100,\"maxY\":100," +
                "\"maxPressure\":100,\"report\":{\"reportId\":1,\"statusByteOffset\":1,\"button0Mask\":8," +
                "\"button1Mask\":2,\"tipMask\":1,\"inRangeMask\":32,\"xOffset\":2,\"yOffset\":4,\"pressureOffset\":6" +
                (p.Text is null ? "" : ",\"eraserMask\":" + p.Text) + "}}");
        var layouts = KnownPenProfiles.LayoutByPathKeyword;
        var refused = KnownPenProfiles.Refused.Select(e => Path.GetFileName(e.File)).ToArray();
        var lines = LogText().Split('\n');
        foreach (var p in profiles)
        {
            var file = $"mask-{p.Id}.json";
            var shown = p.Text ?? "no key";
            var mask = layouts.TryGetValue($"MASK-{p.Id}", out var layout)
                ? (byte?)layout.EraserMask : null;
            Check($"42 {shown}: in use, EraserMask {p.Mask}", mask == p.Mask, mask?.ToString() ?? "not in use");
            Check($"42 {shown}: not refused", !refused.Contains(file));
            var about = lines.Where(l => l.Contains(file) && l.Contains("eraserMask", StringComparison.OrdinalIgnoreCase)).ToArray();
            if (p.Bad)
            {
                // The value as a word of its own, not as digits of the time or of a path.
                var word = @"(?<!\w|\d[.\-:/])" + System.Text.RegularExpressions.Regex.Escape(p.Text!) + @"(?!\w|[.\-:/]\w)";
                var count = about.Count(l => System.Text.RegularExpressions.Regex.IsMatch(l, word));
                Check($"42 {shown}: one log line with the file and the value", count == 1, $"{count} of {about.Length}");
            }
            else Check($"42 {shown}: no log line", about.Length == 0, about.FirstOrDefault());
        }
    }

    private static void Case43()
    {
        var beside = AppPaths.ProfilesDirectory;
        var broken = new[] { Path.Combine(AppPaths.UserProfilesDirectory, "broken.json"), Path.Combine(beside, "broken.json") };
        try
        {
            foreach (var path in broken) Write(path, "this is { no JSON");
            _ = KnownPenProfiles.LayoutByPathKeyword;
            var entries = KnownPenProfiles.Refused;
            foreach (var (place, path) in new[] { ("data folder", broken[0]), ("program folder", broken[1]) })
            {
                var entry = entries.FirstOrDefault(e => e.File == path);
                if (entry is null)
                {
                    Check($"43 {place}: refused", false, "not listed");
                    continue;
                }
                Check($"43 {place}: PersonsOwn true", entry.PersonsOwn);
                Check($"43 {place}: has a reason", !string.IsNullOrWhiteSpace(entry.Reason));
            }
            Check("43 the good shipped file is not refused", !entries.Any(e => Path.GetFileName(e.File) == "wacf2200.json"));
        }
        finally
        {
            File.Delete(broken[1]);
        }
    }

    private static void Case44()
    {
        var text = new Config().ToJson();
        Check("44 premise: the places to edit",
            text.Contains("\"PressurePreset\": 3") && text.Contains("\"LowerButton\": {") && text.Contains("\"Language\": \"EN\""));
        text = text.Replace("\"PressurePreset\": 3", "\"PressurePreset\": 5")
            .Replace("\"LowerButton\": {", "\"LowerButton\": {\"Name\":\"First\",\"Extra\":1,\"Extra\":{\"v\":2},");
        text = text[..text.LastIndexOf('}')] + ",\"Language\":\"RU\",\"Future\":1," +
            "\"Future\":{\"a\":null,\"b\":[1,null],\"c\":1,\"c\":2},\"PressurePreset\":null}";
        Write(Config.ConfigPath, text);
        var c = Config.Load();
        Check("44 last ones win", c.Language == "RU" && c.LowerButton.Name == "Undo -" && c.PressurePreset == 3,
            $"{c.Language}, {c.LowerButton.Name}, {c.PressurePreset}");
        Check("44 KeepAs null", Config.KeepAs is null, Config.KeepAs);
        Check("44 not a fresh install", !c.IsFreshInstall);
        c.Clone().Save();
        var saved = File.ReadAllText(Config.ConfigPath);
        var bare = System.Text.RegularExpressions.Regex.Replace(saved, @"\s", "");
        Check("44 Future once, with its nulls and both c",
            bare.Split("\"Future\":").Length == 2 && bare.Contains("\"Future\":{\"a\":null,\"b\":[1,null],\"c\":1,\"c\":2}"), bare);
        Check("44 LowerButton's unknown key once, the last value",
            bare.Split("\"Extra\":").Length == 2 && bare.Contains("\"Extra\":{\"v\":2}"), bare);
    }

    // The program compares GetMessageTime() of a pen report's WM_INPUT with Environment.TickCount (PenTime).
    // A key that does nothing gives a real raw input message to prove that the two are one clock.
    // Not from the harness. A fresh account (the runner's is one) has no Run key at all.
    private static void AutoStartWithoutRunKey()
    {
        const string run = @"Software\Microsoft\Windows\CurrentVersion\Run";
        bool absent;
        using (var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(run, false))
        {
            absent = key is null;
            if (key is { ValueCount: 0, SubKeyCount: 0 })
            {
                Microsoft.Win32.Registry.CurrentUser.DeleteSubKey(run, false);
                absent = true;
            }
        }
        Console.WriteLine(absent ? "      no Run key on this account" : "      the Run key holds other entries: only the switch is checked");
        Check("autostart is off to begin with", !AutoStartManager.IsEnabled());
        AutoStartManager.SetEnabled(false);
        Check("switching off without a Run key does nothing", !AutoStartManager.IsEnabled());
        AutoStartManager.SetEnabled(true);
        Check("switched on", AutoStartManager.IsEnabled());
        AutoStartManager.SetEnabled(false);
        Check("switched off again", !AutoStartManager.IsEnabled());
    }

    // The name of a binding is as long as the menu shows whole: the rule, the menu's measure, and the field of
    // the editor on a real desktop.
    private static void NameLimit()
    {
        static string Show((string Name, int Caret)? kept) => kept is var (name, caret) ? $"{name}|{caret}" : "kept";
        // Five letters fit, and no word may stand third.
        static bool Five(string name) => name.Length <= 5 && name.Split(' ').Length <= 2;
        void Rule(string label, string before, string after, int caret, string expected, Func<string, bool>? fits = null)
        {
            var got = Show(BindingEditorWindow.Limited(before, after, caret, fits ?? Five));
            Check($"rule: {label}", got == expected, got);
        }
        Rule("a name that fits is kept", "abcd", "abcde", 5, "kept");
        Rule("a letter more at the end", "abcde", "abcdef", 6, "abcde|5");
        Rule("a letter more in the middle", "abcde", "abXcde", 3, "abcde|2");
        Rule("a letter more at the start", "abcde", "Xabcde", 1, "abcde|0");
        Rule("the same letter at the start", "mmmmm", "mmmmmm", 1, "mmmmm|0");
        Rule("a paste into an empty field", "", "abcdefgh", 8, "abcde|5");
        Rule("a paste in the middle", "ab", "aXYZWb", 5, "aXYZb|4");
        Rule("a paste over a selection", "abcde", "aXYZWVe", 6, "aXYZe|4");
        Rule("a third word", "ab c", "ab c d", 6, "ab c|4");
        Rule("a letter of two halves is not cut", "", "ab\U0001F600\U0001F600", 6, "ab\U0001F600|4");
        Rule("joined words are not taken", "b c", "bc", 1, "b c|2", name => !name.Contains("bc"));
        Rule("a name from outside loses its end", "abcdefg", "abcdef", 6, "abc|3", name => name.Length <= 3);
        Rule("a caret outside the text is its end", "abc", "abcd", 9, "abc|3", name => name.Length <= 3);

        Check("an empty name: a label that fits is the name",
            BindingEditorWindow.DefaultName("Right click", name => name.Length <= 12) == "Right click");
        Check("an empty name: of a longer label the part that fits",
            BindingEditorWindow.DefaultName("Right mouse button", name => name.Length <= 12) == "Right mouse",
            BindingEditorWindow.DefaultName("Right mouse button", name => name.Length <= 12));

        // The windows of the program belong to a thread of their own kind.
        var desktop = new Thread(() =>
        {
            try
            {
                NameLimitOnDesktop();
            }
            catch (Exception ex)
            {
                Check("name limit on the desktop threw", false, ex.ToString());
            }
        });
        desktop.SetApartmentState(ApartmentState.STA);
        desktop.Start();
        desktop.Join();
    }

    private static void NameLimitOnDesktop()
    {
        foreach (var name in new[] { "", "Undo", "Brush size", "Copy the whole page" })
            Check($"the menu shows all of \"{name}\"", RadialRenderer.NameFits(name));
        foreach (var name in new[] { "A very long name of an action that no sector has room for at all", new string('m', 60) })
            Check($"the menu does not show all of \"{name}\"", !RadialRenderer.NameFits(name));

        // A name left empty becomes the label of the action: the menu shows every label whole.
        foreach (var language in new[] { "EN", "UA", "RU" })
        {
            Localization.SetLanguage(language);
            foreach (var key in new[] { "Disabled", "Keys", "Program", "RightClick" })
                Check($"{language}: the menu shows all of the label \"{Localization.T(key)}\"", RadialRenderer.NameFits(Localization.T(key)));
        }
        Localization.SetLanguage("EN");
        Check("the menu shows all of the label \"Radial Menu\"", RadialRenderer.NameFits("Radial Menu"));

        // The centre: a sign for the actions that have one, the name of any other on one short line.
        Check("the centre of a right click shows the mouse",
            RadialRenderer.GlyphFor(new ButtonBinding("Right Click", ActionKind.RightClick, "")) == RadialRenderer.RightClickGlyph);
        Check("the centre that does nothing shows the cross",
            RadialRenderer.GlyphFor(new ButtonBinding("Any name", ActionKind.None, "")) == RadialRenderer.CancelGlyph);
        Check("the centre of keys shows their name", RadialRenderer.GlyphFor(new ButtonBinding("Esc", ActionKind.Keys, "ESC")) == "Esc");
        Check("the centre shows all of \"Esc\"", RadialRenderer.CenterNameFits(ActionKind.Keys, "Esc"));
        Check("the centre does not show all of the name \"Right Click\"", !RadialRenderer.CenterNameFits(ActionKind.Keys, "Right Click"));
        Check("a sign needs no room for a name", RadialRenderer.CenterNameFits(ActionKind.RightClick, "Right Click"));
        foreach (var glyph in new[] { RadialRenderer.CancelGlyph, RadialRenderer.RightClickGlyph, "Esc", "A name the centre has no room for" })
        {
            var cache = RadialRenderer.BuildBitmapCache(new Config().Radial, glyph, 25);
            Check($"the menu is drawn with \"{glyph}\" in its centre", cache is not null);
        }
        var centre = new BindingEditorWindow("centre", "Right Click", ActionKind.RightClick, "", center: true);
        Check("the centre's right click keeps its name", centre.BindingName.Text == "Right Click", centre.BindingName.Text);
        Check("the centre's first action closes the menu", centre.ActionType.Items[0]?.ToString() == Localization.T("CloseMenu"));
        centre.ActionType.SelectedIndex = 1;
        var cut = centre.BindingName.Text;
        Console.WriteLine($"      turned into keys, the centre's name is \"{cut}\"");
        Check("turned into keys, the centre's name is what the centre shows",
            cut.Length > 0 && "Right Click".StartsWith(cut) && cut != "Right Click" && RadialRenderer.CenterNameFits(ActionKind.Keys, cut), cut);
        centre.Close();

        const string old = "A very long name of an action that no sector has room for at all";
        var editor = new BindingEditorWindow("target", old, ActionKind.Keys, "CTRL+Z");
        var shown = editor.BindingName.Text;
        Console.WriteLine($"      of the old name the field holds \"{shown}\"");
        Check("an old long name: the field holds its start, and it fits",
            shown.Length > 0 && old.StartsWith(shown) && RadialRenderer.NameFits(shown), shown);
        Check("an old long name: a letter more of it would not fit", !RadialRenderer.NameFits(old[..(shown.Length + 1)]));

        editor.Show();
        try
        {
            void Type(string text)
            {
                var composition = new System.Windows.Input.TextComposition(System.Windows.Input.InputManager.Current, editor.BindingName, text);
                editor.BindingName.RaiseEvent(new System.Windows.Input.TextCompositionEventArgs(System.Windows.Input.Keyboard.PrimaryDevice, composition)
                {
                    RoutedEvent = System.Windows.Input.TextCompositionManager.TextInputEvent
                });
            }
            editor.BindingName.Focus();
            editor.BindingName.Text = "";
            Type("a");
            if (editor.BindingName.Text != "a")
            {
                Console.WriteLine($"      typing does not reach the field on this desktop (\"{editor.BindingName.Text}\"): the paste is checked alone");
            }
            else
            {
                editor.BindingName.Text = "";
                for (var i = 0; i < 60; i++) Type("m");
                var typed = editor.BindingName.Text;
                Console.WriteLine($"      of 60 typed letters the field holds {typed.Length}");
                Check("typing stops where the name stops fitting",
                    typed.Length is > 0 and < 60 && typed.All(letter => letter == 'm') && RadialRenderer.NameFits(typed) && !RadialRenderer.NameFits(typed + "m"), typed);
                Check("the caret stands at the end", editor.BindingName.CaretIndex == typed.Length, $"{editor.BindingName.CaretIndex}");
                editor.BindingName.CaretIndex = 0;
                Type("m");
                Check("a letter more at the start is not taken", editor.BindingName.Text == typed, editor.BindingName.Text);
                Check("the caret stays at the start", editor.BindingName.CaretIndex == 0, $"{editor.BindingName.CaretIndex}");
            }

            // A paste is a change of the selection's text.
            editor.BindingName.Text = "";
            editor.BindingName.SelectedText = new string('m', 60);
            var pasted = editor.BindingName.Text;
            Console.WriteLine($"      of 60 pasted letters the field holds {pasted.Length}");
            Check("of a paste the start that fits stays",
                pasted.Length is > 0 and < 60 && RadialRenderer.NameFits(pasted) && !RadialRenderer.NameFits(pasted + "m"), pasted);
        }
        finally
        {
            editor.Close();
        }
    }

    private static void RawInputClock()
    {
        var window = new RawInputWindow();
        window.CreateHandle(new System.Windows.Forms.CreateParams { Parent = new IntPtr(-3) }); // HWND_MESSAGE
        try
        {
            RawInputDevice[] keyboard = [new() { UsagePage = 1, Usage = 6, Flags = 0x100, Target = window.Handle }]; // RIDEV_INPUTSINK
            if (!RegisterRawInputDevices(keyboard, 1, (uint)Marshal.SizeOf<RawInputDevice>()))
            {
                Check("raw input registered", false, $"error {Marshal.GetLastWin32Error()}");
                return;
            }
            Input[] keys =
            [
                new() { Type = 1, Data = new() { Keyboard = new() { Vk = 0xE8 } } }, // INPUT_KEYBOARD, unassigned key
                new() { Type = 1, Data = new() { Keyboard = new() { Vk = 0xE8, Flags = 2 } } }, // KEYEVENTF_KEYUP
            ];
            var before = Environment.TickCount;
            var sent = SendInput((uint)keys.Length, keys, Marshal.SizeOf<Input>());
            Check("the key was sent", sent == keys.Length, $"{sent} of {keys.Length}, error {Marshal.GetLastWin32Error()}");
            var watch = System.Diagnostics.Stopwatch.StartNew();
            while (window.Time is null && watch.ElapsedMilliseconds < 5000)
            {
                while (window.Time is null && PeekMessage(out var message, IntPtr.Zero, 0, 0, 1)) // PM_REMOVE
                    DispatchMessage(ref message);
                Thread.Sleep(1);
            }
            if (window.Time is not { } time)
            {
                Check("a WM_INPUT arrived", false, "no raw input reached the window (does the runner have an input desktop?)");
                return;
            }
            var after = window.After;
            var detail = $"before {before}, message {time}, after {after}";
            Console.WriteLine($"      {detail}");
            Check("a WM_INPUT arrived", true);
            Check("the message time is not before the send", unchecked(time - before) >= -16, detail);
            Check("the message time is not after its handling", unchecked(after - time) >= 0, detail);
            Check("the message time is less than 5 s old", unchecked(after - time) < 5000, detail);
            Check("PenTime: a time taken in the handler is after the event or equal",
                after == time || PenTime.IsAfter(after, time), detail);
            var now = PenTime.Now;
            Check("PenTime: a later time is after the event or equal", now == time || PenTime.IsAfter(now, time),
                $"message {time}, now {now}");
        }
        finally
        {
            RawInputDevice[] remove = [new() { UsagePage = 1, Usage = 6, Flags = 1 }]; // RIDEV_REMOVE
            RegisterRawInputDevices(remove, 1, (uint)Marshal.SizeOf<RawInputDevice>());
            window.DestroyHandle();
        }
    }

    private sealed class RawInputWindow : System.Windows.Forms.NativeWindow
    {
        public int? Time { get; private set; }
        public int After { get; private set; }

        protected override void WndProc(ref System.Windows.Forms.Message m)
        {
            if (m.Msg == 0x00FF && Time is null) // WM_INPUT
            {
                Time = GetMessageTime();
                After = Environment.TickCount;
            }
            base.WndProc(ref m);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDevice
    {
        public ushort UsagePage;
        public ushort Usage;
        public uint Flags;
        public IntPtr Target;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Input
    {
        public uint Type;
        public InputData Data;
    }

    // The mouse member is the largest one and gives the union the size SendInput expects.
    [StructLayout(LayoutKind.Explicit)]
    private struct InputData
    {
        [FieldOffset(0)] public MouseInput Mouse;
        [FieldOffset(0)] public KeyboardInput Keyboard;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MouseInput
    {
        public int X;
        public int Y;
        public uint MouseData;
        public uint Flags;
        public uint Time;
        public IntPtr ExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KeyboardInput
    {
        public ushort Vk;
        public ushort Scan;
        public uint Flags;
        public uint Time;
        public IntPtr ExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NativeMessage
    {
        public IntPtr Window;
        public uint Message;
        public IntPtr WParam;
        public IntPtr LParam;
        public uint Time;
        public int X;
        public int Y;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterRawInputDevices(RawInputDevice[] devices, uint count, uint size);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint SendInput(uint count, Input[] inputs, int size);

    [DllImport("user32.dll", EntryPoint = "PeekMessageW")]
    private static extern bool PeekMessage(out NativeMessage message, IntPtr window, uint min, uint max, uint remove);

    [DllImport("user32.dll", EntryPoint = "DispatchMessageW")]
    private static extern IntPtr DispatchMessage(ref NativeMessage message);

    [DllImport("user32.dll")]
    private static extern int GetMessageTime();
}
