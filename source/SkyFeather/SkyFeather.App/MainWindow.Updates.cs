using System.Windows;

namespace SkyFeather;

public partial class MainWindow
{
    private bool _updating;

    /// <summary>
    /// Checks for a new release and, if the user agrees, downloads and installs
    /// it. The install itself is Velopack's: it begins only after this process has
    /// exited, so a failure before that leaves the running application as it was.
    /// </summary>
    private async void CheckUpdates_OnClick(object sender, RoutedEventArgs e)
    {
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

            var answer = MessageBox.Show(this,
                string.Format(Localization.T("UpdateAvailableBody"), UpdateService.CurrentVersion, check.Version),
                Localization.T("UpdateAvailableTitle"), MessageBoxButton.YesNo, MessageBoxImage.Question);
            if (answer != MessageBoxResult.Yes)
            {
                DeviceStatus.Text = Localization.T("UpdatePostponed");
                return;
            }

            var error = await UpdateService.DownloadAndStartUpdaterAsync(
                check.Info!,
                percent => Dispatcher.BeginInvoke(() =>
                    DeviceStatus.Text = $"{Localization.T("UpdateDownloading")} {percent}%"));

            // The tray icon and the input hooks are given up only now that the updater
            // really waits for this process to exit.
            if (error is null) CloseApplication();
            else DeviceStatus.Text = Localization.T("UpdateFailed") + error;
        }
        finally
        {
            _updating = false;
            UpdatesButton.IsEnabled = true;
        }
    }
}
