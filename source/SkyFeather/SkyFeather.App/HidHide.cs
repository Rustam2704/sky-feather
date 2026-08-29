using System.Diagnostics;
using System.Net.Http;
using System.Text.Json;

namespace SkyFeather;

/// <summary>
/// Thin, best-effort wrapper over the Nefarius HidHide filter driver and its CLI.
/// HidHide is the only way to hide a physical HID device from applications, which
/// the pressure transform needs: with the native pen hidden, the app's injected
/// (transformed) pen is the only pointer, so there is never a duplicate input.
///
/// Nothing here throws to the caller — every failure is logged and reported as a
/// false/absent result, so the app always degrades to plain Default (no transform,
/// native pen untouched) rather than breaking.
/// </summary>
internal static class HidHide
{
    private static readonly string CliPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
        "Nefarius Software Solutions", "HidHide", "x64", "HidHideCLI.exe");

    /// <summary>Live check (never cached) so removing the driver is noticed at once.</summary>
    public static bool IsInstalled => File.Exists(CliPath);

    private static bool Run(string arguments)
    {
        try
        {
            using var process = Process.Start(new ProcessStartInfo(CliPath, arguments)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true
            });
            if (process is null) return false;
            process.WaitForExit(5000);
            return process.HasExited && process.ExitCode == 0;
        }
        catch (Exception ex)
        {
            Log.Write("HIDHIDE", $"CLI '{arguments}' failed", ex);
            return false;
        }
    }

    /// <summary>
    /// Whitelist this app (so it keeps reading the pen), add the device to the hide
    /// list, then turn cloaking on so only our injected pen reaches applications.
    /// A null/empty device path skips the hide step, relying on a device hidden in
    /// a previous session (the hide list is persistent). Returns true if cloaking
    /// is on. Engaging is what removes the "two pens" duplication.
    /// </summary>
    public static bool Engage(string? deviceInstancePath)
    {
        if (!IsInstalled) return false;
        var executable = Environment.ProcessPath;
        if (executable is not null) Run($"--app-reg \"{executable}\"");
        if (!string.IsNullOrWhiteSpace(deviceInstancePath)) Run($"--dev-hide \"{deviceInstancePath}\"");
        else Log.Write("HIDHIDE", "Engaging cloak without a device path (relying on the persistent hide list)");
        return Run("--cloak-on");
    }

    /// <summary>Turn cloaking off so the native pen is visible to applications again.</summary>
    public static void Disengage()
    {
        if (IsInstalled) Run("--cloak-off");
    }

    /// <summary>
    /// Convert a raw-input / interface device path
    /// (<c>\\?\HID#WACF2200&amp;Col05#5&amp;..#{guid}</c>) into the device instance path
    /// HidHide expects (<c>HID\WACF2200&amp;Col05\5&amp;..</c>).
    /// </summary>
    public static string? ToInstancePath(string? deviceName)
    {
        if (string.IsNullOrWhiteSpace(deviceName)) return null;
        var value = deviceName;
        if (value.StartsWith(@"\\?\")) value = value[4..];
        var brace = value.IndexOf('{');
        if (brace > 0) value = value[..brace].TrimEnd('#', '\\');
        return value.Replace('#', '\\');
    }

    /// <summary>
    /// Download the latest official HidHide MSI from the Nefarius GitHub release and
    /// launch it. The installer self-elevates (UAC) because it registers a driver;
    /// a reboot may be required before HidHide becomes usable. Returns true if the
    /// CLI is present after the installer exits.
    /// </summary>
    public static async Task<bool> DownloadAndInstallAsync(IProgress<string>? progress, CancellationToken token)
    {
        try
        {
            progress?.Report(Localization.T("HidHideDownloading"));
            using var http = new HttpClient { Timeout = TimeSpan.FromMinutes(5) };
            http.DefaultRequestHeaders.UserAgent.ParseAdd("SkyFeather/1.0");

            var releaseJson = await http.GetStringAsync(
                "https://api.github.com/repos/nefarius/HidHide/releases/latest", token).ConfigureAwait(false);
            using var document = JsonDocument.Parse(releaseJson);

            string? url = null;
            foreach (var asset in document.RootElement.GetProperty("assets").EnumerateArray())
            {
                var name = asset.GetProperty("name").GetString() ?? "";
                if (name.EndsWith(".msi", StringComparison.OrdinalIgnoreCase))
                {
                    url = asset.GetProperty("browser_download_url").GetString();
                    break;
                }
            }
            if (url is null)
            {
                Log.Write("HIDHIDE", "No .msi asset found in the latest release");
                return false;
            }

            var msiPath = Path.Combine(Path.GetTempPath(), "HidHide-latest.msi");
            await using (var download = await http.GetStreamAsync(url, token).ConfigureAwait(false))
            await using (var file = File.Create(msiPath))
                await download.CopyToAsync(file, token).ConfigureAwait(false);

            progress?.Report(Localization.T("HidHideInstalling"));
            // msiexec self-elevates (UAC) for a per-machine driver package.
            using var installer = Process.Start(new ProcessStartInfo("msiexec", $"/i \"{msiPath}\" /qb /norestart")
            {
                UseShellExecute = true
            });
            if (installer is null) return false;
            await installer.WaitForExitAsync(token).ConfigureAwait(false);
            return IsInstalled;
        }
        catch (Exception ex)
        {
            Log.Write("HIDHIDE", "Download/install failed", ex);
            return false;
        }
    }
}
