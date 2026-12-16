// Логика Windows-версии: включение туннеля, проверки, настройка сервера, доступ к серверу.
// Повторяет Model.swift версии для Mac. Все изменения состояния — на потоке окна; Changed зовёт перерисовку.
using Renci.SshNet;

namespace KitsuneKiller;

public sealed class Step
{
    public string Title = "";
    public bool? Ok;          // null — ещё идёт или не начат
    public bool Running;
    public string Detail = "";
    public Step(string t) { Title = t; }
}

public enum AccessState { Idle, Checking, Key, NeedPassword, Failed }

public sealed class Core
{
    readonly SynchronizationContext ui;
    public event Action? Changed;
    public void Fire() => ui.Post(_ => Changed?.Invoke(), null);

    public Config Config = Config.Load();
    public readonly Tunnel Tunnel = new();
    public readonly PacServer Pac = new();

    // окошко значка
    public bool Enabled;            // при запуске — выключен; включают нажатием на карточку
    public bool Busy, Checking, VerdictOK;
    public string Message = "";
    public DateTime? CheckedAt;
    public List<Step> Steps = new();
    public bool ForeignPac;
    bool announceOn;
    bool lastTunnelRunning;
    int serviceGeneration;
    static readonly TimeSpan HealthInterval = TimeSpan.FromSeconds(30);
    public const string RestartHint = "Если приложения или терминалы уже открыты, закройте их и откройте снова.";

    // настройка сервера
    public AccessState Access = AccessState.Idle;
    public string AccessText = "";
    public List<Step> SetupSteps = new();
    public bool SetupBusy, SetupDone;
    int probeGen;

    // доступ к серверу
    public bool AccessBusy;
    public bool? KeyStable;
    public string KeyCheckedHow = "";   // «проверено при настройке» / «проверено при открытии настроек»; пусто — кнопкой, 3 из 3
    public bool? PasswordLogin;
    public bool KeyDenied;
    public string AccessNote = "";
    bool adminIsRoot = true;

    // Порядок в панели: туннель, выход, Claude Code, codex и gemini (каждый — если включён и есть), сайты из списка.
    public static readonly string[] TunnelSteps = { "Туннель подключён", "Выход через туннель" };
    const string ClaudeStep = "Claude Code → туннель";
    const string SitesStep = "Сайты из списка → туннель";

    public Core()
    {
        ui = SynchronizationContext.Current ?? new SynchronizationContext();
        var timer = new System.Windows.Forms.Timer { Interval = 2000 };
        timer.Tick += async (_, _) =>
        {
            if (!Enabled) return;
            var running = Tunnel.Running;
            if (!running && lastTunnelRunning)
            {
                serviceGeneration++;
                VerdictOK = false;
                CheckedAt = null;
                Steps.Clear();
                Fire();
            }
            lastTunnelRunning = running;
            if (running && !Busy && (CheckedAt == null || DateTime.Now - CheckedAt >= HealthInterval))
                await Refresh(quiet: true);
        };
        timer.Start();
    }

    // MARK: туннель и системные настройки

    /// Туннель выключен — гасит его и снимает настройки (в том числе оставшиеся после аварийного закрытия).
    public async Task StartServices(bool refreshPac = true)
    {
        serviceGeneration++;
        lastTunnelRunning = false;
        VerdictOK = false;
        CheckedAt = null;
        Steps.Clear();
        Tunnel.Stop();
        if (!(Config.IsComplete && Enabled))
        {
            Pac.Stop();
            RemoveSystem();
            Fire();
            return;
        }
        Pac.Start(Config.PacPort, Config.PacText());
        Tunnel.Start(Config);
        var e = ApplySystem(refreshPac);
        if (e != null) Message = e;
        Fire();
        await Task.Delay(3000);
        await Refresh();
    }

    public async Task Toggle()
    {
        if (!Config.IsComplete || Busy) return;
        Enabled = !Enabled;
        announceOn = Enabled;
        Message = Enabled ? "" : RestartHint;
        Fire();
        await StartServices();
    }

    public async Task Reconnect()
    {
        if (Busy || !Enabled) return;
        Message = "Переподключаю туннель…";
        Fire();
        await StartServices(refreshPac: false);
        Message = "";
        Fire();
    }

