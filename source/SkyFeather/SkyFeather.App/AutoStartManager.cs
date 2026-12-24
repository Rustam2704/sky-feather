using Microsoft.Win32;

namespace SkyFeather;

internal static class AutoStartManager
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    // Task Manager switches an entry off here and leaves it in the Run key: the first
    // byte of the value is odd then. No value means switched on.
    private const string ApprovedKey = @"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    private const string ValueName = "SkyFeather";
    public const string AutoStartArgument = "--autostart";

    public static bool IsEnabled()
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, false);
        if (key?.GetValue(ValueName) is not string value || string.IsNullOrWhiteSpace(value)) return false;
        using var approved = Registry.CurrentUser.OpenSubKey(ApprovedKey, false);
        return approved?.GetValue(ValueName) is not byte[] { Length: > 0 } state || (state[0] & 1) == 0;
    }

    public static void SetEnabled(bool enabled)
    {
        if (!enabled)
        {
            // An account that has never had an autostart entry has no Run key: nothing is on there.
            using var existing = Registry.CurrentUser.OpenSubKey(RunKey, true);
            existing?.DeleteValue(ValueName, false);
            return;
        }

        // CreateSubKey opens the key, and makes it on an account that has none yet.
        using var key = Registry.CurrentUser.CreateSubKey(RunKey)
            ?? throw new InvalidOperationException("Windows startup registry key is unavailable.");

        // The person's own command already is the autostart that is asked for.
        if (!IsPersonsCommand(key.GetValue(ValueName) as string)) WriteEntry(key);
        using var approved = Registry.CurrentUser.OpenSubKey(ApprovedKey, true);
        approved?.DeleteValue(ValueName, false);
    }

    /// <summary>
    /// Points an autostart that is on to this copy, for example after its folder was moved.
    /// Never touches the StartupApproved value, which is Task Manager's switch.
    /// A command of the person's own, which does not start the program itself, stays as it is.
    /// </summary>
    public static void FollowThisCopy()
    {
        if (!IsEnabled()) return;
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, true)
            ?? throw new InvalidOperationException("Windows startup registry key is unavailable.");
        if (key.GetValue(ValueName) is string entry && !StartsThisCopy(entry) && !IsPersonsCommand(entry))
            WriteEntry(key);
    }

    /// <summary>
    /// For the installer: an uninstall removes the entry and keeps the settings, and a new
    /// install is not a first run, so the entry is written here when the kept settings say on.
    /// A value that is there stays, whatever it holds. Never touches the StartupApproved value,
    /// which is Task Manager's switch. Does not throw: a throwing hook would spoil the install.
    /// </summary>
    public static void RestoreEntry()
    {
        try
        {
            if (!KeptSettingsSayOn()) return;
            using var key = Registry.CurrentUser.CreateSubKey(RunKey)
                ?? throw new InvalidOperationException("Windows startup registry key is unavailable.");
            if (key.GetValue(ValueName) is not null) return;
            WriteEntry(key);
            Log.Write("AUTOSTART", "Entry brought back on install: the kept settings say on");
        }
        catch (Exception ex)
        {
            Log.Write("AUTOSTART", "Failed to bring the entry back on install", ex);
        }
    }

    internal static bool KeptSettingsSayOn()
    {
        string text;
        try
        {
            text = File.ReadAllText(Config.ConfigPath);
        }
        catch (Exception ex) when (ex is FileNotFoundException or DirectoryNotFoundException)
        {
            // A first install: the first start switches autostart on itself.
            return false;
        }
        // Parse, not Config.Load: for a file it cannot read, Load answers with the defaults,
        // where autostart is on, and that is not the person's choice.
        return Config.Parse(text).AutoStartEnabled;
    }

    /// <summary>
    /// True for a command that does not start a sky-feather.exe of any copy: the person wrote it.
    /// </summary>
    internal static bool IsPersonsCommand(string? entry)
    {
        if (string.IsNullOrWhiteSpace(entry)) return false;
        var command = entry.Trim();
        // Not Path.GetFileName: these are Windows paths, on whatever system this is tested.
        char[] separators = { '\\', '/' };
        string program;
        if (command[0] == '"')
        {
            var quote = command.IndexOf('"', 1);
            program = quote < 0 ? command[1..] : command[1..quote];
        }
        else
        {
            // A first word without a folder is a name that Windows looks up.
            program = command.Split((char[]?)null, 2)[0];
            if (program.IndexOfAny(separators) >= 0)
            {
                // An unquoted path may hold spaces: Windows tries the text up to each in turn.
                var end = EndOfProgram(command);
                if (end < 0) return true;
                program = command[..end];
                // A quote or a second drive: the ".exe" found belongs to an argument.
                if (program.Contains('"') || program.IndexOf(':') != program.LastIndexOf(':')) return true;
            }
        }
        var name = program[(program.LastIndexOfAny(separators) + 1)..];
        return !name.Equals("sky-feather.exe", StringComparison.OrdinalIgnoreCase);
    }

    // Where the first ".exe" that ends a word ends, or -1.
    private static int EndOfProgram(string command)
    {
        const string extension = ".exe";
        for (var at = command.IndexOf(extension, StringComparison.OrdinalIgnoreCase); at >= 0;
             at = command.IndexOf(extension, at + 1, StringComparison.OrdinalIgnoreCase))
        {
            var end = at + extension.Length;
            if (end == command.Length || char.IsWhiteSpace(command[end])) return end;
        }
        return -1;
    }

    /// <summary>
    /// For the uninstaller: removes the entry only if it starts this copy, another copy's
    /// entry is not ours. Does not throw: a throwing hook ends the uninstall step with an error.
    /// </summary>
    public static void RemoveOwnEntry()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey(RunKey, true);
            if (key?.GetValue(ValueName) is string entry && StartsThisCopy(entry))
                key.DeleteValue(ValueName, false);
        }
        catch (Exception ex)
        {
            Log.Write("AUTOSTART", "Failed to remove the entry on uninstall", ex);
        }
    }

    private static string Executable => Environment.ProcessPath
        ?? throw new InvalidOperationException("Application executable path is unavailable.");

    private static void WriteEntry(RegistryKey key) =>
        key.SetValue(ValueName, $"\"{Executable}\" {AutoStartArgument}", RegistryValueKind.String);

    private static bool StartsThisCopy(string entry) =>
        entry.Contains(Executable, StringComparison.OrdinalIgnoreCase);
}
