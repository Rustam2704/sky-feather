using System.ComponentModel;
using System.Threading;
using System.Threading.Tasks;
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
        _config.LowerButton = new ButtonBinding(editor.ResultName, editor.ResultKind, editor.ResultValue);
        PersistBindings();
    }
    private void UpperBinding_OnClick(object sender, RoutedEventArgs e)
    {
        var current = _config.UpperButton;
        var editor = new BindingEditorWindow(Localization.T("UpperTarget"), current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        _config.UpperButton = new ButtonBinding(editor.ResultName, editor.ResultKind, editor.ResultValue);
        PersistBindings();
    }
    private void Save_OnClick(object sender, RoutedEventArgs e)
    {
        _config.PressurePreset = (int)PressurePreset.Value;
        _config.InjectionEnabled = PressureModeToggle.IsChecked == true;
        _config.AutoStartEnabled = AutoStartToggle.IsChecked == true;
        try { AutoStartManager.SetEnabled(_config.AutoStartEnabled); }
        catch (Exception ex) { Log.Write("AUTOSTART", "Failed to apply autostart on save", ex); }
        _config.Save();
        _radialMenu.Refresh();
        SaveButton.IsEnabled = false;
        DeviceStatus.Text = Localization.T("SettingsSaved") + Config.ConfigPath;
    }

    private void PersistBindings()
    {
        _config.Save();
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
        var visual = RadialRenderer.Draw(RadialEditorSurface, _config.Radial, "×", 25);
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
        visual.CenterGroup.ToolTip = Localization.T("EditCenter") + _config.RadialCenter.Name;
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
        var editor = new BindingEditorWindow($"Radial Menu — {current.Position}", current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        _config.Radial[index] = new RadialBinding(current.Position, editor.ResultName, editor.ResultKind, editor.ResultValue);
        PersistBindings();
    }
    private void EditRadialCenter()
    {
        var current = _config.RadialCenter;
        var editor = new BindingEditorWindow($"Radial Menu — {Localization.T("Center")}", current.Name, current.Kind, current.Value) { Owner = this };
        if (editor.ShowDialog() != true) return;
        _config.RadialCenter = new ButtonBinding(editor.ResultName, editor.ResultKind, editor.ResultValue);
        PersistBindings();
    }
}
