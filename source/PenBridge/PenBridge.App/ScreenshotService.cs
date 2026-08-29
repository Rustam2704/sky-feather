using System.Diagnostics;

namespace SkyFeather;

/// <summary>
/// Starts a screen capture without depending on any third-party tool. Uses the
/// documented <c>ms-screenclip:</c> protocol for the built-in Windows snip, and
/// falls back to the Win+Shift+S shortcut if that is unavailable.
/// </summary>
internal static class ScreenshotService
{
    public static void Capture()
    {
        try
        {
            Process.Start(new ProcessStartInfo("ms-screenclip:") { UseShellExecute = true });
        }
        catch
        {
            ActionExecutor.Execute(ActionKind.Keys, "WIN+SHIFT+S");
        }
    }
}
