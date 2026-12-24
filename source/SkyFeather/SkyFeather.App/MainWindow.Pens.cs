using System.Windows;
using System.Windows.Controls;
using System.Windows.Media;
using SkyFeather.Pens;

namespace SkyFeather;

public partial class MainWindow
{
    private void RescanPens_OnClick(object sender, RoutedEventArgs e) => RescanAll();

    /// <summary>
    /// One full rescan of the connected pens. A single resolver is shared by all
    /// three steps so the machine's HID devices are enumerated once, not once per
    /// step.
    /// </summary>
    private void RescanAll()
    {
        var resolver = new PenProfileResolver(_otdIndex);
        RefreshPenList(resolver);
        ApplyCapabilities(resolver);
        ConfigureActivePen(resolver);
    }

    // Binds the button reader to the active pen's device + report layout, so the
    // capture follows the pen in use instead of a single hard-coded device.
    private void ConfigureActivePen(PenProfileResolver resolver)
    {
        try
        {
            var binding = resolver.ResolveActiveInput();
            if (binding is not null)
            {
                var profile = KnownPenProfiles.LayoutByPathKeyword[binding.DeviceKeyword];
                var used = binding.Layout;
                if (binding.Declared is { } declared && declared.DiffersFrom(profile))
                    Log.Write("PEN", $"The device declares {declared.MaxX} x {declared.MaxY} pressure {declared.MaxPressure} " +
                        $"(0 = nothing), the profile says {profile.MaxX} x {profile.MaxY} pressure {profile.MaxPressure}; " +
                        $"used: {used.MaxX} x {used.MaxY} pressure {used.MaxPressure}");
                _rawButtons.Configure(
                    name => name.Contains(binding.DeviceKeyword, StringComparison.OrdinalIgnoreCase),
                    binding.Layout);
            }
        }
        catch (Exception ex)
        {
            Log.Write("PEN", "Configure active pen failed", ex);
        }
    }

    // Rebuilds the "detected pens" list. The active pen (the one Pen Menu will
    // use) is marked; the rest are just shown.
    private void RefreshPenList(PenProfileResolver resolver)
    {
        try
        {
            var pens = resolver.ScanConnected();
            var active = resolver.ResolveConnected();
            PenList.Children.Clear();
            if (pens.Count == 0)
            {
                PenList.Children.Add(PenLine(Localization.T("NoPens"), "#2C6F94"));
                return;
            }
            foreach (var pen in pens)
            {
                var isActive = pen.Name == active.Name && active.Source == pen.Source;
                var source = pen.Source switch
                {
                    PenProfileSource.Builtin => Localization.T("BuiltinProfile"),
                    PenProfileSource.Otd => "OTD",
                    PenProfileSource.Generic => Localization.T("Descriptor"),
                    _ => Localization.T("Unrecognized")
                };
                // Only a pen with a built-in profile has its buttons read; the database
                // and the descriptor do not know the report layout.
                var read = pen.Source == PenProfileSource.Builtin;
                var buttons = read ? $"{pen.ButtonCount} {Localization.T("ButtonsShort")}" : Localization.T("ButtonsUnsupported");
                var mark = isActive && read ? "● " : "   ";
                PenList.Children.Add(PenLine($"{mark}{pen.Name} — {buttons} ({source})",
                    isActive ? "#3B78FF" : "#3A96DD"));
            }
        }
        catch (Exception ex)
        {
            Log.Write("PEN", "Pen list refresh failed", ex);
        }
    }

    private static TextBlock PenLine(string text, string color) => new()
    {
        Text = text,
        Foreground = (Brush)new BrushConverter().ConvertFromString(color)!,
        FontFamily = new FontFamily("Consolas"),
        // The list does not scroll sideways: a long row shows that it is cut, and the tooltip has all of it.
        TextTrimming = TextTrimming.CharacterEllipsis,
        ToolTip = text
    };

    // Resolve the connected pen and grey out the binding fields it cannot use
    // (e.g. a one-button pen has no upper binding). WACF2200 resolves to two
    // buttons, so its UI is unchanged.
    private void ApplyCapabilities(PenProfileResolver resolver)
    {
        try
        {
            var caps = resolver.ResolveConnected();
            LowerBindingButton.IsEnabled = caps.ButtonCount >= 1;
            UpperBindingButton.IsEnabled = caps.ButtonCount >= 2;
            Log.Write("PEN", $"Capabilities: {caps.Name} buttons={caps.ButtonCount} src={caps.Source}");
        }
        catch (Exception ex)
        {
            Log.Write("PEN", "Capability resolution failed", ex);
        }
    }

    private async void OnLoaded(object sender, RoutedEventArgs e)
    {
        // Offer the pen database only on the genuine first launch after install.
        if (!PenDatabase.IsFirstRun) return;
        PenDatabase.MarkFirstRunDone();
        var answer = MessageBox.Show(this, Localization.T("DbOfferBody"), Localization.T("DbOfferTitle"),
            MessageBoxButton.YesNo, MessageBoxImage.Question);
        if (answer == MessageBoxResult.Yes) await RunSyncAsync();
    }

    private async void Sync_OnClick(object sender, RoutedEventArgs e) => await RunSyncAsync();

    private async Task RunSyncAsync()
    {
        if (_syncing) return;
        _syncing = true;
        SyncMenuItem.IsEnabled = false;
        try
        {
            var progress = new Progress<string>(text => DeviceStatus.Text = text);
            _otdIndex = await _otdSync.SyncAsync(progress, CancellationToken.None);
            UpdateSyncStatus();
            RescanAll();
        }
        catch (Exception ex)
        {
            Log.Write("OTD", "Sync failed", ex);
            DeviceStatus.Text = Localization.T("SyncFailed") + ex.Message;
        }
        finally
        {
            _syncing = false;
            SyncMenuItem.IsEnabled = true;
        }
    }

    private void UpdateSyncStatus()
    {
        SyncStatusItem.Header = _otdIndex.Updated is { } updated
            ? $"{Localization.T("Updated")}: {updated.LocalDateTime:yyyy-MM-dd}  ·  {string.Format(Localization.T("Devices"), _otdIndex.Profiles.Count)}"
            : Localization.T("NotSynced");
    }
}
