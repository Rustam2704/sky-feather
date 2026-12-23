using System;
using Velopack;

namespace SkyFeather;

/// <summary>
/// The process entry point. WPF would normally generate one, but Velopack's
/// startup hooks must run before any UI exists: on the first launch after an
/// install, update or uninstall they handle that event and may exit the process
/// outright.
/// </summary>
internal static class Program
{
    [STAThread]
    public static void Main()
    {
        // Kept inline as the very first statement on purpose — Velopack's packaging
        // tool verifies this, and anything running earlier would race the hooks.
        // A failure here must never stop the application from starting.
        try { VelopackApp.Build().OnAfterInstallFastCallback(_ => AppPaths.RescueReplacedCopy()).Run(); }
        catch (Exception ex) { Log.Write("UPDATE", "Velopack startup hooks failed", ex); }

        var app = new App();
        app.InitializeComponent();
        app.Run();
    }
}