    public void Apply(Config c)
    {
        // галочки сохраняются сразу, не через «Сохранить»: из черновика их не берём
        c.ClaudeCode = Config.ClaudeCode; c.CodexCLI = Config.CodexCLI; c.GeminiCLI = Config.GeminiCLI;
        c.SeenDefaults = Config.SeenDefaults;
        Config = c;
        try { c.Save(); } catch (Exception e) { Message = "Настройки не сохранились: " + e.Message; }
        _ = StartServices();
    }

    string? ApplySystem(bool refreshPac)
    {
        if (Integrations(on: true) is { } e) return e;
        var (foreign, error) = SystemProxy.Apply(Config.PacBase, refreshPac);
        ForeignPac = foreign;
        return error;
    }

    /// Claude Code, codex и gemini — по галочкам. on — туннель включён: адрес прокси для них записан.
    /// Вызывается при каждой проверке — восстанавливает стёртое.
    string? Integrations(bool on)
    {
        var errors = new List<string>();
        var cc = ClaudeSettings.Proxy();
        if (on && Config.ClaudeCode)
        {
            if (cc != Config.ProxyUrl)
            {
                try { ClaudeSettings.Set(Config.ProxyUrl, Config.HostT); announceOn = true; }
                catch (Exception e) { errors.Add(e.Message); }
            }
        }
        else if (cc == Config.ProxyUrl)
        {
            try { ClaudeSettings.Set(null, Config.HostT); } catch { }
        }
        try { CliProxy.Install(Config); }
        catch (Exception e) { errors.Add("Терминал: не удалось записать настройки — " + e.Message); }
        CliProxy.SetState(on && (Config.CodexCLI || Config.GeminiCLI) ? Config.ProxyUrl : null);
        return errors.Count > 0 ? string.Join("; ", errors) : null;
    }

    /// Галочки «что через туннель»: действуют сразу, туннель не переподключается.
    public async Task SetToggle(Action<Config> change)
    {
        change(Config);
        try { Config.Save(); } catch (Exception e) { Message = "Настройки не сохранились: " + e.Message; }
        if (Integrations(on: Enabled && Config.IsComplete) is { } err) Message = err;
        Fire();
        await Refresh();
    }

    void RemoveSystem()
    {
        try { if (ClaudeSettings.Proxy() == Config.ProxyUrl) ClaudeSettings.Set(null, Config.HostT); } catch { }
        CliProxy.SetState(null);
        SystemProxy.Remove(Config.PacBase);
    }

    /// При выходе из программы — снять всё.
    public void Shutdown()
    {
        Tunnel.Stop();
        Pac.Stop();
        RemoveSystem();
    }

    // MARK: проверки

