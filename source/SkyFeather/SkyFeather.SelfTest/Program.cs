using System.Text.Json;
using System.Text.Json.Nodes;
using HidSharp;
using SkyFeather;
using SkyFeather.Pens;
using Key = System.Windows.Input.Key;

// The cases for a GitHub Actions runner (CiCases.cs), one per process.
if (args is ["--ci-list"])
{
    foreach (var name in CiCases.Names) Console.WriteLine(name);
    return 0;
}
if (args is ["--ci-case", var ciCase]) return CiCases.Run(ciCase);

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

// A refused file is not in the lists below, so it has to fail here.
foreach (var refusal in KnownPenProfiles.Refused)
    Check($"profile {refusal.File} is used", false, refusal.Reason);
if (KnownPenProfiles.Refused.Count == 0) Check("every profile file is used", true);

var layouts = KnownPenProfiles.LayoutByPathKeyword;
Check("at least one pen profile loaded", layouts.Count > 0,
    "Profiles/*.json must sit next to the executable");

foreach (var (keyword, layout) in layouts)
{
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
    Check($"[{keyword}] resolves as a built-in profile",
        capabilities.Source == PenProfileSource.Builtin);
}

// --- which pen is the active one ---------------------------------------------

// Report descriptors: a pen with tip and two barrel buttons, and a three-button mouse.
var penDescriptor = Convert.FromHexString(
    "050D0902A10185010920A10009420944095A150025017501950381029505810305010930261027751095018102" +
    "0931261027" + "8102C0C0");
var mouseDescriptor = Convert.FromHexString(
    "05010902A1010901A10005091901290315002501950375018102950175058103050109300931158125" +
    "7F750895028106C0C0");

var penKeyword = KnownPenProfiles.ByPathKeyword.Keys.First();
var mouse = new FakeHidDevice(@"\\?\hid#mouse&col01", 0x046D, 0xC077, "Mouse", mouseDescriptor);
var builtinPen = new FakeHidDevice($@"\\?\hid#{penKeyword}&col02", 0x1111, 0x0001, "Built-in pen", penDescriptor);
var unlistedPen = new FakeHidDevice(@"\\?\hid#unlisted&col02", 0x2222, 0x0002, "Unlisted pen", penDescriptor);
var singlePen = new FakeHidDevice(@"\\?\hid#single", 0x3333, 0x0003, "Single pen", penDescriptor);
var tablet = new FakeHidDevice(@"\\?\hid#tablet", 0x4444, 0x0004, "Tablet", mouseDescriptor);

PenProfileResolver Resolver(OtdProfileIndex database, params HidDevice[] devices) => new(database, devices);

var mouseListed = new OtdProfileIndex
{
    Profiles = [new OtdPenProfile(0x046D, 0xC077, "Listed mouse", 0, 100, 100, 100)],
};
var readPen = Resolver(mouseListed, mouse, builtinPen);
Check("a pen that is read wins over an earlier listed device",
    readPen.ResolveConnected() == KnownPenProfiles.ByPathKeyword[penKeyword],
    $"got {readPen.ResolveConnected().Name}");
Check("the active pen and the read pen are the same",
    readPen.ResolveActiveInput()?.DeviceKeyword == penKeyword);

var behindMouse = Resolver(new OtdProfileIndex(), mouse, unlistedPen).ResolveConnected();
Check("an unlisted pen behind a mouse is found",
    behindMouse is { Source: PenProfileSource.Generic, ButtonCount: 2, Name: "Unlisted pen" },
    $"got {behindMouse.Name}, {behindMouse.ButtonCount} buttons");

var mouseOnly = Resolver(new OtdProfileIndex(), mouse).ResolveConnected();
Check("a mouse alone is no pen", mouseOnly.ButtonCount == 0, $"got {mouseOnly.ButtonCount} buttons");

var single = Resolver(new OtdProfileIndex(), singlePen);
Check("a pen with one HID collection is listed and active",
    single.ScanConnected().Contains(single.ResolveConnected()) &&
    single.ResolveConnected() is { Source: PenProfileSource.Generic, Name: "Single pen" });

var tabletListed = new OtdProfileIndex
{
    Profiles = [new OtdPenProfile(0x4444, 0x0004, "Listed tablet", 2, 100, 100, 100)],
};
var listed = Resolver(tabletListed, unlistedPen, tablet).ResolveConnected();
Check("with no pen read, a listed device wins over an unlisted pen",
    listed is { Source: PenProfileSource.Otd, Name: "Listed tablet" }, $"got {listed.Name}");

