using Microsoft.Win32;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;

namespace SkyFeather;

public partial class BindingEditorWindow : Window
{
    private bool _capturing;
    // The last key pressed during capture was a modifier: its release ends the capture
    // with the modifiers alone.
    private bool _modifiersAlone;
    private string _beforeCapture = "";
    private ActionKind _shownKind;
    // The name the field holds: what an edit that does not fit goes back to.
    private string _nameHeld;
    // The centre of the menu shows a name for some actions only, and less of it than a sector does.
    private readonly bool _center;
    private sealed record Choice(string Label, ActionKind Kind) { public override string ToString() => Label; }

    // A capture that waits in the background gets no keys: the pen's buttons go on
    // working in other programs.
    public bool TakesKeys => _capturing && IsActive;

    public string ResultName { get; private set; }
    public ActionKind ResultKind { get; private set; }
    public string ResultValue { get; private set; }

    public BindingEditorWindow(string target, string name, ActionKind kind, string value, bool center = false)
    {
        InitializeComponent();
        _center = center;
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
        _shownKind = kind;
        ActionType.ItemsSource = new[]
        {
            // A touch of the centre that does nothing still closes the menu.
            new Choice(Localization.T(center ? "CloseMenu" : "Disabled"), ActionKind.None),
            new Choice(Localization.T("Keys"), ActionKind.Keys),
            new Choice(Localization.T("Program"), ActionKind.ScreenClip),
            new Choice(Localization.T("RadialMenu"), ActionKind.RadialMenu),
            new Choice(Localization.T("RightClick"), ActionKind.RightClick)
        };
        // A name from a settings file written by hand or by an earlier version may be longer than the menu
        // shows: the field holds the part that is shown.
        _nameHeld = Limited("", name, name.Length, shown => Fits(kind, shown))?.Name ?? name;
        BindingName.Text = _nameHeld;
        BindingName.TextChanged += BindingName_OnTextChanged;
        BindingValue.Text = value;
        // An action this version does not know has no choice of its own: it shows as Disabled, the first.
        ActionType.SelectedItem = ((Choice[])ActionType.ItemsSource).FirstOrDefault(c => c.Kind == kind) ?? ActionType.Items[0];
    }

    // What the name field holds after an edit that made `before` into `after` and left the caret at `caret`, and
    // where the caret stands then; null when the field holds `after`. A name is as long as the menu shows whole
    // (`fits`): of what the edit put in, as much stays as still fits, as in a field with a length limit. An edit
    // that put nothing in and left a name that does not fit (two words joined into one that takes a line more) is
    // not taken.
    internal static (string Name, int Caret)? Limited(string before, string after, int caret, Func<string, bool> fits)
    {
        if (fits(after)) return null;
        // What stands after the caret stood there before the edit; between the start the edit left alone and the
        // caret stands what it put in.
        var rest = caret >= 0 && caret <= after.Length && before.EndsWith(after[caret..], StringComparison.Ordinal)
            ? after[caret..] : "";
        var start = before[..^rest.Length];
        var end = after.Length - rest.Length;
        var head = 0;
        while (head < start.Length && head < end && start[head] == after[head]) head++;
        // The two halves of a letter outside the basic plane stay together.
        if (head > 0 && char.IsHighSurrogate(after[head - 1])) head--;
        for (var cut = end - 1; cut >= head; cut--)
        {
            if (char.IsLowSurrogate(after[cut])) continue;
            var name = after[..cut] + rest;
            if (fits(name)) return (name, cut);
        }
        if (fits(before)) return (before, start.Length);
        // The field held a name that does not fit (it was put there from outside): the start of the new one stays.
        for (var cut = after.Length - 1; cut >= 0; cut--)
        {
            if (!char.IsLowSurrogate(after[cut]) && fits(after[..cut])) return (after[..cut], cut);
        }
        return null;
    }

    // The name of a binding whose name field was left empty: the label of its action, and of a label longer than
    // the menu shows whole (another language) the part that is shown.
    internal static string DefaultName(string label, Func<string, bool> fits) =>
        Limited("", label, label.Length, fits)?.Name.TrimEnd() ?? label;

