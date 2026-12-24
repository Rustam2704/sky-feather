using HidSharp;

namespace SkyFeather.Pens;

/// <summary>
/// Resolves the connected pen into <see cref="PenCapabilities"/>. The pen that is
/// read (it has a report layout) is the active one. If none is read: our built-in
/// profile or synced OTD metadata, then live descriptor discovery (the Generic level).
/// </summary>
public sealed class PenProfileResolver
{
    private readonly OtdProfileIndex _otd;
    private IReadOnlyList<HidDevice>? _devices;
    private PenCapabilities? _connected;

    /// <param name="devices">Used instead of enumerating the machine's HID devices (for the self test).</param>
    public PenProfileResolver(OtdProfileIndex otd, IReadOnlyList<HidDevice>? devices = null)
    {
        _otd = otd;
        _devices = devices;
    }

    /// <summary>
    /// The HID devices, enumerated once per resolver instance. A single rescan
    /// asks this resolver for the pen list, the active capabilities and the input
    /// binding, so all three read the same snapshot instead of walking every HID
    /// device on the machine three times over.
    /// </summary>
    private IReadOnlyList<HidDevice> Devices => _devices ??= DeviceList.Local.GetHidDevices().ToList();

    public PenCapabilities Resolve(int vendorId, int productId, string? deviceName = null)
    {
        if (KnownPenProfiles.Profiles.TryGetValue((vendorId, productId), out var builtin))
            return builtin;

        if (_otd.Find(vendorId, productId) is { } otd)
            return new PenCapabilities(otd.Name, otd.ButtonCount, otd.MaxX, otd.MaxY, otd.MaxPressure, PenProfileSource.Otd);

        // Unidentified: assume the common two-button layout so nothing is wrongly
        // greyed out, and let the pen work as far as the OS drives it.
        return new PenCapabilities(deviceName ?? Localization.T("UnknownStylus"), 2, 0, 0, 0, PenProfileSource.Unknown);
    }

    /// <summary>
    /// The active pen. The pen whose reports are read (<see cref="ResolveActiveInput"/>) always wins, so what
    /// is shown is what is read. Without one: a device we recognise (built-in or OTD), then an unlisted pen.
    /// Kept for this resolver's snapshot, because probing opens devices.
    /// </summary>
    public PenCapabilities ResolveConnected() => _connected ??= FindConnected();

    private PenCapabilities FindConnected()
    {
        if (ResolveActiveInput() is { } binding)
            return KnownPenProfiles.ByPathKeyword[binding.DeviceKeyword];

        foreach (var device in Devices)
        {
            int vid, pid;
            try { vid = device.VendorID; pid = device.ProductID; }
            catch { continue; }

            if (KnownPenProfiles.Profiles.ContainsKey((vid, pid)) || _otd.Find(vid, pid) is not null)
                return Resolve(vid, pid, SafeName(device));
        }

        // The probe accepts only a top-level Pen collection, so touch screens, keyboards and mice are skipped.
        foreach (var device in Devices)
            if (GenericDigitizerProbe.Probe(device) is { } probed)
                return probed;

        return new PenCapabilities(Localization.T("PenNotFound"), 0, 0, 0, 0, PenProfileSource.Unknown);
    }

    /// <summary>
    /// Lists the recognised pens currently connected — one entry per logical
    /// device (a pen exposing several HID collections is collapsed to one): those
    /// we can identify (built-in or OTD) and unlisted ones the descriptor probe
    /// accepts as a pen.
    /// </summary>
    public IReadOnlyList<PenCapabilities> ScanConnected()
    {
        var found = new Dictionary<string, PenCapabilities>(StringComparer.OrdinalIgnoreCase);
        foreach (var device in Devices)
        {
            var path = SafePath(device);

            var keywordHit = false;
            foreach (var (keyword, caps) in KnownPenProfiles.ByPathKeyword)
            {
                if (!path.Contains(keyword, StringComparison.OrdinalIgnoreCase)) continue;
                found.TryAdd(keyword, caps);
                keywordHit = true;
                break;
            }
            if (keywordHit) continue;

            int vid, pid;
            try { vid = device.VendorID; pid = device.ProductID; }
            catch { continue; }

            if (KnownPenProfiles.Profiles.ContainsKey((vid, pid)) || _otd.Find(vid, pid) is not null)
            {
                found.TryAdd($"{vid:X4}:{pid:X4}", Resolve(vid, pid, SafeName(device)));
                continue;
            }

            // Unrecognised: probe its descriptor, so a pen still appears with a real
            // button count. The path says nothing: a pen with one HID collection has no "col".
            if (GenericDigitizerProbe.Probe(device) is { } probed)
                found.TryAdd($"gen:{probed.Name}:{probed.ButtonCount}", probed);
        }
        return found.Values.ToList();
    }

    /// <summary>
    /// Finds the input binding (device-match keyword + report layout) for the
    /// connected pen we know how to parse, or null if none is connected. Only
    /// devices with a layout in <see cref="KnownPenProfiles.LayoutByPathKeyword"/>
    /// can have their buttons captured today. Under a shipped profile the layout's X and Y
    /// maxima are the ones the device declares, where it declares them
    /// (<see cref="PenReportLayout.WithRange"/>).
    /// </summary>
    public PenInputBinding? ResolveActiveInput()
    {
        foreach (var device in Devices)
        {
            var path = SafePath(device);
            foreach (var (keyword, layout) in KnownPenProfiles.LayoutByPathKeyword)
                if (path.Contains(keyword, StringComparison.OrdinalIgnoreCase))
                {
                    var declared = DeclaredBy(keyword, layout.ReportId);
                    var used = declared is { } range
                        ? layout.WithRange(range, KnownPenProfiles.PersonsOwn.Contains(keyword))
                        : layout;
                    return new PenInputBinding(keyword, used, declared);
                }
        }
        return null;
    }

    // On Windows one pen is several HidDevices, one per top-level collection, all with the keyword
    // in their path, so the one that matched first need not be the one that describes the pen.
    private DeclaredRange? DeclaredBy(string keyword, byte reportId)
    {
        foreach (var device in Devices)
            if (SafePath(device).Contains(keyword, StringComparison.OrdinalIgnoreCase)
                && GenericDigitizerProbe.RangeOf(device, reportId) is { } range)
                return range;
        return null;
    }

    private static string SafePath(HidDevice device)
    {
        try { return device.DevicePath; } catch { return ""; }
    }

    private static string SafeName(HidDevice device)
    {
        try { return device.GetProductName(); } catch { return Localization.T("Stylus"); }
    }
}
