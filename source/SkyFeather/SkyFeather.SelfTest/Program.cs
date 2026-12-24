using System.Text.Json;
using System.Text.Json.Nodes;
using SkyFeather;
using SkyFeather.Pens;

// Standalone sanity checks for the parts of Sky Feather that need no hardware:
// the configuration defaults and the pen profiles loaded from Profiles/*.json.
// This project is deliberately NOT part of the application build — run it by
// hand from this folder with `dotnet run`. Exit code 0 = all checks passed.

var failures = 0;

void Check(string name, bool ok, string? detail = null)
{
    Console.WriteLine(ok
        ? $"PASS  {name}"
        : $"FAIL  {name}{(detail is null ? "" : " — " + detail)}");
    if (!ok) failures++;
}

// --- configuration defaults -------------------------------------------------

var config = new Config();
Check("radial menu has 8 sectors", config.Radial.Count == 8, $"got {config.Radial.Count}");
Check("radial sector positions are unique",
    config.Radial.Select(sector => sector.Position).Distinct().Count() == config.Radial.Count);
Check("upper side button opens the radial menu", config.UpperButton.Kind == ActionKind.RadialMenu);
Check("radial centre is a right click", config.RadialCenter.Kind == ActionKind.RightClick);

// --- reading a settings file -------------------------------------------------

// The defaults as a file, changed by hand, and read back.
Config Edited(Action<JsonNode> change)
{
    var node = JsonNode.Parse(new Config().ToJson())!;
    change(node);
    return Config.Parse(node.ToJsonString());
}

var defaults = new Config();

var unknown = Edited(node => node["Radial"]![2]!["Kind"] = "Teleport");
Check("an unknown action name keeps the other bindings",
    unknown.LowerButton == defaults.LowerButton && unknown.UpperButton == defaults.UpperButton &&
    unknown.RadialCenter == defaults.RadialCenter &&
    unknown.Radial.Where((_, i) => i != 2).SequenceEqual(defaults.Radial.Where((_, i) => i != 2)));
Check("an unknown action name is no defined action", !Enum.IsDefined(unknown.Radial[2].Kind));
var writtenBack = JsonNode.Parse(unknown.ToJson())!["Radial"]![2]!["Kind"]!.GetValue<string>();
Check("an unknown action name is written back unchanged", writtenBack == "Teleport", $"got {writtenBack}");

var noValue = Edited(node => node["Radial"]![1]!["Value"] = null);
Check("a null value of a keys sector becomes empty",
    noValue.Radial[1].Kind == ActionKind.Keys && noValue.Radial[1].Value == "");

var nullMembers = Edited(node =>
{
    node["LowerButton"] = null;
    node["PressurePreset"] = null;
    node["Radial"] = null;
});
Check("null members give the defaults",
    nullMembers.LowerButton == defaults.LowerButton && nullMembers.PressurePreset == defaults.PressurePreset &&
    nullMembers.Radial.SequenceEqual(defaults.Radial));

var nullSector = Edited(node =>
{
    node["Radial"]![0]!["Name"] = "Kept";
    node["Radial"]![3] = null;
});
Check("a null sector gives that sector's default and keeps the others",
    nullSector.Radial.Count == 8 && nullSector.Radial[3] == defaults.Radial[3] && nullSector.Radial[0].Name == "Kept");

var refused = false;
try { Config.Parse("not JSON"); }
catch (JsonException) { refused = true; }
Check("text that is no JSON is refused", refused);

// --- pen profiles read from disk --------------------------------------------

var layouts = KnownPenProfiles.LayoutByPathKeyword;
Check("at least one pen profile loaded", layouts.Count > 0,
    "Profiles/*.json must sit next to the executable");

foreach (var (keyword, layout) in layouts)
{
    Check($"[{keyword}] report id is set", layout.ReportId != 0);
    Check($"[{keyword}] coordinate range is positive",
        layout.MaxX > 0 && layout.MaxY > 0, $"maxX={layout.MaxX} maxY={layout.MaxY}");
    Check($"[{keyword}] tip mask is set", layout.TipMask != 0);
    Check($"[{keyword}] the two side buttons use different bits",
        layout.Button0Mask != layout.Button1Mask,
        $"button0=0x{layout.Button0Mask:X2} button1=0x{layout.Button1Mask:X2}");
    Check($"[{keyword}] tip and side-button bits do not overlap",
        (layout.TipMask & layout.Button0Mask) == 0 &&
        (layout.TipMask & layout.Button1Mask) == 0 &&
        (layout.Button0Mask & layout.Button1Mask) == 0);
    // The in-range bit is optional, but when present it must be its own bit —
    // sharing it with tip or a button would make hover indistinguishable.
    Check($"[{keyword}] in-range bit is distinct when present",
        layout.InRangeMask == 0 ||
        ((layout.InRangeMask & layout.TipMask) == 0 &&
         (layout.InRangeMask & layout.Button0Mask) == 0 &&
         (layout.InRangeMask & layout.Button1Mask) == 0),
        $"inRange=0x{layout.InRangeMask:X2}");
    Check($"[{keyword}] byte offsets are non-negative",
        layout.StatusByteOffset >= 0 && layout.XOffset >= 0 && layout.YOffset >= 0);
}

foreach (var (keyword, capabilities) in KnownPenProfiles.ByPathKeyword)
{
    Check($"[{keyword}] declares at least one side button",
        capabilities.ButtonCount >= 1, $"got {capabilities.ButtonCount}");
    Check($"[{keyword}] full-scale pressure is positive",
        capabilities.MaxPressure > 0, $"got {capabilities.MaxPressure}");
    Check($"[{keyword}] resolves as a built-in profile",
        capabilities.Source == PenProfileSource.Builtin);
}

Console.WriteLine(failures == 0 ? "SELF_TEST_OK" : $"SELF_TEST_FAILED ({failures})");
return failures == 0 ? 0 : 1;
