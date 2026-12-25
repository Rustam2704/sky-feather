using System.ComponentModel;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Runtime.InteropServices;
using System.Windows.Interop;
using System.Windows.Media.Animation;
using System.Windows.Threading;

namespace SkyFeather;

public partial class RadialWindow : Window
{
    private readonly Config _config;
    private const int CenterRegion = 8;
    private RadialBitmapCache _bitmapCache = null!;
    private Image _background = null!;
    private Image _activeOverlay = null!;
    private MatrixTransform _activeTransform = null!;
    private readonly List<Image> _normalLayers = [];
    private readonly List<MatrixTransform> _normalTransforms = [];
    private readonly List<Image> _warmupLayers = [];
    private int _selected = -1;
    private bool _armed;
    // The pen's present touch began on this open menu.
    private bool _touchOnMenu;
    // When the menu was last shown (PenTime).
    private int _shownAt;
    private bool _closing;

    public RadialWindow(Config config)
    {
        InitializeComponent();
        _config = config;
        // The overlay must never take focus: it sits on top of the app the user
        // is working in, and the action it fires (Ctrl+Z, Backspace, …) has to
        // reach THAT app, not this window. It also must not go through the
        // activation handshake, which used to swallow the first pen tap.
        ShowActivated = false;
        KeyDown += (_, e) => { if (e.Key == Key.Escape) HideMenu(); };
        Draw();
    }

