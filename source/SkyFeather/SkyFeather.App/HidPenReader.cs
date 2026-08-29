using HidSharp;

namespace SkyFeather;

public sealed class HidPenReader : IDisposable
{
    private readonly CancellationTokenSource _stop = new();
    private HidStream? _penStream;
    private int _started;

    public event Action<PenSample>? PenChanged;
    public event Action<string>? StatusChanged;

    public void Start()
    {
        if (Interlocked.Exchange(ref _started, 1) != 0) return;
        _ = Task.Run(() => RunPen(_stop.Token));
    }

    private async Task RunPen(CancellationToken token)
    {
        while (!token.IsCancellationRequested)
        {
            try
            {
                var device = Find("col06");
                if (device is null || !device.TryOpen(out _penStream)) throw new IOException("COL06 unavailable");
                _penStream.ReadTimeout = 1000;
                StatusChanged?.Invoke(Localization.T("PenConnected"));
                var data = new byte[Math.Max(22, device.GetMaxInputReportLength())];
                while (!token.IsCancellationRequested)
                {
                    int count;
                    try { count = _penStream.Read(data, 0, data.Length); }
                    catch (TimeoutException) { continue; }
                    if (count < 22 || data[0] != 0x0B) continue;
                    var flags = data[1];
                    // Report 11 status bits, in descriptor order:
                    // bit0 Tip, bit1 Barrel, bit2 Eraser, bit3 Invert,
                    // bit4 Secondary Barrel, bit5 In Range.
                    PenChanged?.Invoke(new PenSample(
                        ReadU16(data, 2), ReadU16(data, 4), ReadU16(data, 6),
                        (flags & 0x01) != 0, (flags & 0x02) != 0, (flags & 0x04) != 0,
                        (flags & 0x10) != 0, (flags & 0x08) != 0, (flags & 0x20) != 0,
                        DecodeTilt(ReadU16(data, 16)), DecodeTilt(ReadU16(data, 18)), ReadU16(data, 20)));
                }
            }
            catch (Exception ex) when (!token.IsCancellationRequested)
            {
                StatusChanged?.Invoke($"{Localization.T("PenReconnecting")}: {ex.Message}");
                Log.Write("HID-COL06", "Read failed; reconnect scheduled", ex);
                try { await Task.Delay(1000, token).ConfigureAwait(false); } catch (OperationCanceledException) { }
            }
            finally { _penStream?.Dispose(); _penStream = null; }
        }
    }

    private static HidDevice? Find(string collection) => DeviceList.Local.GetHidDevices(0x056A)
        .FirstOrDefault(d => d.DevicePath.Contains("WACF2200", StringComparison.OrdinalIgnoreCase)
                          && d.DevicePath.Contains(collection, StringComparison.OrdinalIgnoreCase));
    private static ushort ReadU16(byte[] b, int i) => (ushort)(b[i] | b[i + 1] << 8);
    private static int DecodeTilt(ushort raw) => raw > 32767 ? raw - 65536 : raw;

    public void Dispose()
    {
        _stop.Cancel();
        _penStream?.Dispose();
        _stop.Dispose();
    }
}