    public async Task Refresh(bool quiet = false)
    {
        if (Busy) return;
        if (!(Config.IsComplete && Enabled)) { Steps.Clear(); VerdictOK = false; Fire(); return; }
        var generation = serviceGeneration;
        Busy = true;
        Checking = !quiet;
        Fire();
        var e = ApplySystem(false);
        if (e != null) Message = e;
        var c = Config.Clone();
        var cliNames = new List<string>();
        if (c.CodexCLI && CliProxy.Detected("codex")) cliNames.Add("codex");
        if (c.GeminiCLI && CliProxy.Detected("gemini")) cliNames.Add("gemini");
        var cliWhat = string.Join(" и ", cliNames);
        var titles = TunnelSteps.ToList();
        if (c.ClaudeCode) titles.Add(ClaudeStep);
        if (cliNames.Count > 0) titles.Add(string.Join(" и ", cliNames.Select(n => n == "codex" ? "Codex" : "Gemini")) + " в терминале → туннель");
        titles.Add(SitesStep);
        var work = titles.Select(t => new Step(t)).ToList();
        var i = 0;

        var running = Tunnel.Running;
        work[i].Ok = running;
        work[i].Detail = running ? "" : (Tunnel.LastError.Length > 0 ? Tunnel.LastError : "подключаюсь…");
        i++;

        var (ip, loc) = running ? await Net.Trace(c.ProxyUrl) : ("", "");
        (work[i].Ok, work[i].Detail) = Net.CheckExit(ip, loc);
        i++;

        if (c.ClaudeCode)
        {
            var cc = ClaudeSettings.Proxy();
            work[i].Ok = cc == c.ProxyUrl;
            work[i].Detail = cc == c.ProxyUrl ? "в терминале и в VS Code, целиком. Прокси в ~/.claude/settings.json"
                                              : "прокси не задан — Claude Code пойдёт мимо туннеля";
            i++;
        }

        // codex и gemini в терминале: обёртки, их папка первой в PATH и адрес прокси для них.
        if (cliNames.Count > 0)
        {
            var installed = CliProxy.Installed(c);
            var state = CliProxy.State() == c.ProxyUrl;
            work[i].Ok = installed && state;
            work[i].Detail = !installed ? $"обёрток нет в PATH — {cliWhat} пойдут напрямую"
                : !state ? $"адрес прокси для терминала не записан — {cliWhat} пойдут напрямую"
                : "целиком, в окнах терминала, открытых после включения: cmd, PowerShell, Git Bash, терминал VS Code";
            i++;
        }

        var ours = SystemProxy.IsOurs(c.PacBase);
        var served = (await Net.Get(c.PacBase)).Contains($"PROXY 127.0.0.1:{c.LocalPort}");
        var domains = c.CleanDomains();
        var conflict = ours && served && SystemProxy.ManualProxyOn() &&
            !await Task.Run(() => SystemProxy.RoutesThroughTunnel(domains, c.ProxyUrl));
        work[i].Ok = ours && served && !conflict;
        if (!ours)
            work[i].Detail = ForeignPac ? "В Windows уже стоит другой PAC — программа его не трогает"
                                        : "Windows не применяет PAC туннеля";
        else if (!served)
            work[i].Detail = Pac.Error.Length > 0 ? Pac.Error : "PAC не раздаётся — эти сайты не откроются";
        else if (conflict)
            work[i].Detail = "Системный прокси Windows мешает применить список сайтов туннеля.";
        else
        {
            var shown = string.Join(", ", domains.Take(3)) + (domains.Count > 3 ? $" и ещё {domains.Count - 3}" : "");
            work[i].Detail = $"в браузере и приложении Claude: {shown}. Остальное — напрямую; изменить — Настройки → «Маршрутизация»";
        }

        if (generation != serviceGeneration || !Enabled)
        {
            Checking = false;
            Busy = false;
            Fire();
            return;
        }
        if (!Tunnel.Running)
        {
            work[0].Ok = false;
            work[0].Detail = Tunnel.LastError.Length > 0 ? Tunnel.LastError : "ожидаю подключения";
        }
        if (!work.All(s => s.Ok == true))
        {
            foreach (var failed in work.Where(s => s.Ok == false))
            {
                if (!quiet || !Steps.Any(previous => previous.Title == failed.Title && previous.Ok == false && previous.Detail == failed.Detail))
                    Log.Append($"проверка: {failed.Title} — {failed.Detail}");
            }
        }

        Steps = work;
        VerdictOK = work.All(s => s.Ok == true);
        CheckedAt = DateTime.Now;
        if (announceOn && VerdictOK && e == null)
        {
            announceOn = false;
            Message = RestartHint;
        }
        Checking = false;
        Busy = false;
        Fire();
    }

    // MARK: настройка сервера

    /// Фоновая проверка: пускает ли сервер админа по ключу. Тот же вход читает, включён ли вход по паролю.
    public async Task ProbeAccess(Config c)
    {
        var gen = ++probeGen;
        if (c.HostT.Length == 0) { Access = AccessState.Idle; Fire(); return; }
        Access = AccessState.Checking;
        Fire();
        var r = await Task.Run(() =>
        {
            try
            {
                using var cl = Ssh.Connect(c, c.AdminT, null, null);
                var p = Ssh.ProbeOn(cl);
                bool? pw = p is Probe.Root or Probe.Sudo ? Ssh.PasswordEnabled(cl, p == Probe.Root) : null;
                return (p, pw, "");
            }
            catch (Exception e) { return (Ssh.Classify(e), (bool?)null, Ssh.Explain(e)); }
        });
        if (gen != probeGen) return;   // адрес успели поменять
        var (probe, pwOn, err) = r;
        switch (probe)
        {
            case Probe.Root:
            case Probe.Sudo:
                Access = AccessState.Key;
                AccessText = $"Ваш ключ подходит ({c.AdminT}{(probe == Probe.Sudo ? ", через sudo" : "")}) — пароль не нужен.";
                break;
            case Probe.NoSudo:
                Access = AccessState.Failed;
                AccessText = $"{c.AdminT} входит по ключу, но без sudo без пароля. Укажите логин root.";
                break;
            case Probe.Denied:
                Access = AccessState.NeedPassword;
                AccessText = "Вашего ключа на сервере нет — войдите логином и паролем от сервера.";
                break;
            default:
                Access = AccessState.Failed;
                AccessText = err;
                break;
        }
        // Это настроенный сервер — тот же результат идёт в «Доступ к серверу».
        if (c.HostT == Config.HostT && c.AdminT == Config.AdminT && !AccessBusy)
        {
            if (probe is Probe.Root or Probe.Sudo)
            {
                adminIsRoot = probe == Probe.Root;
                if (!(KeyStable == true && KeyCheckedHow.Length == 0))
                {
                    KeyStable = true;
                    KeyCheckedHow = "проверено при открытии настроек";
                }
                KeyDenied = false;
                if (pwOn != null) PasswordLogin = pwOn;
            }
            else if (probe == Probe.Denied)
            {
                KeyStable = false;
                KeyCheckedHow = "";
                KeyDenied = true;
            }
        }
        Fire();
    }