    private const int GwlExStyle = -20;
    private const int WsExNoActivate = 0x08000000;
    private const int WsExToolWindow = 0x00000080;
    private static readonly IntPtr HwndTopmost = new(-1);
    private const uint SwpNoSize = 0x0001, SwpNoMove = 0x0002, SwpNoActivate = 0x0010;
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr insertAfter, int x, int y, int cx, int cy, uint flags);

    public void Prepare(Action ready)
    {
        var hwnd = new WindowInteropHelper(this).EnsureHandle();
        SetWindowLong(hwnd, GwlExStyle, GetWindowLong(hwnd, GwlExStyle) | WsExNoActivate | WsExToolWindow);
        var virtualScreen = System.Windows.Forms.SystemInformation.VirtualScreen;
        Left = virtualScreen.Left - Width - 64;
        Top = virtualScreen.Top - Height - 64;
        Opacity = 0.001;
        Show();
        Surface.UpdateLayout();

        // No nested message loop to wait for the frame: what is queued for this thread (a Show, another
        // Refresh) would run inside it, on a half-prepared window.
        EventHandler? rendered = null;
        var timeout = new DispatcherTimer(DispatcherPriority.Render)
        {
            Interval = TimeSpan.FromMilliseconds(250)
        };
        void Finish()
        {
            if (rendered is not null) CompositionTarget.Rendering -= rendered;
            timeout.Stop();
            // Rendering comes just before the frame is drawn, so the rest is queued behind it.
            Dispatcher.BeginInvoke(() =>
            {
                if (_closing) return; // replaced or destroyed meanwhile
                foreach (var layer in _warmupLayers) Surface.Children.Remove(layer);
                _warmupLayers.Clear();
                Hide();
                Opacity = 1;
                ready();
            });
        }
        rendered = (_, _) => Finish();
        timeout.Tick += (_, _) => Finish();
        CompositionTarget.Rendering += rendered;
        timeout.Start();
    }

    public void ShowAtCursor(System.Drawing.Point? at = null)
    {
        // Fall back to the cursor only when opened from the UI, where it is valid.
        var p = at ?? System.Windows.Forms.Cursor.Position;

        var hwnd = new WindowInteropHelper(this).EnsureHandle();
        SetWindowLong(hwnd, GwlExStyle, GetWindowLong(hwnd, GwlExStyle) | WsExNoActivate | WsExToolWindow);

        // Move the hidden HWND onto the target monitor first, so Windows applies
        // that monitor's DPI before its physical size is read. Global desktop
        // coordinates must not be multiplied by WPF's per-window DPI matrix.
        SetWindowPos(hwnd, HwndTopmost, p.X, p.Y, 0, 0, SwpNoSize | SwpNoActivate);
        GetWindowRect(hwnd, out var windowRect);
        var pixelWidth = windowRect.Right - windowRect.Left;
        var pixelHeight = windowRect.Bottom - windowRect.Top;
        // Clamp only by the selectable ring radius, not by half of the larger
        // transparent HWND. This is the minimum inward shift that keeps every
        // radial sector reachable at a screen edge.
        var working = System.Windows.Forms.Screen.FromPoint(p).WorkingArea;
        var radiusX = (int)Math.Ceiling(RadialRenderer.Outer * pixelWidth / RadialRenderer.Size);
        var radiusY = (int)Math.Ceiling(RadialRenderer.Outer * pixelHeight / RadialRenderer.Size);
        var centerX = Math.Clamp(p.X, working.Left + radiusX, working.Right - radiusX);
        var centerY = Math.Clamp(p.Y, working.Top + radiusY, working.Bottom - radiusY);
        var x = centerX - pixelWidth / 2;
        var y = centerY - pixelHeight / 2;
        // Put the hidden HWND at its final coordinates before making it visible,
        // so no frame can be rendered at the previous/off-screen position.
        SetWindowPos(hwnd, HwndTopmost, x, y, 0, 0, SwpNoSize | SwpNoActivate);
        Show();
        _armed = true;
        _touchOnMenu = false;
        _shownAt = PenTime.Now;
        InstallDismissHooks();
    }

    // The overlay never has focus, so it gets no key events and no click when the
    // user clicks elsewhere. Low-level hooks (as the Wacom service uses) dismiss
    // it on any mouse click outside the ring or any key press; the input still passes on.
    private void InstallDismissHooks()
    {
        _mouseProc = MouseHook;
        _keyProc = KeyHook;
        _mouseHook = SetWindowsHookEx(WhMouseLl, _mouseProc, IntPtr.Zero, 0);
        _keyHook = SetWindowsHookEx(WhKeyboardLl, _keyProc, IntPtr.Zero, 0);
    }

    private void RemoveDismissHooks()
    {
        if (_mouseHook != IntPtr.Zero) { UnhookWindowsHookEx(_mouseHook); _mouseHook = IntPtr.Zero; }
        if (_keyHook != IntPtr.Zero) { UnhookWindowsHookEx(_keyHook); _keyHook = IntPtr.Zero; }
        _mouseProc = null; _keyProc = null;
    }

    private IntPtr MouseHook(int code, IntPtr wParam, IntPtr lParam)
    {
        // A press Windows makes from the pen is not judged here: HandlePenDown gets the
        // pen itself, inside and outside the menu. On a screen whose scale differs from
        // the system's, this hook's coordinates do not match GetWindowRect, and a tap
        // on a sector would count as outside and close the menu.
        if (code >= 0 && !_closing && (int)wParam is 0x0201 or 0x0204 or 0x0207 && !IsFromPen(lParam))
        {
            var x = Marshal.ReadInt32(lParam, 0);
            var y = Marshal.ReadInt32(lParam, 4);
            var hwnd = new WindowInteropHelper(this).Handle;
            // The transparent corners of the window are outside the menu too.
            if (hwnd != IntPtr.Zero && !IsOnDisc(new System.Drawing.Point(x, y)))
                Dispatcher.BeginInvoke(() => { if (!_closing) HideMenu(); });
        }
        return CallNextHookEx(_mouseHook, code, wParam, lParam);
    }

    // MSLLHOOKSTRUCT: pt, mouseData, flags, time, then the pointer-sized dwExtraInfo,
    // which carries the signature MI_WP_SIGNATURE for a pen and, with bit 0x80, a finger.
    private static bool IsFromPen(IntPtr hookData)
    {
        var extra = Marshal.ReadIntPtr(hookData, IntPtr.Size == 8 ? 24 : 20).ToInt64();
        return (extra & 0xFFFFFF80) == 0xFF515700;
    }

    private IntPtr KeyHook(int code, IntPtr wParam, IntPtr lParam)
    {
        if (code >= 0 && !_closing && (int)wParam is 0x0100 or 0x0104)
            Dispatcher.BeginInvoke(() => { if (!_closing) HideMenu(); });
        return CallNextHookEx(_keyHook, code, wParam, lParam);
    }

    private const int WhMouseLl = 14, WhKeyboardLl = 13;
    private IntPtr _mouseHook, _keyHook;
    private HookProc? _mouseProc, _keyProc;
    private delegate IntPtr HookProc(int code, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", SetLastError = true)] private static extern IntPtr SetWindowsHookEx(int idHook, HookProc proc, IntPtr module, uint threadId);
    [DllImport("user32.dll")] private static extern bool UnhookWindowsHookEx(IntPtr hook);
    [DllImport("user32.dll")] private static extern IntPtr CallNextHookEx(IntPtr hook, int code, IntPtr wParam, IntPtr lParam);

    private void Draw()
    {
        _bitmapCache = RadialRenderer.BuildBitmapCache(_config.Radial, RadialRenderer.GlyphFor(_config.RadialCenter), 25);
        Surface.Children.Clear();
        _normalLayers.Clear();
        _normalTransforms.Clear();
        _background = CachedImage(_bitmapCache.Background, 1);
        _activeTransform = new MatrixTransform(Matrix.Identity);
        Surface.Children.Add(_background);
        foreach (var tile in _bitmapCache.NormalRegions)
        {
            var transform = new MatrixTransform(Matrix.Identity);
            var layer = CachedTile(tile, 1, transform);
            _normalTransforms.Add(transform);
            _normalLayers.Add(layer);
            Surface.Children.Add(layer);
        }
        _activeOverlay = CachedImage(null, 0, _activeTransform);
        Surface.Children.Add(_activeOverlay);

        foreach (var tile in _bitmapCache.Highlights)
        {
            var layer = CachedTile(tile, RadialRenderer.DormantOpacity);
            _warmupLayers.Add(layer);
            Surface.Children.Add(layer);
        }
    }

    private static Image CachedImage(ImageSource? source, double opacity, Transform? transform = null)
    {
        var image = new Image
        {
            Width = RadialRenderer.Size, Height = RadialRenderer.Size,
            Source = source, Opacity = opacity, IsHitTestVisible = false,
            Stretch = Stretch.Fill, RenderTransform = transform ?? Transform.Identity
        };
        RenderOptions.SetBitmapScalingMode(image, BitmapScalingMode.Linear);
        return image;
    }

    private static Image CachedTile(RadialBitmapTile tile, double opacity, Transform? transform = null)
    {
        var image = new Image
        {
            Width = tile.Bounds.Width, Height = tile.Bounds.Height,
            Source = tile.Source, Opacity = opacity, IsHitTestVisible = false,
            Stretch = Stretch.Fill, RenderTransform = transform ?? Transform.Identity
        };
        Canvas.SetLeft(image, tile.Bounds.X);
        Canvas.SetTop(image, tile.Bounds.Y);
        RenderOptions.SetBitmapScalingMode(image, BitmapScalingMode.Linear);
        return image;
    }

    protected override void OnClosing(CancelEventArgs e)
    {
        _closing = true;
        _armed = false;
        RemoveDismissHooks();
        base.OnClosing(e);
    }

    public void HideMenu()
    {
        if (_closing) return;
        _armed = false;
        _touchOnMenu = false;
        RemoveDismissHooks();
        ResetVisualState();
        Hide();
    }

    public void Destroy()
    {
        if (_closing) return;
        _closing = true;
        _armed = false;
        RemoveDismissHooks();
        Close();
    }

    // Region under a point: 0..7 for a sector, CenterRegion for the centre, or
    // -1 when outside the ring.
    private static int RegionAt(System.Windows.Point p)
    {
        var dx = p.X - RadialRenderer.Cx; var dy = p.Y - RadialRenderer.Cy;
        var radius = Math.Sqrt(dx * dx + dy * dy);
        if (radius > RadialRenderer.Outer) return -1;
        if (radius < RadialRenderer.Inner) return CenterRegion;
        var degrees = Math.Atan2(dy, dx) * 180 / Math.PI;
        return (int)Math.Floor((degrees + 112.5 + 360) % 360 / 45);
    }

    // Converts a physical-pixel screen point into Surface (DIP) coordinates,
    // returning false when the point is outside this window.
    private bool ToSurface(System.Drawing.Point screen, out Point local)
    {
        local = default;
        var hwnd = new WindowInteropHelper(this).Handle;
        if (hwnd == IntPtr.Zero || !GetWindowRect(hwnd, out var r)) return false;
        if (screen.X < r.Left || screen.X >= r.Right || screen.Y < r.Top || screen.Y >= r.Bottom) return false;
        var source = HwndSource.FromHwnd(hwnd);
        var toDip = source?.CompositionTarget?.TransformFromDevice ?? Matrix.Identity;
        local = toDip.Transform(new Point(screen.X - r.Left, screen.Y - r.Top));
        return true;
    }

    // On the ring or its centre.
    private bool IsOnDisc(System.Drawing.Point screen) =>
        ToSurface(screen, out var local) && RegionAt(local) >= 0;

    /// <summary>Highlights the region the hovering pen is over, from the HID point.</summary>
    public void UpdateHover(System.Drawing.Point screen)
    {
        if (_closing || !_armed || !IsVisible) return;
        var next = ToSurface(screen, out var local) ? RegionAt(local) : -1;
        if (next == _selected) return;
        SelectRegion(next);
    }

    private void SelectRegion(int next)
    {
        if (_selected >= 0 && _activeOverlay.Source is not null)
        {
            var outgoingScale = _activeTransform.Matrix.M11;
            var oldNormal = _normalLayers[_selected];
            var oldTransform = _normalTransforms[_selected];
            var oldTile = _bitmapCache.NormalRegions[_selected];
            oldTransform.BeginAnimation(MatrixTransform.MatrixProperty, null);
            oldTransform.Matrix = ScaleForTile(outgoingScale, oldTile);
            oldNormal.Opacity = 1;
            AnimateMatrix(oldTransform, Matrix.Identity, null);
        }

        _activeOverlay.Opacity = 0;
        _activeOverlay.Source = null;
        _selected = next;
        _activeTransform.BeginAnimation(MatrixTransform.MatrixProperty, null);
        _activeTransform.Matrix = Matrix.Identity;
        if (next < 0) return;

        var normalTransform = _normalTransforms[next];
        var startScale = normalTransform.Matrix.M11;
        normalTransform.BeginAnimation(MatrixTransform.MatrixProperty, null);
        normalTransform.Matrix = Matrix.Identity;
        _normalLayers[next].Opacity = 0;
        var tile = _bitmapCache.Highlights[next];
        _activeOverlay.Width = tile.Bounds.Width;
        _activeOverlay.Height = tile.Bounds.Height;
        Canvas.SetLeft(_activeOverlay, tile.Bounds.X);
        Canvas.SetTop(_activeOverlay, tile.Bounds.Y);
        _activeOverlay.Source = tile.Source;
        _activeOverlay.Opacity = 1;
        _activeTransform.Matrix = ScaleForTile(startScale, tile);
        var hoverScale = next == CenterRegion ? RadialRenderer.HoverScale : RadialRenderer.SectorHoverScale;
        var target = ScaleForTile(hoverScale, tile);
        AnimateMatrix(_activeTransform, target, null);
    }

    private static Matrix ScaleForTile(double scale, RadialBitmapTile tile)
    {
        var matrix = Matrix.Identity;
        matrix.ScaleAt(scale, scale,
            RadialRenderer.Cx - tile.Bounds.X, RadialRenderer.Cy - tile.Bounds.Y);
        return matrix;
    }

    private sealed class LogarithmicMatrixAnimation : MatrixAnimationBase
    {
        private const double Strength = 5.0;
        public static readonly DependencyProperty FromProperty = DependencyProperty.Register(
            nameof(From), typeof(Matrix), typeof(LogarithmicMatrixAnimation), new PropertyMetadata(Matrix.Identity));
        public static readonly DependencyProperty ToProperty = DependencyProperty.Register(
            nameof(To), typeof(Matrix), typeof(LogarithmicMatrixAnimation), new PropertyMetadata(Matrix.Identity));

        public Matrix From { get => (Matrix)GetValue(FromProperty); set => SetValue(FromProperty, value); }
        public Matrix To { get => (Matrix)GetValue(ToProperty); set => SetValue(ToProperty, value); }

        protected override Matrix GetCurrentValueCore(Matrix defaultOriginValue,
            Matrix defaultDestinationValue, AnimationClock animationClock)
        {
            var time = animationClock.CurrentProgress ?? 0;
            var progress = Math.Log(1 + (Math.Exp(Strength) - 1) * time) / Strength;
            static double Lerp(double from, double to, double amount) => from + (to - from) * amount;
            return new Matrix(
                Lerp(From.M11, To.M11, progress), Lerp(From.M12, To.M12, progress),
                Lerp(From.M21, To.M21, progress), Lerp(From.M22, To.M22, progress),
                Lerp(From.OffsetX, To.OffsetX, progress), Lerp(From.OffsetY, To.OffsetY, progress));
        }

        protected override Freezable CreateInstanceCore() => new LogarithmicMatrixAnimation();
    }

    private static void AnimateMatrix(MatrixTransform transform, Matrix target, Action? completed)
    {
        var animation = new LogarithmicMatrixAnimation
        {
            From = transform.Matrix, To = target, Duration = RadialRenderer.HoverDuration
        };
        // 150 ms at 40 FPS gives exactly six animation frames.
        Timeline.SetDesiredFrameRate(animation, 40);
        if (completed is not null) animation.Completed += (_, _) => completed();
        transform.BeginAnimation(MatrixTransform.MatrixProperty, animation, HandoffBehavior.SnapshotAndReplace);
    }

    private void ResetVisualState()
    {
        _selected = -1;
        _activeTransform.BeginAnimation(MatrixTransform.MatrixProperty, null);
        _activeTransform.Matrix = Matrix.Identity;
        _activeOverlay.Opacity = 0;
        _activeOverlay.Source = null;
        for (var i = 0; i < _normalLayers.Count; i++)
        {
            _normalTransforms[i].BeginAnimation(MatrixTransform.MatrixProperty, null);
            _normalTransforms[i].Matrix = Matrix.Identity;
            _normalLayers[i].Opacity = 1;
        }
    }

    /// <summary>
    /// The pen touched the screen, at a HID coordinate in physical screen pixels. Only a touch that begins
    /// on the menu may choose from it; one beside it belongs to the program below and closes the menu at once.
    /// A touch not after the menu was shown (time, PenTime) closes it too, and nothing is chosen.
    /// </summary>
    public void HandlePenDown(System.Drawing.Point? screen, int time)
    {
        if (_closing || !_armed || !IsVisible) return;
        // Such a touch began before the person could see the menu (its report waited while the UI thread was
        // busy). The menu must not stand under a touching pen, and its lift, which finds the menu hidden,
        // chooses nothing.
        if (!PenTime.IsAfter(time, _shownAt))
        {
            HideMenu();
            // Both times, so that a real machine's log shows whether the two clocks agree.
            Log.Write("RADIAL", $"menu hidden: the pen touched before the menu was shown (touch at {time}, shown at {_shownAt})");
            return;
        }
        if (screen is { } point && IsOnDisc(point)) _touchOnMenu = true;
        else HideMenu();
    }

    /// <summary>
    /// Commits a pen tap at the point of the lift. With HandlePenDown this is the single authoritative path:
    /// selection is driven by the HID stream, not by WPF mouse events, so it does not depend on the window
    /// being active or foreground.
    /// </summary>
    public void HandlePenUp(System.Drawing.Point? screen)
    {
        if (_closing || !_armed || !IsVisible || !_touchOnMenu) return;

        // Lifted outside the ring, or at an unknown point: only dismiss.
        var region = screen is { } point && ToSurface(point, out var local) ? RegionAt(local) : -1;
        HideMenu();
        if (region == CenterRegion)
        {
            Run(_config.RadialCenter.Kind, _config.RadialCenter.Value);
        }
        else if (region >= 0 && region < _config.Radial.Count)
        {
            var selected = _config.Radial[region];
            Run(selected.Kind, selected.Value);
        }
    }

    // Off the menu's thread: starting a program can take long (an administrator prompt, a slow network path)
    // and the menu's queue must not stand behind it. The side buttons do the same.
    private static void Run(ActionKind kind, string value) =>
        _ = Task.Run(() => ActionExecutor.Execute(kind, value));

    // Mouse path, for opening the menu from the app UI with a mouse. Pen input
    // never relies on these — it goes through UpdateHover / HandlePenDown / HandlePenUp.
    private void Surface_OnMouseLeftButtonDown(object sender, MouseButtonEventArgs e)
    {
        if (_closing) return;
        // WPF makes a mouse press of a pen's touch too: that one is HandlePenUp's,
        // which acts when the pen is lifted.
        if (e.StylusDevice?.TabletDevice?.Type == TabletDeviceType.Stylus) return;
        var region = RegionAt(e.GetPosition(Surface));
        HideMenu();
        if (region == CenterRegion)
        {
            Run(_config.RadialCenter.Kind, _config.RadialCenter.Value);
        }
        else if (region >= 0 && region < _config.Radial.Count)
        {
            var selected = _config.Radial[region];
            Run(selected.Kind, selected.Value);
        }
    }

    private void Surface_OnMouseRightButtonDown(object sender, MouseButtonEventArgs e) => HideMenu();

    [StructLayout(LayoutKind.Sequential)] private struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll", SetLastError = true)] private static extern int GetWindowLong(IntPtr hwnd, int index);
    [DllImport("user32.dll", SetLastError = true)] private static extern int SetWindowLong(IntPtr hwnd, int index, int value);
}
