using System.Diagnostics;
using System.Runtime.InteropServices;

namespace SkyFeather;

public static class ActionExecutor
{
    public static void Execute(ActionKind kind, string value)
    {
        switch (kind)
        {
            case ActionKind.Keys: SendChord(value); break;
            case ActionKind.ScreenClip:
                // A user may point this at a specific screenshot app; otherwise
                // fall back to the universal built-in snip.
                if (string.IsNullOrWhiteSpace(value)) ScreenshotService.Capture();
                else StartProgram(value);
                break;
            case ActionKind.RightClick: MouseRightClick(); break;
        }
    }

    // Every action runs in a Task.Run, where an exception would only be an unobserved
    // task error: a missing file, or No in the administrator prompt, is logged here,
    // where the program's name is known.
    // Never the screenshot instead: that is not what the button was given.
    private static void StartProgram(string value)
    {
        try
        {
            // Not our own working directory: that is the installation folder, which an
            // update cannot replace while a program that is still open stands in it.
            using var started = Process.Start(new ProcessStartInfo(value)
            {
                UseShellExecute = true,
                WorkingDirectory = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile)
            });
        }
        catch (Exception ex)
        {
            Log.Write("ACTION", $"Could not start {value}", ex);
        }
    }

    /// <summary>Whether every token of the chord is a known key.</summary>
    public static bool IsValidChord(string chord) => ParseChord(chord) is { Length: > 0 };

    // The keys of the chord, or null when any token is unknown: the chord is then
    // rejected whole. Cut to the known keys, Win+1 would be a lone Win and open
    // the Start menu.
    // An empty token is a missing key (Ctrl++) and unknown too.
    private static ushort[]? ParseChord(string chord)
    {
        var keys = chord.Split('+', StringSplitOptions.TrimEntries).Select(ToVirtualKey).ToArray();
        return keys.Contains((ushort)0) ? null : keys;
    }

    private static void SendChord(string chord)
    {
        if (ParseChord(chord) is not { } keys)
        {
            Log.Write("ACTION", $"Chord \"{chord}\" not sent: it has an unknown key");
            return;
        }
        var input = new List<Input>();
        foreach (var key in keys) input.Add(Key(key, false));
        foreach (var key in keys.Reverse()) input.Add(Key(key, true));
        if (input.Count > 0) SendInput((uint)input.Count, input.ToArray(), Marshal.SizeOf<Input>());
    }

    private static ushort ToVirtualKey(string value)
    {
        value = value.ToUpperInvariant();
        if (value.Length == 1 && value[0] is (>= 'A' and <= 'Z') or (>= '0' and <= '9')) return value[0];
        // "D1" is how earlier versions saved the digit keys.
        if (value.Length == 2 && value[0] == 'D' && value[1] is >= '0' and <= '9') return value[1];
        if (value.StartsWith('F') && int.TryParse(value.AsSpan(1), out var function) && function is >= 1 and <= 24)
            return (ushort)(0x70 + function - 1);
        if (value.StartsWith("NUM") && value.Length == 4 && char.IsDigit(value[3])) return (ushort)(0x60 + value[3] - '0');
        return value switch
        {
            "CTRL" => 0x11, "SHIFT" => 0x10, "ALT" => 0x12, "WIN" or "WINDOWS" => 0x5B,
            "ESC" => 0x1B, "TAB" => 0x09, "ENTER" or "RETURN" => 0x0D, "SPACE" => 0x20,
            "DELETE" => 0x2E, "BACKSPACE" => 0x08, "INSERT" => 0x2D,
            "HOME" => 0x24, "END" => 0x23, "PAGEUP" => 0x21, "PAGEDOWN" => 0x22,
            "LEFT" => 0x25, "UP" => 0x26, "RIGHT" => 0x27, "DOWN" => 0x28,
            "OEM_PLUS" => 0xBB, "OEM_MINUS" => 0xBD, "OEM_COMMA" => 0xBC, "OEM_PERIOD" => 0xBE,
            "PLUS" or "=" => 0xBB, "-" => 0xBD, "," => 0xBC, "." => 0xBE,
            // The other punctuation keys, by US position; the OEM names are how
            // earlier versions saved them.
            ";" or "OEM1" or "OEMSEMICOLON" => 0xBA, "/" or "OEM2" or "OEMQUESTION" => 0xBF,
            "`" or "OEM3" or "OEMTILDE" => 0xC0, "[" or "OEM4" or "OEMOPENBRACKETS" => 0xDB,
            "\\" or "OEM5" or "OEMPIPE" => 0xDC, "]" or "OEM6" or "OEMCLOSEBRACKETS" => 0xDD,
            "'" or "OEM7" or "OEMQUOTES" => 0xDE, "PRINT" => 0x2C, "DECIMAL" => 0x6E,
            "NUM_ADD" => 0x6B, "NUM_SUBTRACT" => 0x6D, "NUM_MULTIPLY" => 0x6A, "NUM_DIVIDE" => 0x6F,
            _ => 0
        };
    }
    private const uint KeyExtended = 0x0001, KeyUp = 0x0002;
    private const uint MapVkToScanCode = 0;

    // Arrows, Home, End and the like share their scan codes with the number pad; only the extended
    // flag tells them apart. Without it, with Num Lock on, Windows drops the Shift held with them.
    private static bool IsExtendedKey(ushort key) => key is (>= 0x21 and <= 0x28) // Page Up .. Down arrow
        or 0x2C or 0x2D or 0x2E // Print Screen, Insert, Delete
        or 0x5B or 0x5C or 0x5D // Win keys, Apps
        or 0x6F or 0x90 // Divide, Num Lock
        or 0xA3 or 0xA5; // right Ctrl, right Alt

    private static Input Key(ushort key, bool up) => new()
    {
        Type = 1,
        Union = new InputUnion
        {
            Keyboard = new KeyboardInput
            {
                VirtualKey = key,
                Scan = (ushort)MapVirtualKey(key, MapVkToScanCode),
                Flags = (up ? KeyUp : 0) | (IsExtendedKey(key) ? KeyExtended : 0)
            }
        }
    };

    private const int SwapButtonMetric = 23;
    private const uint LeftDown = 0x0002, LeftUp = 0x0004, RightDown = 0x0008, RightUp = 0x0010;

    private static void MouseRightClick()
    {
        // SendInput names the physical button: with swapped buttons the "right" click is the left one.
        var swapped = GetSystemMetrics(SwapButtonMetric) != 0;
        var inputs = new[]
        {
            new Input { Type = 0, Union = new InputUnion { Mouse = new MouseInput { Flags = swapped ? LeftDown : RightDown } } },
            new Input { Type = 0, Union = new InputUnion { Mouse = new MouseInput { Flags = swapped ? LeftUp : RightUp } } }
        };
        SendInput(2, inputs, Marshal.SizeOf<Input>());
    }

    [StructLayout(LayoutKind.Sequential)] private struct Input { public uint Type; public InputUnion Union; }
    [StructLayout(LayoutKind.Explicit)] private struct InputUnion { [FieldOffset(0)] public MouseInput Mouse; [FieldOffset(0)] public KeyboardInput Keyboard; }
    [StructLayout(LayoutKind.Sequential)] private struct MouseInput { public int X, Y; public uint MouseData, Flags, Time; public IntPtr ExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] private struct KeyboardInput { public ushort VirtualKey, Scan; public uint Flags, Time; public IntPtr ExtraInfo; }
    [DllImport("user32.dll", SetLastError = true)] private static extern uint SendInput(uint count, Input[] inputs, int size);
    [DllImport("user32.dll")] private static extern uint MapVirtualKey(uint code, uint mapType);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int index);
}
