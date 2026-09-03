using System;

namespace SkyFeather;

/// <summary>
/// The process entry point. WPF would normally generate one, but Velopack must
/// run before any UI exists: on the first launch after an install or an update
/// it does its own bookkeeping and may exit the process straight away, so
/// nothing heavier may be started before it.
/// </summary>
internal static class Program
{
    [STAThread]
    public static void Main()
    {
        UpdateService.RunStartupHooks();

        var app = new App();
        app.InitializeComponent();
        app.Run();
    }
}