    // Whether the menu shows all of `name` where this binding is, for an action of `kind`.
    private bool Fits(ActionKind kind, string name) =>
        _center ? RadialRenderer.CenterNameFits(kind, name) : RadialRenderer.NameFits(name);

    private void BindingName_OnTextChanged(object sender, TextChangedEventArgs e)
    {
        var kind = (ActionType.SelectedItem as Choice)?.Kind ?? ActionKind.None;
        var kept = Limited(_nameHeld, BindingName.Text, BindingName.CaretIndex, shown => Fits(kind, shown));
        if (kept is not var (name, caret))
        {
            _nameHeld = BindingName.Text;
            return;
        }
        // Setting the text raises this event again: the name fits then, and is only noted.
        _nameHeld = name;
        BindingName.Text = name;
        BindingName.CaretIndex = caret;
    }

    private void ActionType_OnSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (ActionType.SelectedItem is not Choice choice) return;
        AbortCapture();
        // The value belongs to the action it was entered for: keys are no program.
        if (choice.Kind != _shownKind) BindingValue.Text = "";
        _shownKind = choice.Kind;
        var needsValue = choice.Kind is ActionKind.Keys or ActionKind.ScreenClip;
        BindingValue.IsEnabled = needsValue;
        BrowseButton.Visibility = choice.Kind == ActionKind.ScreenClip ? Visibility.Visible : Visibility.Collapsed;
        CaptureButton.Visibility = choice.Kind == ActionKind.Keys ? Visibility.Visible : Visibility.Collapsed;
        ValueLabel.Text = choice.Kind == ActionKind.Keys ? Localization.T("KeyLabel") : choice.Kind == ActionKind.ScreenClip ? Localization.T("ProgramLabel") : Localization.T("Parameter");
        // The name is drawn for this action: only what fits stays (the change of the text notes it as held).
        if (Limited("", BindingName.Text, BindingName.Text.Length, shown => Fits(choice.Kind, shown)) is var (fitting, _))
            BindingName.Text = fitting;
    }

    // Leaves capture without a new shortcut: the value from before it comes back.
    private void AbortCapture()
    {
        if (!_capturing) return;
        _capturing = false;
        BindingValue.Text = _beforeCapture;
    }

    private void Browse_OnClick(object sender, RoutedEventArgs e)
    {
        var dialog = new OpenFileDialog { Filter = $"{Localization.T("Programs")} (*.exe)|*.exe|{Localization.T("AllFiles")} (*.*)|*.*" };
        if (dialog.ShowDialog(this) == true) BindingValue.Text = dialog.FileName;
    }

    private void Capture_OnClick(object sender, RoutedEventArgs e)
    {
        if (!_capturing) _beforeCapture = BindingValue.Text;
        _capturing = true;
        _modifiersAlone = false;
        BindingValue.Text = Localization.T("PressShortcut");
        BindingValue.Focus();
    }

    private void BindingValue_OnPreviewKeyDown(object sender, KeyEventArgs e)
    {
        if (!_capturing) return;
        e.Handled = true;

        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        _modifiersAlone = ModifierOf(key) != ModifierKeys.None;
        // A key without a name writes nothing: the capture goes on waiting.
        if (!_modifiersAlone && KeyToken(key) is { } token) EndCapture(HeldModifiers(), token);
    }

    private void BindingValue_OnPreviewKeyUp(object sender, KeyEventArgs e)
    {
        if (!_capturing) return;
        e.Handled = true;

        var key = e.Key == Key.System ? e.SystemKey : e.Key;
        // Windows announces only the release of Print Screen.
        if (key == Key.PrintScreen)
        {
            EndCapture(HeldModifiers(), KeyToken(key));
            return;
        }
        var released = ModifierOf(key);
        if (released == ModifierKeys.None || !_modifiersAlone) return;
        _modifiersAlone = false;
        var held = HeldModifiers() | released;
        // Windows keeps many Win shortcuts to itself and only the Win key arrives here:
        // a lone WIN would be a chord nobody meant.
        if (!held.HasFlag(ModifierKeys.Windows)) EndCapture(held, null);
    }

    // WPF leaves WIN out of Keyboard.Modifiers: the Windows keys have to be asked for themselves.
    private static ModifierKeys HeldModifiers() =>
        Keyboard.IsKeyDown(Key.LWin) || Keyboard.IsKeyDown(Key.RWin)
            ? Keyboard.Modifiers | ModifierKeys.Windows
            : Keyboard.Modifiers;

    private static ModifierKeys ModifierOf(Key key) => key switch
    {
        Key.LeftCtrl or Key.RightCtrl => ModifierKeys.Control,
        Key.LeftShift or Key.RightShift => ModifierKeys.Shift,
        Key.LeftAlt or Key.RightAlt => ModifierKeys.Alt,
        Key.LWin or Key.RWin => ModifierKeys.Windows,
        _ => ModifierKeys.None
    };

    private void EndCapture(ModifierKeys held, string? token)
    {
        var parts = new List<string>();
        if (held.HasFlag(ModifierKeys.Control)) parts.Add("CTRL");
        if (held.HasFlag(ModifierKeys.Shift)) parts.Add("SHIFT");
        if (held.HasFlag(ModifierKeys.Alt)) parts.Add("ALT");
        if (held.HasFlag(ModifierKeys.Windows)) parts.Add("WIN");
        if (token is not null) parts.Add(token);
        BindingValue.Text = string.Join('+', parts);
        BindingValue.CaretIndex = BindingValue.Text.Length;
        _capturing = false;
    }

    // The key's name in a chord, or null for a key that SendChord has no name for.
    public static string? KeyToken(Key key)
    {
        var name = key switch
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
            >= Key.D0 and <= Key.D9 => ((char)('0' + (key - Key.D0))).ToString(),
            Key.OemSemicolon => ";", Key.OemQuestion => "/", Key.OemTilde => "`",
            Key.OemOpenBrackets => "[", Key.OemPipe => "\\", Key.OemCloseBrackets => "]",
            Key.OemQuotes => "'", Key.PrintScreen => "PRINT",
            _ => key.ToString().ToUpperInvariant()
        };
        return ActionExecutor.IsValidChord(name) ? name : null;
    }

    /// <summary>A value with a space that is no existing file or folder and no link: "explorer /n", "cmd /c x".
    /// A link begins with a scheme of two or more characters and a colon ("ms-settings:"), so "C:" is none.</summary>
    internal static bool HasArguments(string value)
    {
        if (!value.Contains(' ') || File.Exists(value) || Directory.Exists(value)) return false;
        var colon = value.IndexOf(':');
        // A space before the colon fails the scheme test: "notepad C:\x.txt" has arguments.
        var link = colon >= 2 && char.IsAsciiLetter(value[0])
            && value[1..colon].All(c => char.IsAsciiLetterOrDigit(c) || c is '+' or '-' or '.');
        return !link;
    }

    private void Save_OnClick(object sender, RoutedEventArgs e)
    {
        if (ActionType.SelectedItem is not Choice choice) return;
        AbortCapture();
        if (choice.Kind == ActionKind.Keys && !ActionExecutor.IsValidChord(BindingValue.Text))
        {
            MessageBox.Show(this, Localization.T("ChordInvalid"), Title, MessageBoxButton.OK, MessageBoxImage.Warning);
            return;
        }
        // "Copy as path" in Explorer puts the path in quotes.
        var value = BindingValue.Text.Trim();
        if (choice.Kind == ActionKind.ScreenClip) value = value.Trim('"');
        // Only a full path can be checked: Windows itself finds "calc" or opens a link. The value is started as ONE
        // file, so a program followed by arguments ("explorer.exe /n") would only log an error at every press.
        if (choice.Kind == ActionKind.ScreenClip
            && ((Path.IsPathRooted(value) && !File.Exists(value) && !Directory.Exists(value)) || HasArguments(value)))
        {
            MessageBox.Show(this, Localization.T("ProgramMissing"), Title, MessageBoxButton.OK, MessageBoxImage.Warning);
            return;
        }
        ResultName = string.IsNullOrWhiteSpace(BindingName.Text) ? DefaultName(choice.Label, shown => Fits(choice.Kind, shown)) : BindingName.Text.Trim();
        ResultKind = choice.Kind;
        ResultValue = value;
        DialogResult = true;
    }
}
