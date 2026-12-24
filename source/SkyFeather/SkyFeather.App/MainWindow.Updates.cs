using System.Windows;

namespace SkyFeather;

public partial class MainWindow
{
    private bool _updating;

    // Non-null exactly while an update is being downloaded.
    private CancellationTokenSource? _updateDownload;

    /// <summary>
    /// Checks for a new release and, if the user agrees, downloads and installs
    /// it. The install itself is Velopack's: it begins only after this process has
    /// exited, so a failure before that leaves the running application as it was.
    /// While the download runs the same button cancels it.
    /// </summary>
    private async void CheckUpdates_OnClick(object sender, RoutedEventArgs e)
    {
        if (_updateDownload is { } running)
        {
            // Velopack can take a while to stop; the download's end enables the button again,
            // and that may come inside Cancel, so the button is switched off first.
            UpdatesButton.IsEnabled = false;
            running.Cancel();
            return;
        }
        if (_updating) return;
        _updating = true;
        UpdatesButton.IsEnabled = false;
        try
        {
            DeviceStatus.Text = Localization.T("UpdateChecking");
            var check = await UpdateService.CheckAsync();

            switch (check.State)
            {
                case UpdateState.NotInstalled:
                    DeviceStatus.Text = Localization.T("UpdateNotInstalled");
                    return;
                case UpdateState.Failed:
                    DeviceStatus.Text = Localization.T("UpdateFailed") + check.Error;
                    return;
                case UpdateState.UpToDate:
                    DeviceStatus.Text = Localization.T("UpdateUpToDate") + UpdateService.CurrentVersion;
                    return;
            }

            // The update ends the program, and with it what is being typed into an open editor.
            if (OwnedWindows.OfType<BindingEditorWindow>().FirstOrDefault() is { } editor)
            {
                MessageBox.Show(editor, string.Format(Localization.T("UpdateCloseEditor"), check.Version),
                    Localization.T("UpdateAvailableTitle"), MessageBoxButton.OK, MessageBoxImage.Information);
                DeviceStatus.Text = Localization.T("UpdatePostponed");
                return;
            }

            var answer = MessageBox.Show(this,
                string.Format(Localization.T("UpdateAvailableBody"), UpdateService.CurrentVersion, check.Version),
                Localization.T("UpdateAvailableTitle"), MessageBoxButton.YesNo, MessageBoxImage.Question);
            if (answer != MessageBoxResult.Yes)
            {
                DeviceStatus.Text = Localization.T("UpdatePostponed");
                return;
            }

            // From here on nothing can be typed that the exit would throw away; when the program ends the
            // window is gone anyway (Shutdown is already queued ahead of input).
            SetSettingsEnabled(false);
            using var download = new CancellationTokenSource();
            _updateDownload = download;
            UpdatesButton.Content = Localization.T("Cancel");
            UpdatesButton.IsEnabled = true;
            string? error;
            try
            {
                error = await UpdateService.DownloadAndStartUpdaterAsync(
                    check.Info!,
                    percent => Dispatcher.BeginInvoke(() =>
                    {
                        // A report still queued when the download ended must not replace what is said then.
                        if (_updateDownload == download)
                            DeviceStatus.Text = $"{Localization.T("UpdateDownloading")} {percent}%";
                    }),
                    download.Token);
            }
            catch (OperationCanceledException) when (download.IsCancellationRequested)
            {
                DeviceStatus.Text = Localization.T("UpdatePostponed");
                return;
            }
            finally
            {
                _updateDownload = null;
            }

            // The tray icon and the input hooks are given up only now that the updater
            // really waits for this process to exit. It does even if Cancel was pressed at
            // the last moment, so the program closes then too.
            if (error is null) CloseApplication();
            else DeviceStatus.Text = Localization.T("UpdateFailed") + error;
        }
        finally
        {
            _updating = false;
            UpdatesButton.Content = Localization.T("CheckUpdates");
            UpdatesButton.IsEnabled = true;
            SetSettingsEnabled(true);
        }
    }

    // Everything that changes a setting; the title bar's window buttons stay usable.
    private void SetSettingsEnabled(bool enabled)
    {
        SettingsArea.IsEnabled = enabled;
        PenDatabaseMenuItem.IsEnabled = enabled;
        LanguageButton.IsEnabled = enabled;
    }
}
