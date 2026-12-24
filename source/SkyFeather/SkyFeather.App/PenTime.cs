namespace SkyFeather;

/// <summary>
/// When a pen event happened, as opposed to when it is handled: pen reports wait while their thread is busy.
/// Such a time is the creation time of the event's window message (GetMessageTime), in milliseconds since the
/// system started, in 32 bits. It wraps after 49.7 days, so two times are compared only by their wrapped
/// difference, never as numbers.
/// </summary>
internal static class PenTime
{
    private const int BounceMs = 100;

    // The same counter as GetMessageTime, through .NET 10 only: from .NET 11 Environment.TickCount leaves out
    // the time asleep, and GetTickCount is needed here.
    public static int Now => Environment.TickCount;

    // Against a bouncing contact only: a quick second click comes 200 to 300 ms after the first and must count.
    // Both signs, because after more than 24.8 days without a press the wrapped difference is negative and that
    // press must count. Null is no press yet, never a bounce.
    public static bool IsBounce(int? last, int press) => last is { } before && unchecked(press - before) is > -BounceMs and < BounceMs;

    public static bool IsAfter(int time, int other) => unchecked(time - other) > 0;

    public static int Since(int time) => unchecked(Now - time);
}
