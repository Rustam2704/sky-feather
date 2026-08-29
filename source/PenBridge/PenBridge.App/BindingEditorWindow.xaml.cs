using Microsoft.Win32;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;

namespace SkyFeather;

public partial class BindingEditorWindow : Window
{
    private bool _capturing;
    private sealed record Choice(string Label, ActionKind Kind) { public override string ToString() => Label; }

    public string ResultName { get; private set; }
    public ActionKind ResultKind { get; private set; }
    public string ResultValue { get; private set; }

    public BindingEditorWindow(string target, string name, ActionKind kind, string value)
    {
        InitializeComponent();
        Title = Localization.T("Binding");
        NameLabel.Text = Localization.T("Name");
        ActionLabel.Text = Localization.T("Action");
        BrowseButton.Content = Localization.T("Browse");
        CaptureButton.Content = Localization.T("Capture");
        CancelButton.Content = Localization.T("Cancel");
        SaveButton.Content = Localization.T("Save");
        TargetTitle.Text = target;
        ResultName = name;
        ResultKind = kind;
        ResultValue = value;
        ActionType.ItemsSource = new[]
        {
            new Choice(Localization.T("Disabled"), ActionKind.None),
            new Choice(Localization.T("Keys"), ActionKind.Keys),
            new Choice(Localization.T("Program"), ActionKind.ScreenClip),
            new Choice("Radial Menu", ActionKind.RadialMenu),
            new Choice(Localization.T("RightClick"), ActionKind.RightClick)
        };
        BindingName.Text = name;
        BindingValue.Text = value;
        ActionType.SelectedItem = ((Choice[])ActionType.ItemsSource).First(c => c.Kind == kind);
    }

    private void ActionType_OnSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (ActionType.SelectedItem is not Choice choice) return;
        var needsValue = choice.Kind is ActionKind.Keys or ActionKind.ScreenClip;
        BindingValue.IsEnabled = needsValue;
        BrowseButton.Visibility = choice.Kind == ActionKind.ScreenClip ? Visibility.Visible : Visibility.Collapsed;
        CaptureButton.Visibility = choice.Kind == ActionKind.Keys ? Visibility.Visible : Visibility.Collapsed;
        ValueLabel.Text = choice.Kind == ActionKind.Keys ? Localization.T("KeyLabel") : choice.Kind == ActionKind.ScreenClip ? Localization.T("ProgramLabel") : Localization.T("Parameter");
        _capturing = false;
    }

    private void Browse_OnClick(object sender, RoutedEventArgs e)
    {
        var dialog = new OpenFileDialog { Filter = "Programs (*.exe)|*.exe|All files (*.*)|*.*" };
        if (dialog.ShowDialog(this) == true) BindingValue.Text = dialog.FileName;
    }

    private void Capture_OnClick(object sender, RoutedEventArgs e)
    {
        _capturing = true;
        BindingValue.Text = Localization.T("PressShortcut");
        BindingValue.Focus();
    }

    private void BindingValue_OnPreviewKeyDown(object sender, KeyEventArgs e)
    {
        if (!_capturing) return;
        e.Handled = true;

        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        if (key is Key.LeftCtrl or Key.RightCtrl or Key.LeftShift or Key.RightShift or
            Key.LeftAlt or Key.RightAlt or Key.LWin or Key.RWin) return;

        var parts = new List<string>();
        if (Keyboard.Modifiers.HasFlag(ModifierKeys.Control)) parts.Add("CTRL");
        if (Keyboard.Modifiers.HasFlag(ModifierKeys.Shift)) parts.Add("SHIFT");
        if (Keyboard.Modifiers.HasFlag(ModifierKeys.Alt)) parts.Add("ALT");
        if (Keyboard.Modifiers.HasFlag(ModifierKeys.Windows)) parts.Add("WIN");
        parts.Add(KeyToken(key));
        BindingValue.Text = string.Join('+', parts);
        BindingValue.CaretIndex = BindingValue.Text.Length;
        _capturing = false;
    }

    private static string KeyToken(Key key) => key switch
    {
        Key.Escape => "ESC", Key.Back => "BACKSPACE", Key.Return => "ENTER",
        Key.Space => "SPACE", Key.PageUp => "PAGEUP", Key.PageDown => "PAGEDOWN",
        Key.OemPlus => "OEM_PLUS", Key.OemMinus => "OEM_MINUS",
        Key.OemComma => "OEM_COMMA", Key.OemPeriod => "OEM_PERIOD",
        Key.NumPad0 => "NUM0", Key.NumPad1 => "NUM1", Key.NumPad2 => "NUM2",
        Key.NumPad3 => "NUM3", Key.NumPad4 => "NUM4", Key.NumPad5 => "NUM5",
        Key.NumPad6 => "NUM6", Key.NumPad7 => "NUM7", Key.NumPad8 => "NUM8",
        Key.NumPad9 => "NUM9", Key.Add => "NUM_ADD", Key.Subtract => "NUM_SUBTRACT",
        Key.Multiply => "NUM_MULTIPLY", Key.Divide => "NUM_DIVIDE",
        _ => key.ToString().ToUpperInvariant()
    };

    private void Save_OnClick(object sender, RoutedEventArgs e)
    {
        if (ActionType.SelectedItem is not Choice choice) return;
        ResultName = string.IsNullOrWhiteSpace(BindingName.Text) ? choice.Label : BindingName.Text.Trim();
        ResultKind = choice.Kind;
        ResultValue = BindingValue.Text.Trim();
        DialogResult = true;
    }
}
