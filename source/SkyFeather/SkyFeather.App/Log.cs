using System.Text;

namespace SkyFeather;

internal static class Log
{
    private static readonly object Sync = new();
    private static string DirectoryPath => AppPaths.LogDirectory;
    internal static string CurrentPath => Path.Combine(DirectoryPath, "sky-feather.log");

    internal static void Write(string source, string message, Exception? exception = null)
    {
        try
        {
            lock (Sync)
            {
                Directory.CreateDirectory(DirectoryPath);
                // A rotation that fails (a held or read-only file) must not cost the line, or the log
                // would stop for good: the line goes into the file as it is, the next call tries again.
                try
                {
                    if (File.Exists(CurrentPath) && new FileInfo(CurrentPath).Length > 2_000_000)
                        File.Move(CurrentPath, Path.Combine(DirectoryPath, "sky-feather.previous.log"), true);
                }
                catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { }
                var line = new StringBuilder()
                    .Append(DateTimeOffset.Now.ToString("O"))
                    .Append(" [").Append(source).Append("] ").Append(message);
                if (exception is not null) line.Append(" | ").Append(exception);
                File.AppendAllText(CurrentPath, line.AppendLine().ToString());
            }
        }
        catch { }
    }
}
