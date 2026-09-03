using System;
using System.Threading.Tasks;
using Velopack;
using Velopack.Sources;

namespace SkyFeather;

/// <summary>How an update check ended, so the UI can say exactly what happened
/// instead of failing silently.</summary>
internal enum UpdateState { NotInstalled, UpToDate, Available, Failed }

internal sealed record UpdateCheck(UpdateState State, string? Version = null,
    UpdateInfo? Info = null, string? Error = null);

/// <summary>
/// Update checking and installation, delegated to Velopack (see
/// <c>docs/updates.md</c> for the architecture and the compatibility rules a
/// release must obey).
///
/// Velopack installs each build into its own versioned folder and flips a
/// "current" pointer, so applying an update never overwrites the running files
/// and a failed build is rolled back to the previous one automatically. This
/// class only decides *when* that happens; it deliberately owns no file logic of
/// its own.
/// </summary>
internal static class UpdateService
{
    /// <summary>Passed to the newly installed build when the updater restarts us,
    /// so it knows the previous instance may still be releasing its single-instance
    /// mutex and should wait rather than exit immediately.</summary>
    public const string PostUpdateArgument = "--post-update";

    private const string RepositoryUrl = "https://github.com/Rustam2704/sky-feather";

    /// <summary>
    /// Velopack's startup bookkeeping. Must run before any window exists: on the
    /// first launch after an install or update it may handle the event and exit
    /// the process outright.
    /// </summary>
    public static void RunStartupHooks()
    {
        try
        {
            VelopackApp.Build().Run();
        }
        catch (Exception ex)
        {
            // Never let update plumbing stop the app from starting.
            Log.Write("UPDATE", "Velopack startup hooks failed", ex);
        }
    }

    public static string CurrentVersion =>
        typeof(UpdateService).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";

    private static UpdateManager CreateManager() =>
        new(new GithubSource(RepositoryUrl, accessToken: null, prerelease: false));

    public static async Task<UpdateCheck> CheckAsync()
    {
        try
        {
            var manager = CreateManager();
            // Running from a plain build/publish folder rather than an install:
            // there is no "current" pointer to flip, so updating is not possible.
            if (!manager.IsInstalled) return new UpdateCheck(UpdateState.NotInstalled);

            var info = await manager.CheckForUpdatesAsync().ConfigureAwait(false);
            return info is null
                ? new UpdateCheck(UpdateState.UpToDate)
                : new UpdateCheck(UpdateState.Available, info.TargetFullRelease.Version.ToString(), info);
        }
        catch (Exception ex)
        {
            Log.Write("UPDATE", "Update check failed", ex);
            return new UpdateCheck(UpdateState.Failed, Error: ex.Message);
        }
    }

    /// <summary>
    /// Downloads the update and hands control to the updater, which restarts the
    /// app. <paramref name="beforeRestart"/> runs once the download succeeded and
    /// the process is about to be replaced — use it to release the tray icon and
    /// the input hooks, because nothing after that is guaranteed to run.
    /// Returns an error message, or null when the restart was handed over.
    /// </summary>
    public static async Task<string?> DownloadAndRestartAsync(
        UpdateInfo info, Action<int> progress, Action beforeRestart)
    {
        try
        {
            var manager = CreateManager();
            await manager.DownloadUpdatesAsync(info, progress).ConfigureAwait(false);
            beforeRestart();
            manager.ApplyUpdatesAndRestart(info.TargetFullRelease, [PostUpdateArgument]);
            return null;
        }
        catch (Exception ex)
        {
            Log.Write("UPDATE", "Update download or apply failed", ex);
            return ex.Message;
        }
    }
}
