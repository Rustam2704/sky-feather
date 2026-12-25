using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Shapes;
using SkyFeather.Pens;

namespace SkyFeather;

public partial class MainWindow
{
    private void LowerBinding_OnClick(object sender, RoutedEventArgs e)
    {
        var current = _config.LowerButton;
        var editor = new BindingEditorWindow(Localization.T("LowerTarget"), current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        // `with`, not a new record: the fields of this binding that only another program knows stay.
        PersistBindings(config => config.LowerButton = config.LowerButton with
            { Name = editor.ResultName, Kind = editor.ResultKind, Value = editor.ResultValue });
    }
    private void UpperBinding_OnClick(object sender, RoutedEventArgs e)
    {
        var current = _config.UpperButton;
        var editor = new BindingEditorWindow(Localization.T("UpperTarget"), current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        PersistBindings(config => config.UpperButton = config.UpperButton with
            { Name = editor.ResultName, Kind = editor.ResultKind, Value = editor.ResultValue });
    }
    private void Save_OnClick(object sender, RoutedEventArgs e)
    {
        // Without a change here the autostart stays on or off as it is: it may have been
        // switched in Task Manager. An entry that is on is only pointed to this copy.
        Exception? autoStartError = null;
        var autoStartChanged = ReadAutoStart();
        try
        {
            if (autoStartChanged) AutoStartManager.SetEnabled(AutoStartToggle.IsChecked == true);
            else AutoStartManager.FollowThisCopy();
        }
        catch (Exception ex)
        {
            Log.Write("AUTOSTART", "Failed to apply autostart on save", ex);
            autoStartError = ex;
        }
        var enabled = AutoStartManager.IsEnabled();
        if (!TrySave(config =>
            {
                config.PressurePreset = (int)PressurePreset.Value;
                config.AutoStartEnabled = enabled;
            })) return;
        // An autostart that could not be applied is shown as it really is.
        ShowAutoStart(enabled);
        _radialMenu.Refresh();
        SaveButton.IsEnabled = false;
        DeviceStatus.Text = autoStartError is null
            ? Localization.T("SettingsSaved") + Config.ConfigPath
            : Localization.T("AutostartFailed") + autoStartError.Message;
    }

    // The shared settings change only after the file is written: the pen and the menu
    // read them, and must not act on settings that a restart would lose.
    private bool TrySave(Action<Config> change)
    {
        var copy = _config.Clone();
        change(copy);
        try
        {
            copy.Save();
        }
        catch (Exception ex)
        {
            Log.Write("CONFIG", "Settings save failed", ex);
            DeviceStatus.Text = Localization.T("SettingsSaveFailed") + ex.Message;
            return false;
        }
        change(_config);
        return true;
    }

    private void PersistBindings(Action<Config> change)
    {
        if (!TrySave(change)) return;
        RefreshBindingUi();
        _radialMenu.Refresh();
        DeviceStatus.Text = Localization.T("BindingSaved");
    }

    private void RefreshBindingUi()
    {
        LowerBindingButton.Content = $"{Localization.T("Lower")}: {_config.LowerButton.Name}";
        UpperBindingButton.Content = $"{Localization.T("Upper")}: {_config.UpperButton.Name}";
        DrawRadialEditor();
    }

    private void DrawRadialEditor()
    {
        if (RadialEditorSurface is null) return;
        // Rendered by the same routine as the live menu, so the preview is
        // identical to what the pen shows. On top of that shared visual the
        // editor adds click-to-edit and a hover that brightens the sector label.
        var visual = RadialRenderer.Draw(RadialEditorSurface, _config.Radial, RadialRenderer.GlyphFor(_config.RadialCenter), 25);
        for (var i = 0; i < visual.Segments.Count; i++)
        {
            var index = i;
            var segment = visual.Segments[i];
            var label = visual.Labels[i];
            segment.Cursor = Cursors.Hand;
            segment.ToolTip = Localization.T("Edit") + _config.Radial[i].Name;
            segment.MouseEnter += (_, _) => { segment.Fill = RadialRenderer.HighlightFill; segment.Opacity = RadialRenderer.HoverBackgroundOpacity; label.Opacity = RadialRenderer.HoverOpacity; };
            segment.MouseLeave += (_, _) => { segment.Fill = visual.NormalFill; segment.Opacity = RadialRenderer.NormalOpacity; label.Opacity = RadialRenderer.NormalOpacity; };
            segment.MouseLeftButtonUp += (_, _) => EditRadial(index);
        }
        visual.CenterGroup.IsHitTestVisible = true;
        visual.CenterGroup.Cursor = Cursors.Hand;
        // An action the centre shows by a sign has no name there: the tooltip names the action.
        visual.CenterGroup.ToolTip = Localization.T("EditCenter") + (RadialRenderer.GlyphFor(_config.RadialCenter) switch
        {
            RadialRenderer.CancelGlyph => Localization.T("CloseMenu"),
            RadialRenderer.RightClickGlyph => Localization.T("RightClick"),
            var name => name
        });
        visual.CenterGroup.MouseEnter += (_, _) =>
        {
            visual.CenterEllipse.Fill = RadialRenderer.HighlightFill;
            visual.CenterEllipse.Stroke = RadialRenderer.NeonStroke;
            visual.CenterEllipse.StrokeThickness = 2;
            visual.CenterEllipse.Opacity = RadialRenderer.HoverBackgroundOpacity;
            visual.CenterGlyph.Opacity = RadialRenderer.HoverOpacity;
        };
        visual.CenterGroup.MouseLeave += (_, _) =>
        {
            visual.CenterEllipse.Fill = RadialRenderer.CenterFill;
            visual.CenterEllipse.Stroke = RadialRenderer.CenterStroke;
            visual.CenterEllipse.StrokeThickness = 1.2;
            visual.CenterEllipse.Opacity = RadialRenderer.NormalOpacity;
            visual.CenterGlyph.Opacity = RadialRenderer.NormalOpacity;
        };
        visual.CenterGroup.MouseLeftButtonUp += (_, _) => EditRadialCenter();
    }

    private void EditRadial(int index)
    {
        var current = _config.Radial[index];
        var editor = new BindingEditorWindow($"{Localization.T("RadialMenu")} — {Localization.T(current.Position)}", current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        PersistBindings(config =>
            config.Radial[index] = config.Radial[index] with
            { Name = editor.ResultName, Kind = editor.ResultKind, Value = editor.ResultValue });
    }
    private void EditRadialCenter()
    {
        var current = _config.RadialCenter;
        var editor = new BindingEditorWindow($"{Localization.T("RadialMenu")} — {Localization.T("Center")}", current.Name, current.Kind, current.Value, center: true) { Owner = this };
        if (editor.ShowDialog() != true) return;
        PersistBindings(config => config.RadialCenter = config.RadialCenter with
            { Name = editor.ResultName, Kind = editor.ResultKind, Value = editor.ResultValue });
    }
}
