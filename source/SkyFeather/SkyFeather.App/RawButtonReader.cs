using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Interop;
using SkyFeather.Pens;

namespace SkyFeather;

/// <summary>One decoded digitizer sample: position in physical pixels, raw
/// pressure and the layout's full-scale pressure. Used for the live readout.</summary>
public readonly record struct PenData(int X, int Y, int Pressure, int MaxPressure);

/// <summary>
/// Reads the active pen's digitizer reports through Windows Raw Input and turns
/// them into position, tip, side-button and live-data events. This is the single
/// input path for the whole app; nothing opens the HID device directly.
///
/// Raw Input is used rather than a direct HID open because the digitizer
/// collection is normally held open exclusively by the Windows pen service, so a
/// direct open fails with a sharing violation. Raw Input is served by the HID
/// class driver's own input queue and keeps working regardless of who owns the
/// file handle.
///
/// Which device to accept and how to decode each report is not hard-coded: it is
/// supplied per pen through <see cref="Configure"/> as a device-name match and a
/// <see cref="PenReportLayout"/>. Registration is on the Digitizer/Pen usage
/// (0x000D/0x0002); reports arrive as RIM_TYPEHID carrying the raw report bytes,
/// which are parsed at the offsets and masks the layout describes.
/// </summary>
public sealed class RawButtonReader : IDisposable
{
    private const int WmInput = 0x00FF;
    private const uint RidInput = 0x10000003;
    private const uint RidiDeviceName = 0x20000007;
    private const uint RimTypeHid = 2;
    private const uint RidevInputSink = 0x00000100;

    // Col05 — the standard digitizer collection (Digitizer/Pen), the only one
    // that actually emits while the pen is in use. COL07 (vendor 0x00FF/0x0002)
    // and COL06 (vendor 0xFF11/0x0002) are silent on this machine, which is why
    // the buttons appeared dead.
    private const ushort ButtonUsagePage = 0x000D;
    private const ushort ButtonUsage = 0x0002;

    // Which device to accept and how to parse its report — set from the active
    // pen's profile. Defaults reproduce the WACF2200 behaviour so the reader
    // works even before Configure is called.
    private Func<string, bool> _deviceMatch = name => name.Contains("WACF2200", StringComparison.OrdinalIgnoreCase);
    private PenReportLayout _layout = KnownPenProfiles.DefaultLayout;

    private readonly Window _window;
    private readonly Dictionary<IntPtr, bool> _deviceCache = new();
    private HwndSource? _source;
    private bool _button0, _button1;
    private bool _tip;
    private int _movedX = int.MinValue, _movedY = int.MinValue;

    /// <summary>
    /// The pen's latest position in physical screen pixels. It is taken from the
    /// raw report (delivered globally via an input sink), not from the OS pointer
    /// messages, because the menu must open at the pen even while the pen hovers
    /// over another application — where WM_POINTER would be delivered to that
    /// application, not to us.
    /// </summary>
    public System.Drawing.Point? LastPenPoint { get; private set; }

    /// <summary>
    /// The pen touches the screen. Already true when a button press of the report
    /// that began the touch is raised, and still true for one of the report that
    /// ends it.
    /// </summary>
    public bool IsTipDown => _tip;

    /// <summary>Pen tip touched the screen, at that point in physical pixels.</summary>
    public event Action<System.Drawing.Point>? PenTapped;

    /// <summary>Pen moved while hovering, in physical screen pixels.</summary>
    public event Action<System.Drawing.Point>? PenMoved;
    public event Action<PenData>? PenDataChanged;

    /// <summary>The full decoded pen state from the same Col05 stream. Used to
    /// dismiss the radial menu when the pen leaves range.</summary>
    public event Action<PenSample>? PenChanged;

    public event Action<int, System.Drawing.Point>? SideButtonPressed;
    public event Action<string>? StatusChanged;

    public RawButtonReader(Window window)
    {
        _window = window;
    }

    /// <summary>
    /// Binds the reader to the active pen: which raw-input device to accept and
    /// which report layout to parse. Safe to call at any time (e.g. on hotplug);
    /// the device cache is cleared so the new match re-evaluates.
    /// </summary>
    public void Configure(Func<string, bool> deviceMatch, PenReportLayout layout)
    {
        _deviceMatch = deviceMatch;
        _layout = layout;
        _deviceCache.Clear();
    }

    /// <summary>
    /// Registers for Raw Input. Forces the HWND into existence so registration
    /// does not depend on the window ever being shown — the app can start
    /// minimised to the tray and the buttons still work.
    /// </summary>
    public void Start()
    {
        var handle = new WindowInteropHelper(_window).EnsureHandle();
        _source = HwndSource.FromHwnd(handle);
        if (_source is null)
        {
            Log.Write("RAW-PEN", "No HwndSource for the main window; raw input unavailable");
            return;
        }
        _source.AddHook(WndProc);

        var devices = new[]
        {
            new RawInputDevice { UsagePage = ButtonUsagePage, Usage = ButtonUsage, Flags = RidevInputSink, Target = handle }
        };
        if (!RegisterRawInputDevices(devices, (uint)devices.Length, (uint)Marshal.SizeOf<RawInputDevice>()))
        {
            Log.Write("RAW-PEN", $"RegisterRawInputDevices failed: {Marshal.GetLastWin32Error()}");
            StatusChanged?.Invoke(Localization.T("ButtonsRegisterFailed"));
        }
        else
        {
            Log.Write("RAW-PEN",
                $"Registered raw input for usage page 0x{ButtonUsagePage:X4} usage 0x{ButtonUsage:X4}");
            StatusChanged?.Invoke(Localization.T("ButtonsRawInput"));
        }
    }