// --- the range the device declares -------------------------------------------

// The pen above with the profile's report id, X up to 34468, Y up to 21542 and tip pressure up to 4095.
var profileLayout = KnownPenProfiles.LayoutByPathKeyword[penKeyword];
var rangedDescriptor = Convert.FromHexString(
    "050D0902A10185010920A10009420944095A150025017501950381029505810305010930" +
    "27A4860000751095018102" + "09312626548102" + "050D093026FF0F8102C0C0");
rangedDescriptor[7] = profileLayout.ReportId;
// The same keyword and report id on a touch screen (usage 0x04), whose range must not be taken.
var touchDescriptor = (byte[])penDescriptor.Clone();
touchDescriptor[3] = 0x04;
touchDescriptor[7] = profileLayout.ReportId;

var touchFirst = new FakeHidDevice($@"\\?\hid#{penKeyword}&col01", 0x1111, 0x0001, "Touch", touchDescriptor);
var rangedPen = new FakeHidDevice($@"\\?\hid#{penKeyword}&col02", 0x1111, 0x0001, "Ranged pen", rangedDescriptor);
var declared = Resolver(new OtdProfileIndex(), touchFirst, rangedPen).ResolveActiveInput()?.Layout;
// A person's own profile for this pen on the machine that runs the test keeps its numbers.
var expectedRange = KnownPenProfiles.PersonsOwn.Contains(penKeyword)
    ? profileLayout
    : profileLayout with { MaxX = 34468, MaxY = 21542 };
Check("the X and Y the pen declares replace a shipped profile's, the pressure maximum stays",
    declared == expectedRange, $"got {declared}");
var pensOwn = new DeclaredRange(34468, 21542, 4095);
Check("a person's own profile keeps its range",
    profileLayout.WithRange(pensOwn, personsOwn: true) == profileLayout, "the device's range was taken");
Check("a device that declares nothing leaves the profile's range",
    profileLayout.WithRange(new DeclaredRange(0, -1, 0), personsOwn: false) == profileLayout, "the range changed");

var undeclared = Resolver(new OtdProfileIndex(), builtinPen).ResolveActiveInput()?.Layout;
Check("a pen with another report id leaves the profile's layout", undeclared == profileLayout, $"got {undeclared}");

// --- key capture -------------------------------------------------------------

// What the editor writes for a key must be a chord that can be sent.
var unsendable = Enum.GetValues<Key>()
    .Where(key => BindingEditorWindow.KeyToken(key) is { } token && !ActionExecutor.IsValidChord(token))
    .ToList();
Check("every captured key name is a valid chord", unsendable.Count == 0, string.Join(", ", unsendable));

foreach (var key in new[] { Key.CapsLock, Key.Pause, Key.ImeProcessed, Key.DeadCharProcessed, Key.VolumeUp, Key.Oem102 })
    Check($"{key} is not captured", BindingEditorWindow.KeyToken(key) is null, BindingEditorWindow.KeyToken(key));

foreach (var (key, name) in new[]
    { (Key.A, "A"), (Key.D1, "1"), (Key.F5, "F5"), (Key.PageUp, "PAGEUP"), (Key.PrintScreen, "PRINT") })
    Check($"{key} is captured as {name}", BindingEditorWindow.KeyToken(key) == name, BindingEditorWindow.KeyToken(key));

Console.WriteLine(failures == 0 ? "SELF_TEST_OK" : $"SELF_TEST_FAILED ({failures})");
return failures == 0 ? 0 : 1;

// A HID device that exists only here: a path, ids, a name and a report descriptor.
sealed class FakeHidDevice(string path, int vendorId, int productId, string name, byte[] descriptor) : HidDevice
{
    public override string DevicePath => path;
    public override int VendorID => vendorId;
    public override int ProductID => productId;
    public override string GetProductName() => name;
    public override byte[] GetRawReportDescriptor() => descriptor;

    public override int ReleaseNumberBcd => throw new NotSupportedException();
    public override string GetManufacturer() => throw new NotSupportedException();
    public override string GetSerialNumber() => throw new NotSupportedException();
    public override string GetFileSystemName() => throw new NotSupportedException();
    public override int GetMaxInputReportLength() => throw new NotSupportedException();
    public override int GetMaxOutputReportLength() => throw new NotSupportedException();
    public override int GetMaxFeatureReportLength() => throw new NotSupportedException();
    protected override DeviceStream OpenDeviceDirectly(OpenConfiguration openConfig) =>
        throw new NotSupportedException();
}
