using HidSharp;
using HidSharp.Reports;
using HidSharp.Reports.Encodings;

const int WacomVendorId = 0x056A;
var output = args.Length > 0 ? args[0] : Path.Combine(AppContext.BaseDirectory, "wacf2200-hid.txt");
var lines = new List<string>();

foreach (var device in DeviceList.Local.GetHidDevices(WacomVendorId))
{
    var path = device.DevicePath;
    if (!path.Contains("WACF2200", StringComparison.OrdinalIgnoreCase)) continue;

    lines.Add($"DEVICE {path}");
    lines.Add($"VID={device.VendorID:X4} PID={device.ProductID:X4} INPUT={Safe(() => device.GetMaxInputReportLength())} OUTPUT={Safe(() => device.GetMaxOutputReportLength())} FEATURE={Safe(() => device.GetMaxFeatureReportLength())}");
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

Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(output))!);
File.WriteAllLines(output, lines);
Console.WriteLine($"Saved {lines.Count} lines to {Path.GetFullPath(output)}");

static string Safe(Func<int> get)
{
    try { return get().ToString(); }
    catch (Exception ex) { return $"ERR:{ex.GetType().Name}"; }
}