    private IntPtr WndProc(IntPtr hwnd, int message, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (message != WmInput) return IntPtr.Zero;
        uint size = 0;
        var headerSize = (uint)Marshal.SizeOf<RawInputHeader>();
        if (GetRawInputData(lParam, RidInput, IntPtr.Zero, ref size, headerSize) != 0 || size == 0) return IntPtr.Zero;

        var buffer = Marshal.AllocHGlobal((int)size);
        try
        {
            if (GetRawInputData(lParam, RidInput, buffer, ref size, headerSize) != size) return IntPtr.Zero;
            var header = Marshal.PtrToStructure<RawInputHeader>(buffer);
            if (header.Type != RimTypeHid || !IsPenButtonDevice(header.Device)) return IntPtr.Zero;

            // RAWHID follows the header: DWORD dwSizeHid, DWORD dwCount, BYTE bRawData[].
            var hid = buffer + (int)headerSize;
            var reportSize = (int)(uint)Marshal.ReadInt32(hid);
            var reportCount = (int)(uint)Marshal.ReadInt32(hid + 4);
            var reports = hid + 8;

            for (var i = 0; i < reportCount; i++)
            {
                var layout = _layout;
                if (reportSize <= layout.StatusByteOffset) break;
                var report = reports + i * reportSize;
                if (Marshal.ReadByte(report) != layout.ReportId) continue;
                var bits = Marshal.ReadByte(report, layout.StatusByteOffset);
                if (reportSize > Math.Max(layout.XOffset, layout.YOffset) + 1)
                {
                    var x = (ushort)(Marshal.ReadByte(report, layout.XOffset) | Marshal.ReadByte(report, layout.XOffset + 1) << 8);
                    var y = (ushort)(Marshal.ReadByte(report, layout.YOffset) | Marshal.ReadByte(report, layout.YOffset + 1) << 8);
                    var pressure = layout.PressureOffset >= 0 && reportSize > layout.PressureOffset + 1
                        ? (ushort)(Marshal.ReadByte(report, layout.PressureOffset) | Marshal.ReadByte(report, layout.PressureOffset + 1) << 8)
                        : 0;
                    UpdatePenPoint(x, y);
                    PenDataChanged?.Invoke(new PenData(x, y, pressure, layout.MaxPressure));
                    PenChanged?.Invoke(new PenSample(
                        x, y, pressure,
                        (bits & layout.TipMask) != 0,
                        (bits & layout.Button1Mask) != 0,
                        false, false, false,
                        (bits & layout.InRangeMask) != 0,
                        0, 0, 0));
                }
                // A touch encloses the button changes of its first and last report.
                var tip = (bits & layout.TipMask) != 0;
                if (tip) UpdateTip(true);
                UpdateButtons((bits & layout.Button0Mask) != 0, (bits & layout.Button1Mask) != 0);
                if (!tip) UpdateTip(false);
            }
        }
        catch (Exception ex)
        {
            Log.Write("RAW-PEN", "Raw Input message failed", ex);
        }
        finally { Marshal.FreeHGlobal(buffer); }
        return IntPtr.Zero;
    }

    private void UpdatePenPoint(int x, int y)
    {
        if (x == 0 && y == 0) return;
        var point = PenScreenMapper.Map(x, y, _layout.MaxX, _layout.MaxY);
        LastPenPoint = point;
        // Only report meaningful movement, so the radial highlight updates
        // smoothly without flooding the UI thread on every jittery report.
        if (Math.Abs(point.X - _movedX) >= 2 || Math.Abs(point.Y - _movedY) >= 2)
        {
            _movedX = point.X; _movedY = point.Y;
            PenMoved?.Invoke(point);
        }
    }

    private void UpdateTip(bool down)
    {
        if (down == _tip) return;
        _tip = down;
        // Commit on release, not on press. If we acted on tip-down and closed the
        // overlay, the pen was still physically touching: the following contact
        // reports then landed on the window underneath and it began a drag-drop
        // (the blue move/copy cursor). Holding the commit until tip-up keeps the
        // whole press over our overlay, so nothing leaks to the app below.
        if (!down && LastPenPoint is { } point) PenTapped?.Invoke(point);
    }

    private void UpdateButtons(bool button0, bool button1)
    {
        if (button0 != _button0)
        {
            _button0 = button0;
            if (button0 && LastPenPoint is { } point0) SideButtonPressed?.Invoke(0, point0);
        }
        if (button1 != _button1)
        {
            _button1 = button1;
            if (button1 && LastPenPoint is { } point1) SideButtonPressed?.Invoke(1, point1);
        }
    }

    private bool IsPenButtonDevice(IntPtr device)
    {
        if (_deviceCache.TryGetValue(device, out var result)) return result;
        uint length = 0;
        GetRawInputDeviceInfo(device, RidiDeviceName, null, ref length);
        var name = new StringBuilder((int)length + 1);
        result = GetRawInputDeviceInfo(device, RidiDeviceName, name, ref length) != uint.MaxValue &&
                 _deviceMatch(name.ToString());
        _deviceCache[device] = result;
        Log.Write("RAW-PEN", $"Raw input device {(result ? "accepted" : "ignored")}: {name}");
        return result;
    }

    public void Dispose()
    {
        _source?.RemoveHook(WndProc);
        _source = null;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDevice { public ushort UsagePage, Usage; public uint Flags; public IntPtr Target; }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputHeader { public uint Type, Size; public IntPtr Device, WParam; }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterRawInputDevices(RawInputDevice[] devices, uint count, uint size);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint GetRawInputData(IntPtr rawInput, uint command, IntPtr data, ref uint size, uint headerSize);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetRawInputDeviceInfo(IntPtr device, uint command, StringBuilder? data, ref uint size);
}
