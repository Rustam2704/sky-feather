using HidSharp;
using HidSharp.Reports;

namespace SkyFeather.Pens;

/// <summary>
/// Reads a device's HID report descriptor (via HidSharp, no native interop) and,
/// if it looks like a pen, derives its capabilities: how many standard side
/// buttons it declares and the X/Y/pressure ranges. This is the "Generic" level
/// of the resolver — it lets an unrecognised digitizer show up with real numbers
/// instead of a blind default.
///
/// Note it counts *standard* barrel usages. A device whose button hides behind a
/// non-standard bit (like the WACF2200's lower button on the Invert usage) still
/// needs a hand profile for capture; that is why built-in profiles win.
/// </summary>
public static class GenericDigitizerProbe
{
    private const uint UsageX = 0x0001_0030;
    private const uint UsageY = 0x0001_0031;
    private const uint UsageTipPressure = 0x000D_0030;
    private const uint UsageBarrel = 0x000D_0044;
    private const uint UsageSecondaryBarrel = 0x000D_005A;
    // Multi-touch markers: present on touch screens and touchpads, never on a pen.
    private const uint UsageContactIdentifier = 0x000D_0051;
    private const uint UsageContactCount = 0x000D_0054;
    private const uint UsageContactCountMaximum = 0x000D_0055;
    private const uint UsagePenCollection = 0x000D_0002;

    public static PenCapabilities? Probe(HidDevice device)
    {
        try
        {
            var descriptor = device.GetReportDescriptor();

            // Only a real pen counts. Require a top-level Pen collection
            // (Digitizer/Pen = 0x000D0002); this rejects touch screens (0x04),
            // touchpads (0x05) and vendor digitizers that merely report X/Y.
            if (!descriptor.DeviceItems.Any(IsPenCollection)) return null;

            var buttons = new HashSet<uint>();
            int maxX = 0, maxY = 0, maxPressure = 0;

            foreach (var report in descriptor.InputReports)
                foreach (var item in report.DataItems)
                    foreach (var usage in item.Usages.GetAllValues())
                        switch (usage)
                        {
                            case UsageBarrel:
                            case UsageSecondaryBarrel: buttons.Add(usage); break;
                            case UsageX: maxX = Math.Max(maxX, item.LogicalMaximum); break;
                            case UsageY: maxY = Math.Max(maxY, item.LogicalMaximum); break;
                            case UsageTipPressure: maxPressure = Math.Max(maxPressure, item.LogicalMaximum); break;
                            // A touch screen / touchpad, not a pen — reject the whole device.
                            case UsageContactIdentifier:
                            case UsageContactCount:
                            case UsageContactCountMaximum: return null;
                        }

            if (maxX == 0 && maxY == 0 && buttons.Count == 0) return null; // not a pen
            return new PenCapabilities(SafeName(device), buttons.Count, maxX, maxY, maxPressure, PenProfileSource.Generic);
        }
        catch
        {
            return null;
        }
    }

    /// <summary>
    /// The X, Y and tip-pressure maxima the device's Pen collection declares for the input report
    /// with this id; null if it has no such report or its descriptor cannot be read.
    /// </summary>
    public static DeclaredRange? RangeOf(HidDevice device, byte reportId)
    {
        try
        {
            var reports = device.GetReportDescriptor().DeviceItems
                .Where(IsPenCollection)
                .SelectMany(item => item.InputReports)
                .Where(report => report.ReportID == reportId)
                .ToList();
            if (reports.Count == 0) return null;

            int maxX = 0, maxY = 0, maxPressure = 0;
            foreach (var report in reports)
                foreach (var item in report.DataItems)
                    foreach (var usage in item.Usages.GetAllValues())
                        switch (usage)
                        {
                            case UsageX: maxX = Math.Max(maxX, item.LogicalMaximum); break;
                            case UsageY: maxY = Math.Max(maxY, item.LogicalMaximum); break;
                            case UsageTipPressure: maxPressure = Math.Max(maxPressure, item.LogicalMaximum); break;
                        }
            return new DeclaredRange(maxX, maxY, maxPressure);
        }
        catch
        {
            return null;
        }
    }

    private static bool IsPenCollection(DeviceItem item) => item.Usages.GetAllValues().Contains(UsagePenCollection);

    private static string SafeName(HidDevice device)
    {
        try { return device.GetProductName(); } catch { return Localization.T("Stylus"); }
    }
}
