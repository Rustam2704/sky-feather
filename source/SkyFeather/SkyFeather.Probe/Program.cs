using HidSharp;
using HidSharp.Reports;
using HidSharp.Reports.Encodings;
using SkyFeather.Pens;

// Usage: Probe [output-file] [keyword]. The keyword is a part of the device path; without it, the keywords of
// the pen profiles.
var keyword = args.Length > 1 && !string.IsNullOrWhiteSpace(args[1]) ? args[1] : null;
var keywords = keyword is null ? KnownPenProfiles.ByPathKeyword.Keys.ToArray() : new[] { keyword };
var fileName = keyword is null
    ? "pen-hid.txt"
    : string.Join('_', keyword.Split(Path.GetInvalidFileNameChars())) + "-hid.txt";
var output = args.Length > 0 && !string.IsNullOrWhiteSpace(args[0])
    ? args[0]
    : Path.Combine(AppContext.BaseDirectory, fileName);
var lines = new List<string>();
var others = new List<string>();

foreach (var device in DeviceList.Local.GetHidDevices())
{
    var path = device.DevicePath;
    if (!keywords.Any(word => path.Contains(word, StringComparison.OrdinalIgnoreCase)))
    {
        others.Add(path);
        continue;
    }

    lines.Add($"DEVICE {path}");
    lines.Add($"VID={Safe(() => device.VendorID.ToString("X4"))} PID={Safe(() => device.ProductID.ToString("X4"))} INPUT={Safe(() => device.GetMaxInputReportLength())} OUTPUT={Safe(() => device.GetMaxOutputReportLength())} FEATURE={Safe(() => device.GetMaxFeatureReportLength())}");
    if (device.TryOpen(out var testStream))
    {
        lines.Add("OPEN=YES");
        testStream.Dispose();
    }
    else lines.Add("OPEN=NO");
    try
    {
        var raw = device.GetRawReportDescriptor();
        lines.Add($"RAW {Convert.ToHexString(raw)}");
        foreach (var item in EncodedItem.DecodeItems(raw, 0, raw.Length)) lines.Add(item.ToString());

        var descriptor = device.GetReportDescriptor();
        foreach (var topLevel in descriptor.DeviceItems)
        {
            lines.Add($"TOP {string.Join(',', topLevel.Usages.GetAllValues().Select(u => $"0x{u:X8}:{(Usage)u}"))}");
            foreach (var report in topLevel.Reports)
            {
                lines.Add($"REPORT {report.ReportType} id={report.ReportID} length={report.Length}");
                foreach (var item in report.DataItems)
                {
                    lines.Add($"  DATA count={item.ElementCount} bits={item.ElementBits} logical={item.LogicalMinimum}..{item.LogicalMaximum} flags={item.Flags} usages={string.Join(',', item.Usages.GetAllValues().Select(u => $"0x{u:X8}:{(Usage)u}"))}");
                }
            }
        }
    }
    catch (Exception ex)
    {
        lines.Add($"ERROR {ex.GetType().Name}: {ex.Message}");
    }
    lines.Add(string.Empty);
}

// No file then: an earlier good one must not be overwritten by an empty one.
if (lines.Count == 0)
{
    Console.WriteLine(keywords.Length == 0
        ? "Nothing saved: no pen profile is loaded, so there is no keyword to look for."
        : $"Nothing saved: no HID device has this in its path: {string.Join(", ", keywords)}");
    Console.WriteLine("HID devices:");
    foreach (var path in others) Console.WriteLine($"  {path}");
    Console.WriteLine("Start again with a part of your pen's path: Probe <output-file> <keyword>");
    return 1;
}

Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(output))!);
File.WriteAllLines(output, lines);
Console.WriteLine($"Saved {lines.Count} lines to {Path.GetFullPath(output)}");
return 0;

static string Safe<T>(Func<T> get)
{
    try { return $"{get()}"; }
    catch (Exception ex) { return $"ERR:{ex.GetType().Name}"; }
}
