using System.Runtime.InteropServices;

namespace SkyFeather;

/// <summary>
/// Maps a raw digitizer coordinate (0..maxX, 0..maxY in the panel's fixed
/// physical frame) to a virtual-desktop pixel.
///
/// The mapping is taken from Windows, not hand-computed: <see cref="Resolve"/>
/// asks the pointer-device API which monitor the pen is bound to
/// (<c>displayRect</c>) and how that display is currently rotated
/// (<c>displayOrientation</c>). That is what keeps the pen correct when the
/// screen is rotated, when an external (non-touch) monitor is the primary, or
/// when the display is scaled — Windows recomputes those values, so we never
/// hard-code an orientation. The result is cached and rebuilt on demand via
/// <see cref="Invalidate"/> (called on WM_DISPLAYCHANGE / WM_POINTERDEVICECHANGE).
///
/// If the pointer-device API yields nothing (no digitizer enumerated), it falls
/// back to a plain stretch onto the primary screen so the app still works.
/// </summary>
internal static class PenScreenMapper
{
    private static readonly object Sync = new();
    private static PenMapping? _mapping;
    private static bool _resolved;

    /// <summary>Drop the cached mapping so the next <see cref="Map"/> re-reads it
    /// from Windows. Call when the display or pointer devices change.</summary>
    public static void Invalidate()
    {
        lock (Sync) { _mapping = null; _resolved = false; }
    }

    public static System.Drawing.Point Map(int x, int y, double maxX, double maxY)
    {
        PenMapping? mapping;
        lock (Sync)
        {
            if (!_resolved) { _mapping = Resolve(); _resolved = true; }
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

    private static PenMapping? Resolve()
    {
        try
        {
            uint count = 0;
            if (!GetPointerDevices(ref count, null) || count == 0) return null;

            var devices = new PointerDeviceInfo[count];
            if (!GetPointerDevices(ref count, devices)) return null;

            // Prefer a pen digitizer, then touch, then whatever is present.
            var chosen = Pick(devices, PointerDeviceType.IntegratedPen, PointerDeviceType.ExternalPen)
                      ?? Pick(devices, PointerDeviceType.Touch)
                      ?? (devices.Length > 0 ? devices[0] : (PointerDeviceInfo?)null);
            if (chosen is not { } device) return null;

            if (!GetPointerDeviceRects(device.Device, out _, out var displayRect)) return null;
            var width = displayRect.Right - displayRect.Left;
            var height = displayRect.Bottom - displayRect.Top;
            if (width <= 0 || height <= 0) return null;

            var mapping = new PenMapping(displayRect.Left, displayRect.Top, width, height, device.DisplayOrientation);
            Log.Write("PEN-MAP", $"display={displayRect.Left},{displayRect.Top} {width}x{height} orientation={device.DisplayOrientation}");
            return mapping;
        }
        catch (Exception ex)
        {
            Log.Write("PEN-MAP", "Pointer-device mapping unavailable; using primary-screen stretch", ex);
            return null;
        }
    }

    private static PointerDeviceInfo? Pick(PointerDeviceInfo[] devices, params PointerDeviceType[] types)
    {
        foreach (var device in devices)
            if (Array.IndexOf(types, device.PointerDeviceType) >= 0)
                return device;
        return null;
    }

    // One resolved digitizer-to-display mapping: the target rectangle in
    // virtual-desktop pixels plus the display's current rotation.
    private sealed record PenMapping(int Left, int Top, int Width, int Height, uint Orientation)
    {
        public System.Drawing.Point ToScreen(int x, int y, double maxX, double maxY)
        {
            var nx = Math.Clamp(x / maxX, 0, 1);
            var ny = Math.Clamp(y / maxY, 0, 1);
            // Rotate the normalised point from the panel's fixed frame into the
            // display's current frame. Orientation is DMDO_* (0/1/2/3).
            var (u, v) = Orientation switch
            {
                1 => (ny, 1 - nx),     // 90°
                2 => (1 - nx, 1 - ny), // 180°
                3 => (1 - ny, nx),     // 270°
                _ => (nx, ny)          // 0°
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
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string ProductString;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetPointerDevices(ref uint deviceCount, [Out] PointerDeviceInfo[]? pointerDevices);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetPointerDeviceRects(IntPtr device, out Rect pointerDeviceRect, out Rect displayRect);
}