    void SetupStep(int i, bool ok, string detail = "", bool next = true)
    {
        ui.Post(_ =>
        {
            SetupSteps[i].Ok = ok;
            SetupSteps[i].Running = false;
            SetupSteps[i].Detail = detail;
            if (ok && next && i + 1 < SetupSteps.Count) SetupSteps[i + 1].Running = true;
            Changed?.Invoke();
        }, null);
    }

    /// Всё за один проход: ключ туннеля → вход админом (сначала по ключу; пароль — только если ключа нет)
    /// → скрипт сервера → по желанию ключ входа для админа → сохранить → туннель отвечает.
    /// Команды идут через одно подключение: на сервере может стоять ограничение частоты подключений.
    public async Task SetupServer(Config draft, string password, bool makeAdminKey)
    {
        if (SetupBusy) return;
        SetupBusy = true;
        SetupDone = false;
        var c = draft.Clone();
        c.Host = c.HostT;
        var admin = c.AdminT;
        var wantAdminKey = makeAdminKey && password.Length > 0;
        var titles = new List<string> { "Ключ туннеля", "Вход на сервер", "Прокси на сервере" };
        if (wantAdminKey) titles.Add("Ключ для входа на сервер");
        titles.Add("Туннель работает");
        var last = titles.Count - 1;
        SetupSteps = titles.Select(t => new Step(t)).ToList();
        SetupSteps[0].Running = true;
        Fire();
        var skipKey = Access == AccessState.NeedPassword && password.Length > 0;

        var result = await Task.Run<(bool ok, bool byPassword, bool keyWorks, bool? pw)>(() =>
        {
            var e0 = Keys.Ensure(Paths.TunnelKey, "proxy-tunnel");
            var pub = Keys.Public(Paths.TunnelKey);
            if (e0 != null || pub == null) { SetupStep(0, false, "Не создан: " + (e0 ?? "нет открытого ключа")); return (false, false, false, null); }
            SetupStep(0, true, Paths.TunnelKey);

            SshClient? cl = null;
            var byPassword = false;
            try
            {
                if (!skipKey)
                {
                    try { cl = Ssh.Connect(c, admin, null, null); }
                    catch (Exception e) when (Ssh.Classify(e) == Probe.Denied && password.Length > 0) { cl = null; }
                }
                if (cl == null)
                {
                    if (password.Length == 0)
                    {
                        ui.Post(_ => { Access = AccessState.NeedPassword; AccessText = "Вашего ключа на сервере нет — войдите логином и паролем от сервера."; }, null);
                        SetupStep(1, false, $"Ключа для {admin} на сервере нет — введите пароль.");
                        return (false, false, false, null);
                    }
                    cl = Ssh.Connect(c, admin, password, null);
                    byPassword = true;
                }
            }
            catch (Exception e)
            {
                SetupStep(1, false, Ssh.Classify(e) == Probe.Denied && password.Length > 0 ? "Пароль не подошёл." : Ssh.Explain(e));
                return (false, false, false, null);
            }

            using (cl)
            {
                var p = Ssh.ProbeOn(cl);
                if (p == Probe.NoSudo)
                {
                    SetupStep(1, false, $"{admin} вошёл, но без sudo без пароля. Войдите под root.");
                    return (false, byPassword, false, null);
                }
                var root = p == Probe.Root;
                adminIsRoot = root;
                SetupStep(1, true, $"{admin} {(byPassword ? "по паролю" : "по ключу")}{(root ? "" : ", через sudo")}");

                var e2 = Ssh.RunScript(cl, "setup", root, Ssh.ScriptEnv(c, pub), "сервер готов");
                if (e2 != null) { SetupStep(2, false, e2); return (false, byPassword, false, null); }
                SetupStep(2, true, $"tinyproxy на 127.0.0.1:{c.RemotePort}, пользователь {c.User}");
                var pwOn = byPassword ? true : Ssh.PasswordEnabled(cl, root);

                var keyWorks = !byPassword;
                if (wantAdminKey)
                {
                    if (!byPassword) SetupStep(3, true, "не нужен — вход уже по ключу");
                    else
                    {
                        var e3 = AddAdminKey(c, admin, cl);
                        if (e3 == null) { keyWorks = true; SetupStep(3, true, Paths.AdminKey); }
                        else
                        {
                            SetupStep(3, false, e3, next: false);
                            ui.Post(_ => { SetupSteps[last].Running = true; Changed?.Invoke(); }, null);
                        }
                    }
                }
                return (true, byPassword, keyWorks, pwOn);
            }
        });

        if (!result.ok) { SetupBusy = false; Fire(); return; }

        c.AdminUser = admin;
        Enabled = true;   // сервер только что настроен — туннель включается
        announceOn = true;
        Config = c;
        try { c.Save(); } catch { }
        await StartServices();
        var (ip, loc) = ("", "");
        for (var i = 0; i < 10 && ip.Length == 0; i++)
        {
            (ip, loc) = await Net.Trace(c.ProxyUrl);
            if (ip.Length == 0) await Task.Delay(2000);
        }
        var exit = Net.CheckExit(ip, loc);
        SetupDone = exit.ok;
        SetupSteps[last].Ok = exit.ok;
        SetupSteps[last].Detail = ip.Length == 0 && Tunnel.LastError.Length > 0 ? Tunnel.LastError : exit.detail;
        SetupSteps[last].Running = false;

        // «Доступ к серверу» — по тому, что настройка уже проверила, без новых подключений.
        Access = result.keyWorks ? AccessState.Key : AccessState.NeedPassword;
        KeyStable = result.keyWorks;
        KeyCheckedHow = result.keyWorks ? "проверено при настройке" : "";
        KeyDenied = false;
        PasswordLogin = result.pw;
        AccessNote = result.keyWorks ? "Вход по ключу проверен при настройке." : "";
        SetupBusy = false;
        Fire();
    }

