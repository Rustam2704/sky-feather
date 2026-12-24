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
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, true)
            ?? throw new InvalidOperationException("Windows startup registry key is unavailable.");
        if (!enabled)
        {
            key.DeleteValue(ValueName, false);
            return;
        }

        WriteEntry(key);
        using var approved = Registry.CurrentUser.OpenSubKey(ApprovedKey, true);
        approved?.DeleteValue(ValueName, false);
    }

    /// <summary>
    /// Points an autostart that is on to this copy, for example after its folder was moved.
    /// Never touches the StartupApproved value, which is Task Manager's switch.
    /// </summary>
    public static void FollowThisCopy()
    {
        if (!IsEnabled()) return;
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, true)
            ?? throw new InvalidOperationException("Windows startup registry key is unavailable.");
        if (key.GetValue(ValueName) is string entry && !StartsThisCopy(entry)) WriteEntry(key);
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
