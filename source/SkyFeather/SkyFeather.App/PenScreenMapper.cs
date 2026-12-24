using System.Runtime.InteropServices;

namespace SkyFeather;

/// <summary>
/// Maps a raw digitizer coordinate (0..maxX, 0..maxY in the panel's fixed
/// physical frame) to a virtual-desktop pixel.
///
/// The mapping is taken from Windows, not hand-computed. <see cref="Resolve"/>
/// asks the pointer-device API (<c>GetPointerDevices</c>) which monitor the pen
/// is bound to and how that display is currently rotated
/// (<c>displayOrientation</c>, a DISPLAYCONFIG_ROTATION value). The monitor's
/// on-screen rectangle comes from <c>GetMonitorInfo</c> — that gives both its
/// position on the virtual desktop (so a non-primary touchscreen maps correctly)
/// and its current, already-rotated size. That is what keeps the pen correct
/// under screen rotation, multiple monitors and display scaling: we never
/// hard-code an orientation, we read Windows' current mapping.
///
/// A successful lookup is cached and rebuilt via <see cref="Invalidate"/> (called
/// on WM_DISPLAYCHANGE / WM_POINTERDEVICECHANGE). While the lookup gives nothing
/// (no pointer device, or Windows still settling after a display change) points
/// are stretched onto the primary screen and every next one asks again.
/// </summary>
internal static class PenScreenMapper
{
    private static readonly object Sync = new();
    private static PenMapping? _mapping;
    // A failed lookup is retried at every pen report, so it is logged only once
    // until the next success or Invalidate.
    private static bool _failureLogged;

    /// <summary>Drop the cached mapping so the next <see cref="Map"/> re-reads it
    /// from Windows. Call when the display or pointer devices change.</summary>
    public static void Invalidate()
    {
        lock (Sync) { _mapping = null; _failureLogged = false; }
    }

    public static System.Drawing.Point Map(int x, int y, double maxX, double maxY)
    {
        PenMapping? mapping;
        lock (Sync)
        {
            // Only a success is kept: a failure may be over by the next report.
            _mapping ??= Resolve();
            mapping = _mapping;
        }
        return mapping is { } m ? m.ToScreen(x, y, maxX, maxY) : PrimaryStretch(x, y, maxX, maxY);
    }

    // Plain proportional stretch onto the primary screen. Orientation-blind, so
    // only used as a fallback when Windows exposes no pointer device.
    private static System.Drawing.Point PrimaryStretch(int x, int y, double maxX, double maxY)
    {
        var screen = System.Windows.Forms.Screen.PrimaryScreen ?? System.Windows.Forms.Screen.AllScreens[0];
        var bounds = screen.Bounds;
        return new System.Drawing.Point(
            bounds.Left + (int)Math.Round(Math.Clamp(x / maxX, 0, 1) * Math.Max(0, bounds.Width - 1)),
            bounds.Top + (int)Math.Round(Math.Clamp(y / maxY, 0, 1) * Math.Max(0, bounds.Height - 1)));
    }

    // Called under Sync.
    private static PenMapping? Resolve()
    {
        try
        {
            uint count = 0;
            if (!GetPointerDevices(ref count, null) || count == 0) return NoScreen();

            var devices = new PointerDeviceInfo[count];
            if (!GetPointerDevices(ref count, devices)) return NoScreen();

            // Prefer a pen digitizer, then touch, then whatever is present.
            var chosen = Pick(devices, PointerDeviceType.IntegratedPen, PointerDeviceType.ExternalPen)
                      ?? Pick(devices, PointerDeviceType.Touch)
                      ?? (devices.Length > 0 ? devices[0] : (PointerDeviceInfo?)null);
            if (chosen is not { } device || device.Monitor == IntPtr.Zero) return NoScreen();

            // rcMonitor is the display's rectangle on the virtual desktop in
            // physical pixels: its Left/Top place a non-primary touchscreen
            // correctly, and its width/height are the current (already-rotated)
            // size. (displayRect from GetPointerDeviceRects gives only the
            // resolution with a 0,0 origin, so it cannot place a second monitor.)
            var info = new MonitorInfo { CbSize = Marshal.SizeOf<MonitorInfo>() };
            if (!GetMonitorInfo(device.Monitor, ref info)) return NoScreen();
            var r = info.RcMonitor;
            var width = r.Right - r.Left;
            var height = r.Bottom - r.Top;
            if (width <= 0 || height <= 0) return NoScreen();

            Log.Write("PEN-MAP", $"monitor=({r.Left},{r.Top} {width}x{height}) orientation={device.DisplayOrientation} type={device.PointerDeviceType}");
            _failureLogged = false;
            return new PenMapping(r.Left, r.Top, width, height, device.DisplayOrientation);
        }
        catch (Exception ex)
        {
            if (!_failureLogged)
                Log.Write("PEN-MAP", "Pointer-device mapping unavailable; using primary-screen stretch", ex);
            _failureLogged = true;
            return null;
        }
    }

    // Called under Sync.
    private static PenMapping? NoScreen()
    {
        if (!_failureLogged)
            Log.Write("PEN-MAP", "No screen found for the pen; using the primary screen until one is");
        _failureLogged = true;
        return null;
    }

    private static PointerDeviceInfo? Pick(PointerDeviceInfo[] devices, params PointerDeviceType[] types)
    {
        foreach (var device in devices)
            if (Array.IndexOf(types, device.PointerDeviceType) >= 0)
                return device;
        return null;
    }

    // One resolved digitizer-to-display mapping: the target monitor rectangle in
    // virtual-desktop pixels plus the display's current rotation.
    private sealed record PenMapping(int Left, int Top, int Width, int Height, uint Orientation)
    {
        public System.Drawing.Point ToScreen(int x, int y, double maxX, double maxY)
        {
            var nx = Math.Clamp(x / maxX, 0, 1);
            var ny = Math.Clamp(y / maxY, 0, 1);
            // Rotate the normalised point from the panel's fixed frame into the
            // display's current frame. Orientation is a DISPLAYCONFIG_ROTATION
            // value describing the display's *clockwise* rotation: 1 = identity,
            // 2 = 90°, 3 = 180°, 4 = 270°. The formulas are the inverse image
            // rotation (derived from the definition, not tuned to a device).
            var (u, v) = Orientation switch
            {
                2 => (ny, 1 - nx),     // 90° clockwise
                3 => (1 - nx, 1 - ny), // 180°
                4 => (1 - ny, nx),     // 270° clockwise
                _ => (nx, ny)          // 1 = identity (and 0 = touch injection)
            };
            return new System.Drawing.Point(
                Left + (int)Math.Round(u * (Width - 1)),
                Top + (int)Math.Round(v * (Height - 1)));
        }
    }

    private enum PointerDeviceType : uint
    {
        IntegratedPen = 1,
        ExternalPen = 2,
        Touch = 3,
        TouchPad = 4
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct PointerDeviceInfo
    {
        public uint DisplayOrientation;
        public IntPtr Device;
        public PointerDeviceType PointerDeviceType;
        public IntPtr Monitor;
        public uint StartingCursorId;
        public ushort MaxActiveContacts;
        // WCHAR productString[POINTER_DEVICE_PRODUCT_STRING_MAX]; the constant is 520.
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 520)] public string ProductString;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo { public int CbSize; public Rect RcMonitor; public Rect RcWork; public uint DwFlags; }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetPointerDevices(ref uint deviceCount, [Out] PointerDeviceInfo[]? pointerDevices);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetMonitorInfo(IntPtr hMonitor, ref MonitorInfo lpmi);
}
