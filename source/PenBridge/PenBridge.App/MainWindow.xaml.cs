using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Shapes;
using System.Windows.Threading;
using SkyFeather.Pens;

namespace SkyFeather;

public partial class MainWindow : Window
{
    private readonly Config _config = Config.Load();
    private readonly HidPenReader _reader = new();
    private readonly RawButtonReader _rawButtons;
    private SyntheticPen? _synthetic;
    private readonly System.Windows.Forms.NotifyIcon _tray;
    private readonly System.Drawing.Icon _trayIcon;
    private DateTime _lastUi = DateTime.MinValue;
    private DateTime _lastInjectionError = DateTime.MinValue;
    private readonly RadialMenuHost _radialMenu;
    // Debounces each side button so one physical press fires once.
    private readonly DateTime[] _lastButtonFire = [DateTime.MinValue, DateTime.MinValue];
    private bool _penInRange;
    private OtdProfileIndex _otdIndex = OtdProfileIndex.Load();
    private readonly OtdSyncService _otdSync = new();
    private bool _syncing;
    private DispatcherTimer? _rescanTimer;
    private bool _settingsReady;
    private bool _changingAutoStart;

    public MainWindow()
    {
        InitializeComponent();
        Localization.SetLanguage(_config.Language);
        ApplyLocalization();
        PenDatabaseMenuItem.ContextMenu!.CustomPopupPlacementCallback = PlaceDatabaseMenu;
        LanguageButton.ContextMenu!.CustomPopupPlacementCallback = PlaceLanguageMenu;
        _rawButtons = new RawButtonReader(this);
        _radialMenu = new RadialMenuHost(_config);
        // Autostart is on by default: enable it on the first run, then honour the
        // registry (i.e. the user's later choice) on subsequent runs.
        if (_config.IsFreshInstall)
        {
            try { AutoStartManager.SetEnabled(true); } catch (Exception ex) { Log.Write("AUTOSTART", "Failed to enable by default", ex); }
            _config.AutoStartEnabled = true;
        }
        else
        {
            _config.AutoStartEnabled = AutoStartManager.IsEnabled();
        }
        try
        {
            _config.Save();
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Initial settings save failed", ex);
        }
        PressurePreset.Value = _config.PressurePreset;
        PressureModeToggle.IsChecked = _config.InjectionEnabled;
        UpdatePressureModeUi();
        AutoStartToggle.IsChecked = _config.AutoStartEnabled;
        UpdateAutoStartUi();
        RefreshBindingUi();

        _reader.StatusChanged += text => Dispatcher.BeginInvoke(() => DeviceStatus.Text = text);
        _reader.PenChanged += OnPen;
        _rawButtons.SideButtonPressed += OnSideButton;
        // Fed straight from the HID thread; the host marshals onto its own
        // dispatcher, so the main UI thread is not involved in the menu at all.
        _rawButtons.PenTapped += point => _radialMenu.Tap(point);
        _rawButtons.PenMoved += point => _radialMenu.Hover(point);
        _rawButtons.PenDataChanged += (x, y, pressure, maximum) =>
            UpdateLiveStatus(x, y, pressure, maximum, null);
        _rawButtons.StatusChanged += text => Dispatcher.BeginInvoke(() => DeviceStatus.Text = text);
        _reader.Start();
        _rawButtons.Start();
        ConfigureActivePen();

        _trayIcon = System.Drawing.Icon.ExtractAssociatedIcon(Environment.ProcessPath!)
            ?? System.Drawing.SystemIcons.Application;
        _tray = new System.Windows.Forms.NotifyIcon
        {
            Icon = _trayIcon,
            Text = "Sky Feather",
            Visible = true
        };
        _tray.DoubleClick += (_, _) => Dispatcher.BeginInvoke(ShowSettings);
        var menu = new System.Windows.Forms.ContextMenuStrip();
        menu.Items.Add("Settings", null, (_, _) => Dispatcher.BeginInvoke(ShowSettings));
        menu.Items.Add("Exit", null, (_, _) => Dispatcher.BeginInvoke(CloseApplication));
        _tray.ContextMenuStrip = menu;

        UpdateSyncStatus();
        ApplyCapabilities();
        RefreshPenList();
        // Debounced re-scan when devices are plugged/unplugged.
        _rescanTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(800) };
        _rescanTimer.Tick += (_, _) => { _rescanTimer!.Stop(); RefreshPenList(); ApplyCapabilities(); ConfigureActivePen(); };
        Loaded += OnLoaded;
        _settingsReady = true;
    }

    // The vendor pen stream (COL06) is only used for the optional pressure
    // transform and to dismiss the menu when the pen leaves range. Position,
    // taps and side buttons all come from the universal RawButtonReader.
    private void OnPen(PenSample sample)
    {
        if (_penInRange && !sample.InRange) _radialMenu.Close();
        _penInRange = sample.InRange;

        if (!_config.InjectionEnabled) return;
        try
        {
            _synthetic ??= new SyntheticPen();
            _synthetic.Inject(sample, _config.TransformPressure(sample.Pressure));
        }
        catch (Exception ex)
        {
            if ((DateTime.UtcNow - _lastInjectionError).TotalSeconds < 5) return;
            _lastInjectionError = DateTime.UtcNow;
            Log.Write("INJECTION", "Synthetic pen injection failed", ex);
            Dispatcher.BeginInvoke(() => DeviceStatus.Text = "Injection: " + ex.Message);
        }
    }

    private void UpdateLiveStatus(int x, int y, int pressure, int maximum, string? suffix)
    {
        if ((DateTime.UtcNow - _lastUi).TotalMilliseconds <= 80) return;
        _lastUi = DateTime.UtcNow;
        var pressureText = maximum > 0 ? $"{pressure}/{maximum}" : pressure.ToString();
        Dispatcher.BeginInvoke(() =>
            LiveStatus.Text = $"X {x}  Y {y}  {Localization.T("PressureLive")} {pressureText}{suffix}");
    }

    private void OnSideButton(int hardwareButton, System.Drawing.Point penPoint)
    {
        var now = DateTime.UtcNow;
        if ((now - _lastButtonFire[hardwareButton]).TotalMilliseconds < 300) return;
        _lastButtonFire[hardwareButton] = now;
        Log.Write("BUTTON", $"Side button {hardwareButton} pressed at {penPoint.X},{penPoint.Y}");
        var binding = hardwareButton == 0 ? _config.LowerButton : _config.UpperButton;
        if (binding.Kind == ActionKind.RadialMenu) _radialMenu.Show(penPoint);
        else _ = Task.Run(() => ActionExecutor.Execute(binding.Kind, binding.Value));
    }

    // Paint the native title bar dark to match the window (WPF does not style the
    // caption itself). DWMWA_USE_IMMERSIVE_DARK_MODE = 20 on Windows 10 20H1+/11.
    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        var hwnd = new WindowInteropHelper(this).Handle;
        int on = 1;
        DwmSetWindowAttribute(hwnd, 20, ref on, sizeof(int));
        HwndSource.FromHwnd(hwnd)?.AddHook(DeviceChangeHook);
    }

    private const int WmDeviceChange = 0x0219;

    private IntPtr DeviceChangeHook(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (msg == WmDeviceChange && _rescanTimer is not null)
        {
            // Coalesce the burst of messages a single plug/unplug produces.
            _rescanTimer.Stop();
            _rescanTimer.Start();
        }
        return IntPtr.Zero;
    }

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

    private void ShowSettings() { Show(); WindowState = WindowState.Normal; Activate(); }
    private void PressurePreset_OnValueChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        if (PressureValue != null) PressureValue.Text = ((int)e.NewValue).ToString();
        DrawPressureCurve((int)e.NewValue);
        MarkDirty();
    }

    // The Save button is only active once a saveable setting has changed since
    // the last save (or since the window opened).
    private void MarkDirty()
    {
        if (_settingsReady) SaveButton.IsEnabled = true;
    }

    private void DrawPressureCurve(int preset)
    {
        if (PressureCurveSurface is null) return;
        const double left = 28, top = 8, right = 158, bottom = 68;
        PressureCurveSurface.Children.Clear();
        var axisBrush = new SolidColorBrush(Color.FromRgb(0x66, 0x66, 0x66));
        var linearBrush = new SolidColorBrush(Color.FromRgb(0x88, 0x88, 0x88));
        var selectedBrush = new SolidColorBrush(Color.FromRgb(0x3B, 0x96, 0xFF));
        PressureCurveSurface.Children.Add(new Line
        {
            X1 = left, Y1 = top, X2 = left, Y2 = bottom,
            Stroke = axisBrush, StrokeThickness = 1
        });
        PressureCurveSurface.Children.Add(new Line
        {
            X1 = left, Y1 = bottom, X2 = right, Y2 = bottom,
            Stroke = axisBrush, StrokeThickness = 1
        });
        PressureCurveSurface.Children.Add(new Line
        {
            X1 = left, Y1 = bottom, X2 = right, Y2 = top,
            Stroke = linearBrush,
            StrokeThickness = 1
        });
        var gamma = preset switch
        {
            0 => 2.20, 1 => 1.60, 2 => 1.25,
            4 => 0.80, 5 => 0.64, 6 => 0.50,
            _ => 1.0
        };
        var curve = new Polyline
        {
            Stroke = selectedBrush,
            StrokeThickness = 2
        };
        for (var i = 0; i <= 64; i++)
        {
            var input = i / 64d;
            var output = Math.Pow(input, gamma);
            curve.Points.Add(new System.Windows.Point(
                left + input * (right - left),
                bottom - output * (bottom - top)));
        }
        PressureCurveSurface.Children.Add(curve);
        AddPressureLabel(Localization.T("GraphWidth"), 0, 0, axisBrush);
        AddPressureLabel(Localization.T("GraphPressure"), 72, 70, axisBrush);
        AddPressureLabel(Localization.T("GraphLinear"), 166, 14, linearBrush);
        AddPressureLabel(Localization.T("GraphSelected"), 166, 39, selectedBrush);
    }

    private void AddPressureLabel(string text, double x, double y, Brush brush)
    {
        var label = new TextBlock { Text = text, FontSize = 10, Foreground = brush };
        Canvas.SetLeft(label, x);
        Canvas.SetTop(label, y);
        PressureCurveSurface.Children.Add(label);
    }
    private void Hide_OnClick(object sender, RoutedEventArgs e) => Hide();

    private void Language_OnClick(object sender, RoutedEventArgs e)
    {
        if (sender is not MenuItem { Tag: string language }) return;
        _config.Language = language;
        Localization.SetLanguage(language);
        _config.Save();
        ApplyLocalization();
        RefreshBindingUi();
        RefreshPenList();
        UpdateSyncStatus();
        DrawPressureCurve((int)PressurePreset.Value);
    }

    private void LanguageButton_OnClick(object sender, RoutedEventArgs e)
    {
        if (LanguageButton.ContextMenu is null) return;
        LanguageButton.ContextMenu.PlacementTarget = LanguageButton;
        LanguageButton.ContextMenu.IsOpen = true;
    }

    private void PenDatabaseButton_OnClick(object sender, RoutedEventArgs e)
    {
        if (PenDatabaseMenuItem.ContextMenu is null) return;
        PenDatabaseMenuItem.ContextMenu.PlacementTarget = PenDatabaseMenuItem;
        PenDatabaseMenuItem.ContextMenu.IsOpen = true;
    }

    private CustomPopupPlacement[] PlaceDatabaseMenu(Size popupSize, Size targetSize, Point offset) =>
        PlaceMenuInsideWindow(PenDatabaseMenuItem, popupSize, targetSize, alignRight: false);

    private CustomPopupPlacement[] PlaceLanguageMenu(Size popupSize, Size targetSize, Point offset) =>
        PlaceMenuInsideWindow(LanguageButton, popupSize, targetSize, alignRight: true);

    private CustomPopupPlacement[] PlaceMenuInsideWindow(FrameworkElement target, Size popupSize, Size targetSize, bool alignRight)
    {
        var targetInWindow = target.TranslatePoint(new Point(0, 0), this);
        var wantedX = targetInWindow.X + (alignRight ? targetSize.Width - popupSize.Width : 0);
        var maximumX = Math.Max(0, ActualWidth - popupSize.Width);
        var clampedX = Math.Clamp(wantedX, 0, maximumX);
        return [new CustomPopupPlacement(new Point(clampedX - targetInWindow.X, targetSize.Height), PopupPrimaryAxis.Horizontal)];
    }

    private void ApplyLocalization()
    {
        PenDatabaseMenuItem.Content = Localization.T("PenDatabase");
        SyncMenuItem.Header = Localization.T("Sync");
        SubtitleText.Text = Localization.T("Subtitle");
        StatusGroup.Header = Localization.T("Status");
        DetectedPensGroup.Header = Localization.T("DetectedPens");
        RefreshPensButton.Content = Localization.T("Refresh");
        PressureGroup.Header = Localization.T("Pressure");
        PressureDescription.Text = Localization.T("PressureDescription");
        SideButtonsGroup.Header = Localization.T("SideButtons");
        StartupGroup.Header = Localization.T("Startup");
        RadialEditorGroup.Header = Localization.T("RadialEditor");
        UpdatePressureModeUi();
        UpdateAutoStartUi();
        SaveButton.Content = Localization.T("Save");
        HideButton.Content = Localization.T("Minimize");
    }

    private void PressureModeToggle_OnChanged(object sender, RoutedEventArgs e)
    {
        UpdatePressureModeUi();
        MarkDirty();
    }

    private void UpdatePressureModeUi()
    {
        if (PressureEditorPanel is null) return;
        var custom = PressureModeToggle.IsChecked == true;
        PressureEditorPanel.IsEnabled = custom;
        PressureEditorPanel.Opacity = custom ? 1.0 : 0.35;
        if (PressureModeText is not null)
        {
            PressureModeText.Text = Localization.T(custom ? "Custom" : "Default");
            PressureModeText.Foreground = new SolidColorBrush(custom
                ? Color.FromRgb(0x00, 0xB7, 0xFF)
                : Color.FromRgb(0x88, 0x88, 0x88));
        }
    }

    private void AutoStartToggle_OnChanged(object sender, RoutedEventArgs e)
    {
        UpdateAutoStartUi();
        if (!_settingsReady || _changingAutoStart) return;

        try
        {
            var enabled = AutoStartToggle.IsChecked == true;
            AutoStartManager.SetEnabled(enabled);
            _config.AutoStartEnabled = enabled;
            _config.Save();
            DeviceStatus.Text = Localization.T(enabled ? "AutoStartEnabled" : "AutoStartDisabled");
        }
        catch (Exception ex)
        {
            Log.Write("AUTOSTART", "Failed to change autostart", ex);
            _changingAutoStart = true;
            AutoStartToggle.IsChecked = AutoStartManager.IsEnabled();
            _changingAutoStart = false;
            UpdateAutoStartUi();
            DeviceStatus.Text = "Autostart: " + ex.Message;
        }
    }

    private void UpdateAutoStartUi()
    {
        if (AutoStartText is null) return;
        var enabled = AutoStartToggle.IsChecked == true;
        AutoStartText.Text = Localization.T(enabled ? "EnabledState" : "DisabledState");
        AutoStartText.Foreground = new SolidColorBrush(enabled
            ? Color.FromRgb(0x00, 0xB7, 0xFF)
            : Color.FromRgb(0x88, 0x88, 0x88));
    }

    protected override void OnClosing(CancelEventArgs e) { e.Cancel = true; Hide(); }
    private void CloseApplication()
    {
        _rawButtons.Dispose(); _reader.Dispose(); _radialMenu.Dispose(); _synthetic?.Dispose(); _tray.Visible = false; _tray.Dispose();
        System.Windows.Application.Current.Shutdown();
    }
}
