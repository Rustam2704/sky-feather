using System.Windows;

namespace SkyFeather;

public partial class App : System.Windows.Application
{
    private Mutex? _singleInstance;
    private bool _ownsMutex;

    protected override void OnStartup(StartupEventArgs e)
    {
        _singleInstance = new Mutex(true, @"Local\SkyFeather.SingleInstance", out _ownsMutex);
        if (!_ownsMutex && Array.Exists(e.Args,
                argument => argument.Equals(UpdateService.PostUpdateArgument, StringComparison.OrdinalIgnoreCase)))
        {
            // The updater starts the new build while the previous one is still
            // shutting down. Give it a moment to release the mutex instead of
            // exiting at once, which would leave the user with nothing running.
            _ownsMutex = _singleInstance.WaitOne(TimeSpan.FromSeconds(15));
        }
        if (!_ownsMutex)
        {
            Shutdown();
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

        var window = new MainWindow();
        MainWindow = window;
        if (!Array.Exists(e.Args, argument => argument.Equals(AutoStartManager.AutoStartArgument, StringComparison.OrdinalIgnoreCase))) window.Show();
    }

    protected override void OnExit(ExitEventArgs e)
    {
        Log.Write("APP", "Stopped");
        if (_ownsMutex) _singleInstance?.ReleaseMutex();
        _singleInstance?.Dispose();
        base.OnExit(e);
    }
}
