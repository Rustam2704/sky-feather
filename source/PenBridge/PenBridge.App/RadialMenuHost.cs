using System.Windows.Threading;
using System.Windows.Media;

namespace SkyFeather;

/// <summary>
/// Runs the radial menu on its own dedicated STA thread with its own message
/// pump, the way the Wacom service does (its symbols expose CRadialMenu /
/// CCursorOverlay each with a RadialMenuMsgPump / CursorOverlayMsgPump). Keeping
/// the overlay off the main UI thread means the high-rate HID processing on the
/// main thread can never stall the menu's rendering or input, which was the
/// remaining source of laggy / "every other tap" behaviour.
///
/// Every public method is safe to call from any thread — including the HID
/// reader thread directly — because the work is marshalled onto this host's
/// dispatcher. The <see cref="RadialWindow"/> instance is only ever touched on
/// that dispatcher, so its state needs no locking.
/// </summary>
public sealed class RadialMenuHost : IDisposable
{
    private readonly Config _config;
    private readonly ManualResetEventSlim _ready = new(false);
    private Dispatcher? _dispatcher;
    private RadialWindow? _window;
    private long _latestHover;
    private long _renderedHover;
    private bool _hoverRendering;

    public RadialMenuHost(Config config)
    {
        _config = config;
        var thread = new Thread(ThreadMain) { IsBackground = true, Name = "SkyFeather.RadialMenu" };
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        _ready.Wait();
    }

    private void ThreadMain()
    {
        _dispatcher = Dispatcher.CurrentDispatcher;
        _window = new RadialWindow(_config);
        _window.Prepare();
        _ready.Set();
        Dispatcher.Run();
    }

    /// <summary>Shows the already-rendered menu at a screen point.</summary>
    public void Show(System.Drawing.Point? at) => Post(() =>
    {
        _window?.HideMenu();
        _window?.ShowAtCursor(at);
        StartHoverRendering();
    });

    /// <summary>Highlights the sector under the hovering pen.</summary>
    public void Hover(System.Drawing.Point point)
    {
        Interlocked.Exchange(ref _latestHover, Pack(point));
    }

    private void StartHoverRendering()
    {
        _renderedHover = Interlocked.Read(ref _latestHover);
        if (_hoverRendering) return;
        _hoverRendering = true;
        CompositionTarget.Rendering += RenderLatestHover;
    }

    private void StopHoverRendering()
    {
        if (!_hoverRendering) return;
        CompositionTarget.Rendering -= RenderLatestHover;
        _hoverRendering = false;
    }

    private void RenderLatestHover(object? sender, EventArgs args)
    {
        if (_window?.IsVisible != true)
        {
            StopHoverRendering();
            return;
        }
        var packed = Interlocked.Read(ref _latestHover);
        if (packed == _renderedHover) return;
        _renderedHover = packed;
        _window.UpdateHover(Unpack(packed));
    }

    private static long Pack(System.Drawing.Point point) =>
        ((long)(uint)point.X << 32) | (uint)point.Y;

    private static System.Drawing.Point Unpack(long packed) =>
        new((int)(packed >> 32), (int)packed);

    /// <summary>Commits a pen tap.</summary>
    public void Tap(System.Drawing.Point point) => Post(() =>
    {
        StopHoverRendering();
        _window?.HandlePenTap(point);
    });

    public void Close() => Post(() =>
    {
        StopHoverRendering();
        _window?.HideMenu();
    });

    public void Refresh() => Post(() =>
    {
        StopHoverRendering();
        _window?.Destroy();
        _window = new RadialWindow(_config);
        _window.Prepare();
    });

    private void Post(Action action) => _dispatcher?.BeginInvoke(action);

    public void Dispose() => _dispatcher?.BeginInvoke(() =>
    {
        StopHoverRendering();
        _window?.Destroy();
        Dispatcher.CurrentDispatcher.InvokeShutdown();
    });
}
