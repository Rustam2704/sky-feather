using System.Runtime.InteropServices;
using System.Windows;

namespace SkyFeather;

public partial class App : System.Windows.Application
{
    private Mutex? _singleInstance;
    private bool _ownsMutex;
    // Set by a second launch: the running copy shows its settings window.
    private const string ShowSettingsEvent = @"Local\SkyFeather.ShowSettings";
    private EventWaitHandle? _showSettings;
    private RegisteredWaitHandle? _showSettingsWait;

    protected override void OnStartup(StartupEventArgs e)
    {
        _singleInstance = new Mutex(true, @"Local\SkyFeather.SingleInstance", out _ownsMutex);
        if (!_ownsMutex && Array.Exists(e.Args,
                argument => argument.Equals(UpdateService.PostUpdateArgument, StringComparison.OrdinalIgnoreCase)))
        {
            // The updater starts the new build while the previous one is still
            // shutting down. Give it a moment to release the mutex instead of
            // exiting at once, which would leave the user with nothing running.
            try
            {
                _ownsMutex = _singleInstance.WaitOne(TimeSpan.FromSeconds(15));
            }
            // The previous copy died while this one waited: the mutex is now this thread's.
            catch (AbandonedMutexException) { _ownsMutex = true; }
        }
        var autoStarted = Array.Exists(e.Args,
            argument => argument.Equals(AutoStartManager.AutoStartArgument, StringComparison.OrdinalIgnoreCase));
        if (!_ownsMutex)
        {
            if (!autoStarted && EventWaitHandle.TryOpenExisting(ShowSettingsEvent, out var running))
            {
                // This process was just started by the person, so it may give the right
                // to come to the front to the copy that is running.
                AllowSetForegroundWindow(-1);
                running.Set();
                running.Dispose();
            }
            Shutdown();
            return;
        }
        // Without its folder the program would take this for a first run. It must not run at all.
        // No log line: the log lives in that folder.
        if (!AppPaths.IsAvailable)
        {
            MessageBox.Show(Localization.T("StartFailed") + Localization.T("NoSettingsFolder"),
                "Sky Feather", MessageBoxButton.OK, MessageBoxImage.Error);
            Shutdown(1);
            return;
        }
        // The previous copy is gone now, so nobody writes to the old folder any more.
        AppPaths.AdoptOldData();
        base.OnStartup(e);
        DispatcherUnhandledException += (_, args) =>
        {
            Log.Write("UI", "Unhandled dispatcher exception; UI loop kept alive", args.Exception);
            args.Handled = true;
        };
        AppDomain.CurrentDomain.UnhandledException += (_, args) =>
            Log.Write("PROCESS", "Unhandled process exception", args.ExceptionObject as Exception);
        TaskScheduler.UnobservedTaskException += (_, args) =>
        {
            Log.Write("TASK", "Unobserved task exception", args.Exception);
            args.SetObserved();
        };
        Log.Write("APP", "Started");

        MainWindow window;
        try
        {
            window = new MainWindow();
        }
        catch (Exception ex)
        {
            // Without its window the process has no tray icon and reads no pen: it must
            // not stay, and keep the next start out, as if it were running.
            Log.Write("APP", "Start failed", ex);
            MessageBox.Show(Localization.T("StartFailed") + ex.GetBaseException().Message + "\n\n" + AppPaths.LogDirectory,
                "Sky Feather", MessageBoxButton.OK, MessageBoxImage.Error);
            Shutdown(1);
            return;
        }
        MainWindow = window;
        _showSettings = new EventWaitHandle(false, EventResetMode.AutoReset, ShowSettingsEvent);
        _showSettingsWait = ThreadPool.RegisterWaitForSingleObject(_showSettings,
            (_, _) => Dispatcher.BeginInvoke(window.ShowSettings), null, Timeout.Infinite, executeOnlyOnce: false);
        if (!autoStarted) window.Show();
    }

    [DllImport("user32.dll")] private static extern bool AllowSetForegroundWindow(int processId);

    protected override void OnExit(ExitEventArgs e)
    {
        // A second launch that only handed over must not write into the running copy's log.
        if (_ownsMutex) Log.Write("APP", "Stopped");
        _showSettingsWait?.Unregister(null);
        _showSettings?.Dispose();
        if (_ownsMutex) _singleInstance?.ReleaseMutex();
        _singleInstance?.Dispose();
        base.OnExit(e);
    }
}
