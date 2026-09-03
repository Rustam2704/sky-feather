using HidSharp;

namespace SkyFeather.Pens;

/// <summary>
/// Resolves the connected pen into <see cref="PenCapabilities"/> through the
/// agreed fallback chain: our built-in profile → synced OTD metadata → a "bold"
/// default for anything unidentified so it still works at all. (Live descriptor
/// discovery — the Generic level — plugs in here later.)
/// </summary>
public sealed class PenProfileResolver
{
    private readonly OtdProfileIndex _otd;
    private IReadOnlyList<HidDevice>? _devices;

    public PenProfileResolver(OtdProfileIndex otd) => _otd = otd;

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
    /// Finds the connected pen and resolves it. Prefers a device we recognise
    /// (built-in or OTD) over an arbitrary digitizer.
    /// </summary>
    public PenCapabilities ResolveConnected()
    {
        HidDevice? fallback = null;
        foreach (var device in Devices)
        {
            // Path-keyword profiles first: integrated AES/I2C pens (WACF2200) have
            // no normal VID/PID, so they are recognised by their device path.
            var path = SafePath(device);
            foreach (var (keyword, caps) in KnownPenProfiles.ByPathKeyword)
                if (path.Contains(keyword, StringComparison.OrdinalIgnoreCase))
                    return caps;

            int vid, pid;
            try { vid = device.VendorID; pid = device.ProductID; }
            catch { continue; }

            if (KnownPenProfiles.Profiles.ContainsKey((vid, pid)) || _otd.Find(vid, pid) is not null)
                return Resolve(vid, pid, SafeName(device));

            // Remember a plausible digitizer as a last resort.
            if (fallback is null && LooksLikeDigitizer(device)) fallback = device;
        }

        if (fallback is not null)
            return GenericDigitizerProbe.Probe(fallback)
                ?? Resolve(fallback.VendorID, fallback.ProductID, SafeName(fallback));

        return new PenCapabilities(Localization.T("PenNotFound"), 0, 0, 0, 0, PenProfileSource.Unknown);
    }

    /// <summary>
    /// Lists the recognised pens currently connected — one entry per logical
    /// device (a pen exposing several HID collections is collapsed to one). Only
    /// pens we can identify (built-in or OTD) are listed; classifying an unknown
    /// HID device as a pen needs the descriptor probe from the Generic level.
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

            // Unrecognised but looks like a pen: probe its descriptor so it still
            // appears with a real button count.
            if (LooksLikeDigitizer(device) && GenericDigitizerProbe.Probe(device) is { } probed)
                found.TryAdd($"gen:{probed.Name}:{probed.ButtonCount}", probed);
        }
        return found.Values.ToList();
    }

    /// <summary>
    /// Finds the input binding (device-match keyword + report layout) for the
    /// connected pen we know how to parse, or null if none is connected. Only
    /// devices with a layout in <see cref="KnownPenProfiles.LayoutByPathKeyword"/>
    /// can have their buttons captured today.
    /// </summary>
    public PenInputBinding? ResolveActiveInput()
    {
        foreach (var device in Devices)
        {
            var path = SafePath(device);
            foreach (var (keyword, layout) in KnownPenProfiles.LayoutByPathKeyword)
                if (path.Contains(keyword, StringComparison.OrdinalIgnoreCase))
                    return new PenInputBinding(keyword, layout);
        }
        return null;
    }

    private static bool LooksLikeDigitizer(HidDevice device) =>
        SafePath(device).Contains("col", StringComparison.OrdinalIgnoreCase);

    private static string SafePath(HidDevice device)
    {
        try { return device.DevicePath; } catch { return ""; }
    }

    private static string SafeName(HidDevice device)
    {
        try { return device.GetProductName(); } catch { return Localization.T("Stylus"); }
    }
}
