using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Forms;

namespace SkyFeather.ButtonProbe;

// Diagnostic only: shows what the WACF2200 side buttons actually emit.
// Registers Raw Input for every top level collection the device exposes, and
// additionally installs low level mouse/keyboard hooks in case the pen service
// has already converted the press into ordinary input.
internal static class Program
{
    private const int WmInput = 0x00FF;
    private const uint RidInput = 0x10000003;
    private const uint RidiDeviceName = 0x20000007;
    private const uint RidiDeviceInfo = 0x2000000B;
    private const uint RidevInputSink = 0x00000100;

    private static readonly string LogPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "SkyFeather", "logs", "buttonprobe.log");

    private static ProbeForm _form;
    private static IntPtr _mouseHook, _keyboardHook;
    private static HookProc _mouseProc, _keyboardProc;
    private static readonly Dictionary<IntPtr, string> Names = new();

    [STAThread]
    private static void Main()
    {
        Directory.CreateDirectory(Path.GetDirectoryName(LogPath)!);
        File.WriteAllText(LogPath, "");
        ApplicationConfiguration.Initialize();
        _form = new ProbeForm();
        _form.Load += (_, _) => Setup();
        Application.Run(_form);
    }

    private static void Setup()
    {
        Log($"Every key pressed anywhere while this window is open is written, with the time, to the file {LogPath}");
        Log("Do not type passwords. Delete the file when the diagnosis is done.");
        Log("=== Raw input device inventory ===");
        var pairs = new HashSet<(ushort Page, ushort Usage)>();

        uint count = 0;
        var listSize = (uint)Marshal.SizeOf<RawInputDeviceList>();
        GetRawInputDeviceList(null, ref count, listSize);
        var list = new RawInputDeviceList[count];
        GetRawInputDeviceList(list, ref count, listSize);

        foreach (var entry in list)
        {
            var name = DeviceName(entry.Device);
            var info = Marshal.AllocHGlobal(64);
            try
            {
                Marshal.WriteInt32(info, 0, 64);
                uint size = 64;
                if (GetRawInputDeviceInfo(entry.Device, RidiDeviceInfo, info, ref size) == uint.MaxValue) continue;
                var type = (uint)Marshal.ReadInt32(info, 4);
                ushort page = 0, usage = 0;
                if (type == 2)
                {
                    page = (ushort)Marshal.ReadInt16(info, 20);
                    usage = (ushort)Marshal.ReadInt16(info, 22);
                }
                var isTarget = name.Contains("WACF2200", StringComparison.OrdinalIgnoreCase);
                if (isTarget)
                {
                    Log($"  type={type} page=0x{page:X4} usage=0x{usage:X4}  {name}");
                    if (type == 2 && (page, usage) != (0, 0)) pairs.Add((page, usage));
                    if (type == 0) pairs.Add((0x01, 0x02));
                    if (type == 1) pairs.Add((0x01, 0x06));
                }
            }
            finally { Marshal.FreeHGlobal(info); }
        }

        // Catch-all pages too, in case the button lives on a collection that is
        // not enumerated against the WACF2200 name.
        pairs.Add((0x01, 0x01)); pairs.Add((0x01, 0x02)); pairs.Add((0x0D, 0x01));
        pairs.Add((0x0D, 0x02)); pairs.Add((0x0C, 0x01)); pairs.Add((0x00FF, 0x0002));

        var devices = pairs.Select(p => new RawInputDevice
        {
            UsagePage = p.Page, Usage = p.Usage, Flags = RidevInputSink, Target = _form.Handle
        }).ToArray();

        Log($"=== Registering {devices.Length} collections ===");
        foreach (var d in devices) Log($"  page=0x{d.UsagePage:X4} usage=0x{d.Usage:X4}");
        if (!RegisterRawInputDevices(devices, (uint)devices.Length, (uint)Marshal.SizeOf<RawInputDevice>()))
            Log($"RegisterRawInputDevices FAILED: {Marshal.GetLastWin32Error()}");
        else
            Log("Registered OK");

        _mouseProc = MouseHook;
        _keyboardProc = KeyboardHook;
        _mouseHook = SetWindowsHookEx(14, _mouseProc, IntPtr.Zero, 0);
        _keyboardHook = SetWindowsHookEx(13, _keyboardProc, IntPtr.Zero, 0);
        Log($"Hooks: mouse={_mouseHook != IntPtr.Zero} keyboard={_keyboardHook != IntPtr.Zero}");
        Log("");
        Log(">>> PRESS THE PEN SIDE BUTTONS NOW <<<");
    }

    internal static void OnInput(IntPtr lParam)
    {
        uint size = 0;
        var headerSize = (uint)Marshal.SizeOf<RawInputHeader>();
        if (GetRawInputData(lParam, RidInput, IntPtr.Zero, ref size, headerSize) != 0 || size == 0) return;
        var buffer = Marshal.AllocHGlobal((int)size);
        try
        {
            if (GetRawInputData(lParam, RidInput, buffer, ref size, headerSize) != size) return;
            var type = (uint)Marshal.ReadInt32(buffer, 0);
            var device = Marshal.ReadIntPtr(buffer, 8);
            var name = DeviceName(device);
            if (!name.Contains("WACF2200", StringComparison.OrdinalIgnoreCase)) return;

            var tag = name.Contains("col", StringComparison.OrdinalIgnoreCase)
                ? name[(name.IndexOf("col", StringComparison.OrdinalIgnoreCase))..][..5] : "?";

            if (type == 2)
            {
                var hid = buffer + (int)headerSize;
                var reportSize = Marshal.ReadInt32(hid);
                var reportCount = Marshal.ReadInt32(hid + 4);
                for (var i = 0; i < reportCount; i++)
                {
                    var bytes = new byte[reportSize];
                    Marshal.Copy(hid + 8 + i * reportSize, bytes, 0, reportSize);
                    Log($"HID  {tag}  {Convert.ToHexString(bytes)}");
                }
            }
            else if (type == 0)
            {
                var flags = (ushort)Marshal.ReadInt16(buffer, (int)headerSize + 4);
                if (flags != 0) Log($"MOUSE {tag} buttonFlags=0x{flags:X4}");
            }
            else if (type == 1)
            {
                var vkey = (ushort)Marshal.ReadInt16(buffer, (int)headerSize + 6);
                Log($"KEY  {tag} vkey=0x{vkey:X2}");
            }
        }
        finally { Marshal.FreeHGlobal(buffer); }
    }

    private static IntPtr MouseHook(int code, IntPtr wParam, IntPtr lParam)
    {
        if (code >= 0)
        {
            var msg = (int)wParam;
            // ignore plain movement
            if (msg != 0x0200) Log($"HOOK mouse msg=0x{msg:X4} extra=0x{Marshal.ReadInt32(lParam, 20):X8}");
        }
        return CallNextHookEx(_mouseHook, code, wParam, lParam);
    }

    private static IntPtr KeyboardHook(int code, IntPtr wParam, IntPtr lParam)
    {
        if (code >= 0 && ((int)wParam == 0x0100 || (int)wParam == 0x0104))
            Log($"HOOK key vk=0x{Marshal.ReadInt32(lParam, 0):X2}");
        return CallNextHookEx(_keyboardHook, code, wParam, lParam);
    }

    private static string DeviceName(IntPtr device)
    {
        if (Names.TryGetValue(device, out var cached)) return cached;
        uint length = 0;
        GetRawInputDeviceInfo(device, RidiDeviceName, null, ref length);
        var sb = new StringBuilder((int)length + 1);
        var name = GetRawInputDeviceInfo(device, RidiDeviceName, sb, ref length) == uint.MaxValue ? "" : sb.ToString();
        Names[device] = name;
        return name;
    }

    internal static void Log(string line)
    {
        var stamped = line.Length == 0 ? "" : $"{DateTime.Now:HH:mm:ss.fff}  {line}";
        try { File.AppendAllText(LogPath, stamped + Environment.NewLine); } catch { }
        _form?.Append(stamped);
    }

    private sealed class ProbeForm : Form
    {
        private readonly TextBox _box = new()
        {
            Multiline = true, Dock = DockStyle.Fill, ScrollBars = ScrollBars.Vertical,
            ReadOnly = true, Font = new System.Drawing.Font("Consolas", 9f)
        };

        public ProbeForm()
        {
            Text = "Sky Feather button probe — press the pen side buttons";
            Width = 900; Height = 600; TopMost = true;
            Controls.Add(_box);
        }

        public void Append(string line) => _box.AppendText(line + Environment.NewLine);

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == WmInput) OnInput(m.LParam);
            base.WndProc(ref m);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDevice { public ushort UsagePage, Usage; public uint Flags; public IntPtr Target; }
    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDeviceList { public IntPtr Device; public uint Type; }
    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputHeader { public uint Type, Size; public IntPtr Device, WParam; }

    private delegate IntPtr HookProc(int code, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterRawInputDevices(RawInputDevice[] devices, uint count, uint size);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint GetRawInputData(IntPtr rawInput, uint command, IntPtr data, ref uint size, uint headerSize);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetRawInputDeviceInfo(IntPtr device, uint command, StringBuilder data, ref uint size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "GetRawInputDeviceInfoW")]
    private static extern uint GetRawInputDeviceInfo(IntPtr device, uint command, IntPtr data, ref uint size);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint GetRawInputDeviceList([In, Out] RawInputDeviceList[] list, ref uint count, uint size);
    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr SetWindowsHookEx(int idHook, HookProc proc, IntPtr module, uint threadId);
    [DllImport("user32.dll")]
    private static extern IntPtr CallNextHookEx(IntPtr hook, int code, IntPtr wParam, IntPtr lParam);
}