    /// Ключ входа программы → админу на сервер (через уже открытое подключение) → проверка новым входом по нему.
    static string? AddAdminKey(Config c, string admin, SshClient cl)
    {
        var e = Keys.Ensure(Paths.AdminKey, "proxy-tunnel-admin");
        var pub = Keys.Public(Paths.AdminKey);
        if (e != null || pub == null) return "Ключ не создан: " + (e ?? "нет открытого ключа");
        var e2 = Ssh.AddKey(cl, pub);
        if (e2 != null) return e2;
        try
        {
            using var check = Ssh.Connect(c, admin, null, new[] { Paths.AdminKey });
            return Ssh.ProbeOn(check) is Probe.Root or Probe.Sudo ? null : "Ключ добавлен, но прав root нет";
        }
        catch (Exception x) { return "Ключ добавлен, но вход по нему не прошёл: " + Ssh.Explain(x); }
    }

    // MARK: доступ к серверу

    public async Task AddAdminKeyNow(string password)
    {
        if (AccessBusy) return;
        AccessBusy = true;
        AccessNote = "Создаю ключ и добавляю его на сервер…";
        Fire();
        var c = Config.Clone();
        var e = await Task.Run(() =>
        {
            try
            {
                using var cl = Ssh.Connect(c, c.AdminT, password, null);
                return AddAdminKey(c, c.AdminT, cl);
            }
            catch (Exception x) { return Ssh.Explain(x); }
        });
        AccessBusy = false;
        if (e != null) { AccessNote = e; Fire(); return; }
        AccessNote = "Ключ добавлен. Проверяю вход по нему…";
        Fire();
        await CheckConnection();
    }

