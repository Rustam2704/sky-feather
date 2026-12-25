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
    private readonly RawButtonReader _rawButtons;
    private readonly System.Windows.Forms.NotifyIcon _tray;
    private readonly System.Drawing.Icon _trayIcon;
    private readonly System.Windows.Forms.ToolStripItem _traySettings;
    private readonly System.Windows.Forms.ToolStripItem _trayExit;
    // Times are Environment.TickCount64: the clock can be set back.
    private long _lastUi;
    private readonly RadialMenuHost _radialMenu;
    // Debounces each side button: the time (PenTime) of the last press that counted, null before the first.
    private readonly int?[] _lastButtonFire = [null, null];
    private OtdProfileIndex _otdIndex = OtdProfileIndex.Load();
    private readonly OtdSyncService _otdSync = new();
    private bool _syncing;
    private DispatcherTimer? _rescanTimer;
    private bool _settingsReady;

    public MainWindow()
    {
        InitializeComponent();
        Localization.SetLanguage(_config.Language);
        ApplyLocalization();
        DeviceStatus.Text = Localization.T("Searching");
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
            // Only the installed copy does this at its start: a build or portable folder
            // that is started once must not take the entry over.
            try { if (UpdateService.IsInstalledCopy) AutoStartManager.FollowThisCopy(); }
            catch (Exception ex) { Log.Write("AUTOSTART", "Failed to update the entry at start", ex); }
            _config.AutoStartEnabled = AutoStartManager.IsEnabled();
        }
        // Asked before the save below: a save that succeeds keeps the old file and forgets
        // the name, and the person would not be told where their settings went.
        var settingsNotice = Config.KeepAs is not { } kept ? null
            : Config.ReadError is { } readError ? string.Format(Localization.T("SettingsUnread"), kept, readError.Message)
            : string.Format(Localization.T(_config.IsRingReplaced ? "SettingsRing" : "SettingsBad"), kept);
        // A start that decided nothing must not write: the file may hold more than this
        // version understands, or may not have been readable.
        if (_config.IsFreshInstall || _config.IsMigrated)
        {
            try
            {
                _config.Save();
            }
            catch (Exception ex)
            {
                Log.Write("CONFIG", "Initial settings save failed", ex);
            }
        }
        PressurePreset.Value = _config.PressurePreset;
        // A stored 0 raises no ValueChanged, the slider already stands there: without this
        // the markup's "3" stays and the graph is empty.
        ShowPressurePreset((int)PressurePreset.Value);
        PressureModeToggle.IsChecked = false;
        UpdatePressureModeUi();
        AutoStartToggle.IsChecked = _config.AutoStartEnabled;
        UpdateAutoStartUi();
        RefreshBindingUi();
        VersionText.Text = $"v{UpdateService.CurrentVersion}";

        _rawButtons.SideButtonPressed += OnSideButton;
        // Raised on this thread by the raw-input hook; the host marshals onto its own
        // dispatcher, so the menu itself does not run on the main UI thread.
        _rawButtons.PenLeftRange += _ => _radialMenu.Close();
        _rawButtons.PenContact += (down, point, time) => _radialMenu.Contact(down, point, time);
        _rawButtons.ContactLost += () => _radialMenu.ContactLost();
        _rawButtons.PenMoved += point => _radialMenu.Hover(point);
        _rawButtons.PenDataChanged += data =>
            UpdateLiveStatus(data.X, data.Y, data.Pressure, data.MaxPressure);
        _rawButtons.StatusChanged += text => Dispatcher.BeginInvoke(() => DeviceStatus.Text = text);
        // Raised on the menu's own thread.
        _radialMenu.BuildFailed += error => Dispatcher.BeginInvoke(() => DeviceStatus.Text = Localization.T("MenuFailed") + error.Message);
        _rawButtons.Start();
        // A refused profile of the person's own is said here: they would not look for it in the log.
        var notices = KnownPenProfiles.Refused.Where(refusal => refusal.PersonsOwn)
            .Select(refusal => string.Format(Localization.T("ProfileRefused"),
                System.IO.Path.GetFileName(refusal.File), refusal.Reason))
            .ToList();
        if (settingsNotice is not null) notices.Insert(0, settingsNotice);
        // Queued behind the status that Start has just queued, so that this one stays.
        if (notices.Count > 0)
            Dispatcher.BeginInvoke(() => DeviceStatus.Text = string.Join("; ", notices));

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
        _traySettings = menu.Items.Add(Localization.T("TraySettings"), null, (_, _) => Dispatcher.BeginInvoke(ShowSettings));
        _trayExit = menu.Items.Add(Localization.T("TrayExit"), null, (_, _) => Dispatcher.BeginInvoke(CloseApplication));
        _tray.ContextMenuStrip = menu;

        UpdateSyncStatus();
        RescanAll();
        // Debounced re-scan when devices are plugged/unplugged.
        _rescanTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(800) };
        _rescanTimer.Tick += (_, _) => { _rescanTimer!.Stop(); RescanAll(); };
        Loaded += OnLoaded;
        _settingsReady = true;
    }

    private void UpdateLiveStatus(int x, int y, int pressure, int maximum)
    {
        if (Environment.TickCount64 - _lastUi <= 80) return;
        _lastUi = Environment.TickCount64;
        var pressureText = maximum > 0 ? $"{pressure}/{maximum}" : pressure.ToString();
        Dispatcher.BeginInvoke(() =>
            LiveStatus.Text = $"X {x}  Y {y}  {Localization.T("PressureLive")} {pressureText}");
    }

    private void OnSideButton(int hardwareButton, System.Drawing.Point penPoint, int time)
    {
        if (hardwareButton < 0 || hardwareButton >= _lastButtonFire.Length) return;
        if (OwnedWindows.OfType<BindingEditorWindow>().Any(editor => editor.TakesKeys))
        {
            Log.Write("BUTTON", $"Side button {hardwareButton} ignored: the binding editor is capturing a shortcut");
            return;
        }
        // By the time of the presses, not of their handling: after a stall of this thread two real clicks are
        // handled right after each other.
        var last = _lastButtonFire[hardwareButton];
        if (PenTime.IsBounce(last, time))
        {
            Log.Write("BUTTON",
                $"Side button {hardwareButton} ignored as a bounce: pressed at {time} ms, the press before at {last} ms");
            return;
        }
        _lastButtonFire[hardwareButton] = time;
        Log.Write("BUTTON", $"Side button {hardwareButton} pressed at {penPoint.X},{penPoint.Y}");
        var binding = hardwareButton == 0 ? _config.LowerButton : _config.UpperButton;
        if (binding.Kind == ActionKind.RadialMenu) _radialMenu.Show(penPoint);
        else _ = Task.Run(() => ActionExecutor.Execute(binding.Kind, binding.Value));
    }

    // The window is borderless (WindowStyle=None), so there is no native caption
    // to theme. This installs the message hook that handles edge-resize hit
    // testing and device / display-change notifications.
    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        var hwnd = new WindowInteropHelper(this).Handle;
        HwndSource.FromHwnd(hwnd)?.AddHook(DeviceChangeHook);
        // WM_POINTERDEVICECHANGE is sent only to a window registered for it.
        if (!RegisterPointerDeviceNotifications(hwnd, false))
            Log.Write("PEN-MAP", $"RegisterPointerDeviceNotifications failed: {Marshal.GetLastWin32Error()}");
    }

    private const int WmDeviceChange = 0x0219;
    private const int WmDisplayChange = 0x007E;
    private const int WmPointerDeviceChange = 0x0238;
    private const int WmNcHitTest = 0x0084;
    private const int HtLeft = 10, HtRight = 11, HtTop = 12, HtTopLeft = 13,
        HtTopRight = 14, HtBottom = 15, HtBottomLeft = 16, HtBottomRight = 17;

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterPointerDeviceNotifications(IntPtr window, bool notifyRange);

    private IntPtr DeviceChangeHook(IntPtr hwnd, int msg, IntPtr wParam, IntPtr lParam, ref bool handled)
    {
        if (msg == WmNcHitTest && WindowState == WindowState.Normal)
        {
            var packed = lParam.ToInt64();
            var screenPoint = new Point((short)(packed & 0xFFFF), (short)((packed >> 16) & 0xFFFF));
            var point = PointFromScreen(screenPoint);
            const double edge = 7;
            var left = point.X >= 0 && point.X < edge;
            var right = point.X <= ActualWidth && point.X > ActualWidth - edge;
            var top = point.Y >= 0 && point.Y < edge;
            var bottom = point.Y <= ActualHeight && point.Y > ActualHeight - edge;
            var hit = top && left ? HtTopLeft
                : top && right ? HtTopRight
                : bottom && left ? HtBottomLeft
                : bottom && right ? HtBottomRight
                : left ? HtLeft
                : right ? HtRight
                : top ? HtTop
                : bottom ? HtBottom
                : 0;
            if (hit != 0)
            {
                handled = true;
                return new IntPtr(hit);
            }
        }
        if (msg == WmDeviceChange && _rescanTimer is not null)
        {
            // Coalesce the burst of messages a single plug/unplug produces.
            _rescanTimer.Stop();
            _rescanTimer.Start();
        }
        // Rotation, resolution and monitor changes move where the pen maps on
        // screen; drop the cached mapping so it is re-read from Windows.
        if (msg is WmDisplayChange or WmPointerDeviceChange) PenScreenMapper.Invalidate();
        return IntPtr.Zero;
    }


    internal void ShowSettings()
    {
        ReadAutoStart();
        Show();
        WindowState = WindowState.Normal;
        Activate();
    }

    // The window is borderless (transparent), so the top bar acts as the title bar.
    private void TopBar_OnMouseDown(object sender, MouseButtonEventArgs e)
    {
        if (e.ChangedButton == MouseButton.Left) DragMove();
    }

    private void MinimizeWindow_OnClick(object sender, RoutedEventArgs e) => WindowState = WindowState.Minimized;

    private void MaximizeWindow_OnClick(object sender, RoutedEventArgs e) =>
        WindowState = WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized;

    private void CloseWindow_OnClick(object sender, RoutedEventArgs e) => Close();

    private void Window_OnStateChanged(object? sender, EventArgs e)
    {
        UpdateMaximizeButton();
    }

    private void UpdateMaximizeButton()
    {
        if (MaximizeWindowButton is null) return;
        var maximized = WindowState == WindowState.Maximized;
        MaximizeWindowButton.Content = maximized ? "❐" : "□";
        MaximizeWindowButton.ToolTip = Localization.T(maximized ? "Restore" : "Maximize");
    }
    private void PressurePreset_OnValueChanged(object sender, RoutedPropertyChangedEventArgs<double> e)
    {
        ShowPressurePreset((int)e.NewValue);
        MarkDirty();
    }

    private void ShowPressurePreset(int preset)
    {
        if (PressureValue != null) PressureValue.Text = preset.ToString();
        DrawPressureCurve(preset);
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
        var gamma = Config.PressureGamma(preset);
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
        if (!TrySave(config => config.Language = language)) return;
        Localization.SetLanguage(language);
        ApplyLocalization();
        RefreshBindingUi();
        RefreshPenList(new PenProfileResolver(_otdIndex));
        UpdateSyncStatus();
        DrawPressureCurve((int)PressurePreset.Value);
        // The last message was written in the old language. Only the language was written
        // here: "saved" is not said while another change still waits for the Save button.
        DeviceStatus.Text = SaveButton.IsEnabled ? string.Empty : Localization.T("SettingsSaved") + Config.ConfigPath;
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
        StatusGroup.Header = Localization.T("Status");
        DetectedPensGroup.Header = Localization.T("DetectedPens");
        RefreshPensButton.Content = Localization.T("Refresh");
        PressureGroup.Header = Localization.T("Pressure");
        PressureDescription.Text = Localization.T("PressureDescription");
        SideButtonsGroup.Header = Localization.T("SideButtons");
        StartupGroup.Header = Localization.T("Startup");
        RadialEditorGroup.Header = Localization.T("RadialEditor");
        // Until a pen is seen; one in range writes the line anew with its next report.
        LiveStatus.Text = $"X —  Y —  {Localization.T("PressureLive")} —";
        UpdatePressureModeUi();
        UpdateAutoStartUi();
        SaveButton.Content = Localization.T("Save");
        HideButton.Content = Localization.T("Minimize");
        UpdatesButton.Content = Localization.T("CheckUpdates");
        MinimizeWindowButton.ToolTip = Localization.T("Minimize");
        UpdateMaximizeButton();
        CloseWindowButton.ToolTip = Localization.T("Close");
        LanguageButton.ToolTip = Localization.T("Language");
        // The first call comes from the constructor, before the tray menu is made.
        if (_traySettings is not null) _traySettings.Text = Localization.T("TraySettings");
        if (_trayExit is not null) _trayExit.Text = Localization.T("TrayExit");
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

    // Toggling only marks a pending change; the system autostart entry is written
    // in Save_OnClick, so nothing changes on the machine until the user saves.
    private void AutoStartToggle_OnChanged(object sender, RoutedEventArgs e)
    {
        UpdateAutoStartUi();
        MarkDirty();
    }

    // Shows the autostart entry as it is now: Task Manager can switch it too. Not while
    // the toggle holds a change that is not saved yet; returns whether it does.
    private bool ReadAutoStart()
    {
        if ((AutoStartToggle.IsChecked == true) != _config.AutoStartEnabled) return true;
        _config.AutoStartEnabled = AutoStartManager.IsEnabled();
        ShowAutoStart(_config.AutoStartEnabled);
        return false;
    }

    // Sets the toggle without marking a change of the person's.
    private void ShowAutoStart(bool enabled)
    {
        var ready = _settingsReady;
        _settingsReady = false;
        AutoStartToggle.IsChecked = enabled;
        _settingsReady = ready;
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
    /// <summary>Gives up the tray icon, the input hooks and the menu thread.
    /// Shared by the normal exit and by the update restart, which replaces this
    /// process and must not leave a ghost tray icon or a live hook behind.</summary>
    private void ReleaseResources()
    {
        _rawButtons.Dispose(); _radialMenu.Dispose(); _tray.Visible = false; _tray.Dispose();
    }

    private void CloseApplication()
    {
        ReleaseResources();
        System.Windows.Application.Current.Shutdown();
    }
}
