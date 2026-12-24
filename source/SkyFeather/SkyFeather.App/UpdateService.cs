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
/// Velopack replaces the "current" folder after this process has exited, so
/// applying an update never overwrites running files. It does not check whether the
/// new build starts. This class only decides *when* the update happens; it
/// deliberately owns no file logic of its own.
/// </summary>
internal static class UpdateService
{
    /// <summary>Passed to the newly installed build when the updater restarts us,
    /// so it knows the previous instance may still be releasing its single-instance
    /// mutex and should wait rather than exit immediately.</summary>
    public const string PostUpdateArgument = "--post-update";

    private const string RepositoryUrl = "https://github.com/Rustam2704/sky-feather";

    public static string CurrentVersion =>
        typeof(UpdateService).Assembly.GetName().Version?.ToString(3) ?? "0.0.0";

    private static UpdateManager CreateManager() =>
        new(new GithubSource(RepositoryUrl, accessToken: null, prerelease: false));

    /// <summary>Installed by Setup.exe, not a build or portable folder. Can throw.</summary>
    public static bool IsInstalledCopy => CreateManager() is { IsInstalled: true, IsPortable: false };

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
    /// Downloads the update and starts the updater, which waits (up to a minute) for
    /// this process to exit, installs the new build and starts it. Returns null when
    /// the updater is waiting: the caller must then close the application. On an
    /// error message nothing is installed and the application goes on; a package that
    /// is already downloaded waits for the next check.
    /// The download has no time limit, the person ends it: after <paramref name="cancel"/>
    /// is cancelled the method throws OperationCanceledException and starts no updater.
    /// A cancel that comes once the updater is being started has no effect.
    /// </summary>
    public static async Task<string?> DownloadAndStartUpdaterAsync(UpdateInfo info, Action<int> progress,
        CancellationToken cancel)
    {
        try
        {
            var manager = CreateManager();
            await manager.DownloadUpdatesAsync(info, progress, cancel).ConfigureAwait(false);
            // While Velopack applies delta packages locally it does not look at the token, and may
            // finish successfully after a cancel.
            cancel.ThrowIfCancellationRequested();
            manager.WaitExitThenApplyUpdates(info.TargetFullRelease, silent: false, restart: true, [PostUpdateArgument]);
            return null;
        }
        catch (Exception ex) when (!cancel.IsCancellationRequested)
        {
            // Includes an OperationCanceledException of Velopack's own, such as an HTTP timeout.
            Log.Write("UPDATE", "Update download or apply failed", ex);
            return ex.Message;
        }
        catch (Exception ex)
        {
            // Whatever comes after the person's cancel is the cancel: Velopack may wrap it.
            Log.Write("UPDATE", "Update download cancelled");
            throw new OperationCanceledException("Update download cancelled", ex, cancel);
        }
    }
}
