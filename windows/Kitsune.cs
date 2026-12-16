using System.Diagnostics;
using System.Net;
using System.Net.NetworkInformation;
using System.Security.Cryptography;
using System.Text.Json;

namespace KitsuneKiller;

sealed record KitFiles(string Config, string Client, string Profile, string Digest)
{
    static string Settings => Path.Combine(Paths.Dir, "kitsune.json");
    public static string Profiles => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "Kitsune", "profiles");
    public static string Hash(string path) { using var f = File.OpenRead(path); return Convert.ToHexString(SHA256.HashData(f)); }

    public static KitFiles Load()
    {
        try {
            if (File.Exists(Settings) && JsonSerializer.Deserialize<KitFiles>(File.ReadAllText(Settings)) is {} saved)
                return saved;
        } catch (Exception ex) when (ex is IOException or JsonException or UnauthorizedAccessException) { }
        var profiles = Directory.Exists(Profiles) ? Directory.GetFiles(Profiles, "*.json") : [];
        return new("", "", profiles.Length == 1 ? profiles[0] : "", "");
    }

    public void Save() => File.WriteAllText(Settings, JsonSerializer.Serialize(this));

    public void Validate()
    {
        if (!File.Exists(Config) || !File.Exists(Client) || !File.Exists(Profile))
            throw new InvalidOperationException("Выберите конфигурацию SSH, клиент и профиль.");
        if (!Path.GetFileName(Client).Equals("kitsune.exe", StringComparison.OrdinalIgnoreCase) || Hash(Client) != Digest)
            throw new InvalidOperationException("Клиент изменился. Выберите доверенный kitsune.exe ещё раз.");
        using var doc = JsonDocument.Parse(File.ReadAllBytes(Profile));
        if (!doc.RootElement.TryGetProperty("server", out var server) || server.GetString() != "127.0.0.1:18443")
            throw new InvalidOperationException("В Kitsune сохраните адрес сервера 127.0.0.1:18443.");
    }
}

static class KitSession
{
    internal static bool Adapter() => NetworkInterface.GetAllNetworkInterfaces().Any(n =>
        n.Name.Equals("Kitsune", StringComparison.OrdinalIgnoreCase) && n.OperationalStatus == OperationalStatus.Up);
    internal static bool Connected() => Adapter() && IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpConnections()
        .Any(c => c.State == TcpState.Established && c.RemoteEndPoint.Equals(new IPEndPoint(IPAddress.Loopback, 18443)));

    // Only the VPN child requires elevation. Do not start the proxy or read SSH keys here.
    internal static int Run(string[] args)
    {
        try {
            if (args.Length != 7 || !Guid.TryParseExact(args[3], "N", out _)) return 10;
            using var parent = Process.GetProcessById(int.Parse(args[1]));
            using var relay = Process.GetProcessById(int.Parse(args[2]));
            if (!string.Equals(parent.MainModule?.FileName, Environment.ProcessPath, StringComparison.OrdinalIgnoreCase)
                || !string.Equals(relay.MainModule?.FileName, Path.Combine(Environment.SystemDirectory,"OpenSSH","ssh.exe"), StringComparison.OrdinalIgnoreCase))
                return 10;
            using var stop = EventWaitHandle.OpenExisting("ProxyTunnel-" + args[3]);
            if (stop.WaitOne(0) || parent.HasExited || relay.HasExited || Adapter()) return 11;
            string client = args[4], profile = args[5];
            if (!Path.GetFileName(client).Equals("kitsune.exe", StringComparison.OrdinalIgnoreCase)
                || KitFiles.Hash(client) != args[6] || !Path.IsPathFullyQualified(client)
                || !Path.IsPathFullyQualified(profile) || Path.GetExtension(profile) != ".json") return 12;
            var psi = new ProcessStartInfo(client) {
                WorkingDirectory = Path.GetDirectoryName(client)!, UseShellExecute = false,
                RedirectStandardInput = true, CreateNoWindow = true,
                ArgumentList = { "client", "-config", profile, "-watch-stdin" }
            };
            using var vpn = Process.Start(psi)!;
            while (!vpn.HasExited && !stop.WaitOne(300) && !parent.HasExited && !relay.HasExited) { }
            if (vpn.HasExited) return 13;
            vpn.StandardInput.Close();
            vpn.WaitForExit();
            return 0;
        } catch { return 14; }
    }
}

sealed class KitConnection
{
    Process? ssh, worker;
    EventWaitHandle? stop;
    public bool Active => ssh != null;
    string error = "";
    public string Stage { get; private set; } = "";
    public bool Ready { get; private set; }
    public bool Stopping { get; private set; }
    public bool Forwarding => worker != null && !Stopping;

    internal static string Describe(string message) => message switch {
        var s when s.Contains("Permission denied") => "SSH отклонил ключ. Проверьте доступ и ssh-agent.",
        var s when s.Contains("Host key verification failed") => "Ключ сервера не совпал. Проверьте файл известных узлов.",
        var s when s.Contains("timed out") => "Личный сервер не ответил. Проверьте подключение.",
        var s when s.Contains("Address already in use") => "Порт 18443 уже занят. Закройте старый запуск.",
        var s when s.Contains("configuration file") => "Проверьте выбранный файл SSH.",
        _ => ""
    };

