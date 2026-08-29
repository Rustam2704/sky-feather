namespace SkyFeather;

internal static class PenScreenMapper
{
    public static System.Drawing.Point Map(int x, int y, double maxX, double maxY)
    {
        var screen = System.Windows.Forms.Screen.PrimaryScreen
            ?? System.Windows.Forms.Screen.AllScreens[0];
        var bounds = screen.Bounds;
        return new System.Drawing.Point(
            bounds.Left + (int)Math.Round(
                Math.Clamp(x / maxX, 0, 1) * Math.Max(0, bounds.Width - 1)),
            bounds.Top + (int)Math.Round(
                Math.Clamp(y / maxY, 0, 1) * Math.Max(0, bounds.Height - 1)));
    }
}
