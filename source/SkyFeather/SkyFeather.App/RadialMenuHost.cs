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
    // Non-null only when the menu is fully prepared; until then it is in _preparing.
    private RadialWindow? _window;
    private RadialWindow? _preparing;
    // The pen is on the screen. Touched only on the menu thread.
    private bool _touching;
    // Counted by the calling thread as it posts a touch, a leave or a lost contact: each makes an earlier Show stale.
    private int _penEvents;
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
        Rebuild();
        _ready.Set();
        Dispatcher.Run();
    }

    private void Rebuild()
    {
        _window?.Destroy();
        _preparing?.Destroy();
        _window = null;
        var next = new RadialWindow(_config);
        _preparing = next;
        // Never called for a window destroyed meanwhile.
        next.Prepare(() =>
        {
            _preparing = null;
            _window = next;
        });
    }

    /// <summary>Shows the already-rendered menu at a screen point.</summary>
    public void Show(System.Drawing.Point? at)
    {
        var seen = Volatile.Read(ref _penEvents);
        Post(() =>
        {
            // The menu opens only for a pen above the screen: lifting a pen that already touches would count as
            // a tap and run the slot under it. This runs later than the press, so it is checked here, and a touch
            // or a leave that is already queued behind this Show refuses it too.
            if (_touching)
            {
                Log.Write("RADIAL", "menu not shown: the pen touches the screen");
                return;
            }
            if (Volatile.Read(ref _penEvents) != seen)
            {
                Log.Write("RADIAL", "menu not shown: the pen touched or left while the menu was busy");
                return;
            }
            if (_window is null)
            {
                Log.Write("RADIAL", "menu not shown: it is still being drawn");
                return;
            }
            _window.HideMenu();
            _window.ShowAtCursor(at);
            StartHoverRendering();
        });
    }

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

    /// <summary>Both edges of the pen's contact with the screen; the point is null when unknown.</summary>
    public void Contact(bool down, System.Drawing.Point? point)
    {
        if (down) Interlocked.Increment(ref _penEvents);
        Post(() =>
        {
            _touching = down;
            if (down)
            {
                _window?.HandlePenDown(point);
                return;
            }
            StopHoverRendering();
            _window?.HandlePenUp(point);
        });
    }

    /// <summary>The pen left range.</summary>
    public void Close()
    {
        Interlocked.Increment(ref _penEvents);
        Post(() =>
        {
            StopHoverRendering();
            _window?.HideMenu();
        });
    }

    /// <summary>The pen's stream ended without a lift: not a tap, the touch is forgotten.</summary>
    public void ContactLost()
    {
        Interlocked.Increment(ref _penEvents);
        Post(() =>
        {
            _touching = false;
            StopHoverRendering();
            _window?.HideMenu();
        });
    }

    public void Refresh() => Post(() =>
    {
        StopHoverRendering();
        Rebuild();
    });

    private void Post(Action action) => _dispatcher?.BeginInvoke(action);

    public void Dispose() => _dispatcher?.BeginInvoke(() =>
    {
        StopHoverRendering();
        _window?.Destroy();
        _preparing?.Destroy();
        Dispatcher.CurrentDispatcher.InvokeShutdown();
    });
}