    /// «Проверить соединение»: три входа по ключу подряд; отказ в подключении — ограничение частоты: ждём и повторяем.
    public async Task CheckConnection()
    {
        if (AccessBusy || Config.HostT.Length == 0) return;
        AccessBusy = true;
        KeyStable = null;
        KeyDenied = false;
        KeyCheckedHow = "";
        Fire();
        var c = Config.Clone();
        var admin = c.AdminT;
        int ok = 0, waits = 0, i = 0;
        var fail = "";
        while (i < 3)
        {
            AccessNote = $"Вход по ключу: {i + 1} из 3…";
            Fire();
            var (p, err, pw) = await Task.Run(() =>
            {
                try
                {
                    using var cl = Ssh.Connect(c, admin, null, null);
                    var r = Ssh.ProbeOn(cl);
                    bool? pwOn = r is Probe.Root or Probe.Sudo ? Ssh.PasswordEnabled(cl, r == Probe.Root) : null;
                    return (r, "", pwOn);
                }
                catch (Exception e) { return (Ssh.Classify(e), Ssh.Explain(e), (bool?)null); }
            });
            if (p == Probe.Refused && waits < 2)
            {
                waits++;
                AccessNote = "Сервер ограничивает частоту подключений — жду 30 секунд и повторяю…";
                Fire();
                await Task.Delay(31_000);
                continue;
            }
            if (p is Probe.Root or Probe.Sudo)
            {
                ok++;
                adminIsRoot = p == Probe.Root;
                if (pw != null) PasswordLogin = pw;
            }
            else
            {
                fail = p == Probe.Denied ? "сервер не принял ключ" : p == Probe.NoSudo ? "нет прав root" : err;
                if (p == Probe.Denied) KeyDenied = true;
                break;
            }
            i++;
            if (i < 3) await Task.Delay(3000);   // не упереться в ограничение частоты
        }
        KeyStable = ok == 3;
        if (KeyStable == true) Access = AccessState.Key;
        var (ip, loc) = await Net.Trace(c.ProxyUrl);
        var tunnelText = ip.Length == 0 ? "туннель не отвечает" : $"туннель: выход {ip}, {loc}";
        AccessNote = (KeyStable == true ? "Вход по ключу: 3 из 3." : $"Вход по ключу не прошёл ({ok} из 3): {fail}.") + " " + tunnelText;
        AccessBusy = false;
        Fire();
        _ = Refresh();
    }

    /// «Выключить вход по паролю» — только когда вход по ключу подтверждён.
    public async Task DisablePasswordLogin()
    {
        if (AccessBusy || KeyStable != true) return;
        AccessBusy = true;
        AccessNote = "Выключаю вход по паролю…";
        Fire();
        var c = Config.Clone();
        var root = adminIsRoot;
        var (err, pw) = await Task.Run(() =>
        {
            try
            {
                using var cl = Ssh.Connect(c, c.AdminT, null, null);
                var e = Ssh.RunScript(cl, "no-password", root, "", "вход по паролю выключен");
                if (e != null) return (e, (bool?)null);
                return ((string?)null, Ssh.PasswordEnabled(cl, root));
            }
            catch (Exception x) { return (Ssh.Explain(x), (bool?)null); }
        });
        if (err != null) { AccessNote = "Не выключено: " + err; AccessBusy = false; Fire(); return; }
        // повторный вход по ключу — новым подключением: убедиться, что доступ к серверу остался
        var still = await Task.Run(() =>
        {
            try { using var cl = Ssh.Connect(c, c.AdminT, null, null); return Ssh.ProbeOn(cl) is Probe.Root or Probe.Sudo; }
            catch { return false; }
        });
        PasswordLogin = pw;
        if (!still)
        {
            KeyStable = false;
            AccessNote = "Вход по паролю выключен, но повторный вход по ключу не прошёл. Не закрывайте программу и нажмите «Проверить соединение»; копия прежних настроек ssh — на сервере в /root/proxy-tunnel-backup-…";
        }
        else if (pw == false) AccessNote = "Вход по паролю выключен. Вход по ключу работает.";
        else AccessNote = "Скрипт отработал, но сервер всё ещё принимает пароль — посмотрите журнал.";
        AccessBusy = false;
        Fire();
    }

    public void ForgetHostKey()
    {
        HostKeys.Forget();
        Message = "Ключ сервера забыт — при следующем подключении запомнится заново.";
        Fire();
    }
}
