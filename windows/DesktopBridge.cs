using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;

namespace KitsuneKiller;

// Only the child process's inherited pipes carry commands. There is no listener.
sealed class DesktopBridge(int parentId) : IDisposable
{
    static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);
    readonly StreamWriter output = new(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
    string lastState = "";

    [DllImport("user32.dll")]
    static extern bool AllowSetForegroundWindow(int processId);

    public static DesktopBridge? Open(string[] args) =>
        Console.IsInputRedirected && Console.IsOutputRedirected && args.Length == 2 &&
        int.TryParse(args[1], out var pid) && pid > 0 ? new(pid) : null;

    public void Show()
    {
        AllowSetForegroundWindow(parentId);
        Send(new { type = "show" });
    }

    public void Error(string message) => Send(new { type = "error", message });
    public void Closing() => Send(new { type = "closing" });

    public void Start(TrayApp app, Core core, KitsuneForm kit, StatusForm panel)
    {
        var ui = SynchronizationContext.Current!;
        void Report()
        {
            var (title, detail, _) = panel.GetStatus();
            var state = new {
                vpn = kit.GetView(),
                proxy = new {
                    configured = core.Config.IsComplete,
                    active = core.Enabled,
                    ready = core.Enabled && core.VerdictOK,
                    busy = core.Busy,
                    title,
                    detail = string.IsNullOrEmpty(core.Message) ? detail : core.Message
                }
            };
            var line = JsonSerializer.Serialize(new { type = "state", state }, Json);
            if (line == lastState) return;
            lastState = line;
            Write(line);
        }

        core.Changed += Report;
        kit.Changed += Report;
        Report();

        async void Dispatch(string line)
        {
            try {
                using var json = JsonDocument.Parse(line);
                var command = json.RootElement;
                switch (command.GetProperty("type").GetString()) {
                    case "vpn_toggle": await kit.Toggle(); break;
                    case "select_file":
                        kit.SelectFile(command.GetProperty("slot").GetInt32(), command.GetProperty("path").GetString() ?? "");
                        break;
                    case "proxy_toggle":
                        if (core.Config.IsComplete) await core.Toggle();
                        else app.ShowSettings();
                        break;
                    case "proxy_settings": app.ShowSettings(); break;
                    case "proxy_status": panel.ShowNearTray(); break;
                    case "journal": Send(new { type = "journal", entries = ReadJournal() }); break;
                    case "quit": app.Quit(); break;
                    default: Error("Команда не поддерживается."); break;
                }
            } catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or
                InvalidOperationException or JsonException or KeyNotFoundException or ArgumentException) {
                Error(ex.Message);
            }
        }

        _ = Task.Run(async () => {
            try {
                using var input = new StreamReader(Console.OpenStandardInput(), Encoding.UTF8);
                while (await input.ReadLineAsync() is { } line)
                    ui.Post(_ => Dispatch(line), null);
            } catch (IOException) { }
            finally {
                // A lost UI can never leave its VPN worker and system proxy running indefinitely.
                ui.Post(_ => app.Quit(), null);
            }
        });
    }

    static string[] ReadJournal()
    {
        try {
            using var log = new FileStream(Paths.LogFile, FileMode.Open, FileAccess.Read, FileShare.ReadWrite);
            var offset = Math.Max(0, log.Length - 48 * 1024);
            log.Seek(offset, SeekOrigin.Begin);
            using var reader = new StreamReader(log, Encoding.UTF8);
            if (offset > 0) reader.ReadLine();
            return reader.ReadToEnd().Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                .TakeLast(100).Reverse().ToArray();
        } catch (FileNotFoundException) {
            return [];
        }
    }

    void Send<T>(T message) => Write(JsonSerializer.Serialize(message, Json));

    void Write(string line)
    {
        try { output.WriteLine(line); }
        catch (IOException) { }
    }

    public void Dispose()
    {
        try { output.Dispose(); }
        catch (IOException) { }
    }
}
