using System.ComponentModel;
using System.Runtime.InteropServices;

namespace SkyFeather;

public sealed class SyntheticPen : IDisposable
{
    private readonly IntPtr _device;
    private bool _wasInRange;
    private bool _wasDown;

    public SyntheticPen()
    {
        _device = CreateSyntheticPointerDevice(3, 1, 3);
        if (_device == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    public void Inject(PenSample sample, double pressure, double maxX, double maxY)
    {
        if (!sample.InRange && !_wasInRange) return;
        var screenPoint = PenScreenMapper.Map(sample.X, sample.Y, maxX, maxY);
        var screenX = screenPoint.X;
        var screenY = screenPoint.Y;
        var info = new PointerTypeInfo { Type = 3 };
        info.Pen.Pointer.PointerType = 3;
        info.Pen.Pointer.PointerId = 1;
        info.Pen.Pointer.PixelLocation = new Point(screenX, screenY);
        info.Pen.Pointer.PixelLocationRaw = new Point(screenX, screenY);
        info.Pen.Pointer.PointerFlags = 0x2000;
        if (sample.InRange) info.Pen.Pointer.PointerFlags |= 0x0002;
        if (sample.Tip) info.Pen.Pointer.PointerFlags |= 0x0004 | 0x0010;
        if (sample.Barrel) info.Pen.PenFlags |= 0x0001;
        if (sample.Eraser) info.Pen.PenFlags |= 0x0004;
        info.Pen.PenMask = 0x0001 | 0x0004 | 0x0008;
        info.Pen.Pressure = (uint)Math.Clamp(Math.Round(pressure * 1024), 0, 1024);
        info.Pen.TiltX = Math.Clamp(sample.TiltX / 100, -90, 90);
        info.Pen.TiltY = Math.Clamp(sample.TiltY / 100, -90, 90);

        if (sample.Tip && !_wasDown) info.Pen.Pointer.PointerFlags |= 0x10000 | 0x0001;
        else if (!sample.Tip && _wasDown) info.Pen.Pointer.PointerFlags |= 0x40000;
        else info.Pen.Pointer.PointerFlags |= 0x20000;

        if (!InjectSyntheticPointerInput(_device, new[] { info }, 1))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        _wasInRange = sample.InRange;
        _wasDown = sample.Tip;
    }

    public void Dispose() { if (_device != IntPtr.Zero) DestroySyntheticPointerDevice(_device); }

    [StructLayout(LayoutKind.Sequential)] private struct Point { public int X, Y; public Point(int x, int y) { X = x; Y = y; } }
    [StructLayout(LayoutKind.Sequential)] private struct PointerInfo
    {
        public uint PointerType, PointerId, FrameId, PointerFlags;
        public IntPtr SourceDevice, HwndTarget;
        public Point PixelLocation, HimetricLocation, PixelLocationRaw, HimetricLocationRaw;
        public uint Time, HistoryCount;
        public int InputData;
        public uint KeyStates;
        public ulong PerformanceCount;
        public uint ButtonChangeType;
    }
    [StructLayout(LayoutKind.Sequential)] private struct PointerPenInfo
    {
        public PointerInfo Pointer;
        public uint PenFlags, PenMask, Pressure, Rotation;
        public int TiltX, TiltY;
    }
    [StructLayout(LayoutKind.Explicit)] private struct PointerTypeInfo
    {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public PointerPenInfo Pen;
    }

    [DllImport("user32.dll", SetLastError = true)] private static extern IntPtr CreateSyntheticPointerDevice(uint pointerType, uint maxCount, uint mode);
    [DllImport("user32.dll", SetLastError = true)] private static extern bool InjectSyntheticPointerInput(IntPtr device, [In] PointerTypeInfo[] pointerInfo, uint count);
    [DllImport("user32.dll")] private static extern void DestroySyntheticPointerDevice(IntPtr device);
}