    internal static string ForwardHost(string config)
    {
        string? host = null;
        foreach (var line in File.ReadLines(config)) {
            var parts = line.Split('#', 2)[0].Split(new[] {' ', '\t', '='}, StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length < 2) continue;
            if (parts[0].Equals("Host", StringComparison.OrdinalIgnoreCase))
                host = parts.Length == 2 ? parts[1] : null;
            if (parts[0].Equals("Match", StringComparison.OrdinalIgnoreCase)) host = null;
            if (parts[0].Equals("LocalForward", StringComparison.OrdinalIgnoreCase) &&
                parts[1] == "127.0.0.1:18443" && host != null &&
                System.Text.RegularExpressions.Regex.IsMatch(host, @"^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$"))
                return host;
        }
        throw new InvalidOperationException("В конфигурации SSH не найден сервер с перенаправлением на 127.0.0.1:18443.");
    }

    public async Task Start(KitFiles files, Action refresh)
    {
        files.Validate();
        if (Active || KitSession.Adapter() || Process.GetProcessesByName("kitsune").Length != 0)
            throw new InvalidOperationException("Отключите текущую сессию Kitsune перед запуском.");
        if (IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners().Any(e => e.Port == 18443))
            throw new InvalidOperationException("Порт 18443 занят. Закройте старое окно запуска.");
        string host = ForwardHost(files.Config);
        string exe = Path.Combine(Environment.SystemDirectory, "OpenSSH", "ssh.exe");
        if (!File.Exists(exe)) throw new InvalidOperationException("Установите компонент Windows «Клиент OpenSSH».");
        var psi = new ProcessStartInfo(exe) {
            WorkingDirectory = Path.GetDirectoryName(files.Config)!, UseShellExecute = false,
            RedirectStandardInput = true, RedirectStandardOutput = true,
            RedirectStandardError = true, CreateNoWindow = true,
            ArgumentList = { "-v", "-F", files.Config, "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-N", "-T", host }
        };
        var listening = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        error = "";
        var child = new Process { StartInfo = psi };
        child.ErrorDataReceived += (_, e) => {
            if (e.Data is not string line) { listening.TrySetResult(false); return; }
            if (line.Contains("Local forwarding listening on 127.0.0.1 port 18443")) listening.TrySetResult(true);
            if (Describe(line) is { Length: > 0 } why) error = why;
        };
        Stage = "Подключаемся к серверу";
        child.Start();
        ssh = child;
        child.StandardInput.Close();
        child.BeginOutputReadLine();
        child.BeginErrorReadLine();
        refresh();
        if (!await listening.Task.WaitAsync(TimeSpan.FromSeconds(35)) || child.HasExited)
            throw new InvalidOperationException(error.Length > 0 ? error : "SSH не открыл порт. Проверьте ключ и конфигурацию.");
        Stage = "Подтвердите запуск VPN";
        refresh();
        var id = Guid.NewGuid().ToString("N");
        stop = new(false, EventResetMode.ManualReset, "ProxyTunnel-" + id);
        var elevated = new ProcessStartInfo(Environment.ProcessPath!) {
            UseShellExecute = true, Verb = "runas", WindowStyle = ProcessWindowStyle.Hidden,
            ArgumentList = { "--kitsune-session", Environment.ProcessId.ToString(), child.Id.ToString(),
                id, files.Client, files.Profile, files.Digest }
        };
        worker = Process.Start(elevated) ?? throw new InvalidOperationException("Не удалось запустить Kitsune.");
        Stage = "Ждём сеть Kitsune";
        for (int i = 0; i < 80; i++) {
            await Task.Delay(500);
            Check();
            if (Ready) return;
        }
        throw new TimeoutException();
    }

    public void Check()
    {
        if (ssh == null || worker == null || Stopping) return;
        if (ssh.HasExited) throw new InvalidOperationException("Связь с личным сервером прервалась.");
        if (worker.HasExited) throw new InvalidOperationException($"Kitsune завершился. Проверьте клиент и профиль (код {worker.ExitCode}).");
        Ready = KitSession.Connected();
        Stage = Ready ? "Kitsune подключён" : "Ждём сеть Kitsune";
    }

    public void SignalStop()
    {
        stop?.Set();
        if (worker == null) CloseRelay();
    }

    void CloseRelay()
    {
        if (ssh == null) return;
        try { if (!ssh.HasExited) ssh.Kill(true); }
        catch (InvalidOperationException) { }
        catch (System.ComponentModel.Win32Exception) { if (!ssh.HasExited) ssh.Kill(); }
        ssh.Dispose();
        ssh = null;
    }

    public async Task Stop()
    {
        Stopping = true;
        Ready = false;
        Stage = "Отключаем Kitsune";
        SignalStop();
        if (worker != null) {
            await worker.WaitForExitAsync();
            worker.Dispose();
            worker = null;
        }
        stop?.Dispose();
        stop = null;
        CloseRelay();
        Stopping = false;
        Stage = "";
    }
}
