using System.ComponentModel;
using System.Text.Json;

namespace ProxyTunnel;

sealed class KitsuneForm : TunnelWindow
{
    readonly KitConnection session = new();
    readonly Label state = Ui.L("Готов к настройке", Palette.Title, width: 400);
    readonly Label hint = Ui.L("", Palette.Text, Palette.Sub, 400);
    readonly Label path = Ui.L("", Palette.Small, Palette.Sub, 400);
    readonly Label route = Ui.L("", Palette.Bold, Palette.Gray, 400);
    readonly ActionButton toggle = new() { Width = 400, Height = 46, Font = Palette.Header };
    readonly FlowLayoutPanel files = Ui.Card("Параметры подключения", 400);
    readonly FlowLayoutPanel body = Ui.Column(432);
    readonly LinkLabel details = Ui.Link("Параметры Kitsune");
    bool expanded;
    readonly System.Windows.Forms.Timer poll = new() { Interval = 1800 };
    readonly List<(ActionButton Button, Func<string> Value)> selectors = [];
    KitFiles selected = KitFiles.Load();
    bool busy, closing;
    string warning = "";
    public bool Active => session.Active;
    public bool Ready => session.Ready;
    public event Action? Changed;

    public KitsuneForm()
    {
        Text = "Proxy Tunnel  ·  Подключения";
        StartPosition = FormStartPosition.CenterScreen;
        AutoScaleMode = AutoScaleMode.Dpi;
        AutoScaleDimensions = new SizeF(96, 96);
        AutoScroll = true;
        FormBorderStyle = FormBorderStyle.FixedSingle;
        MaximizeBox = false;
        Font = Palette.Text;
        BackColor = Palette.Canvas;
        ForeColor = Palette.Ink;
        body.Padding = new Padding(20, 16, 20, 12);
        var heading = Ui.Brand();
        heading.Margin = new Padding(0, 0, 0, 14);
        body.Controls.Add(heading);
        var status = Ui.Card("", 400);
        status.Padding = new Padding(16);
        status.Controls.Add(Ui.L("KITSUNE    /    РАБОЧАЯ СЕТЬ", Palette.Bold, Palette.Brand));
        state.Margin = new Padding(0, 8, 0, 4);
        status.Controls.Add(state);
        status.Controls.Add(hint);
        route.Margin = new Padding(0, 14, 0, 12);
        status.Controls.Add(route);
        Ui.StyleButton(toggle);
        toggle.Margin = new Padding(0);
        toggle.FlatAppearance.BorderSize = 0;
        toggle.Click += async (_, _) => {
            if (!Active)
                foreach (var (b, read) in selectors)
                    if (!File.Exists(read())) { b.PerformClick(); return; }
            await Toggle();
        };
        status.Controls.Add(toggle);
        details.Margin = new Padding(0, 10, 0, 0);
        details.LinkClicked += (_, _) => { expanded = !expanded; Render(); };
        status.Controls.Add(details);
        body.Controls.Add(status);

        AddFile("Туннель SSH", "Конфигурация SSH (*.conf)|*.conf", () => selected.Config,
            name => selected with { Config = name });
        AddFile("Клиент VPN", "Клиент Kitsune|kitsune.exe", () => selected.Client,
            name => selected with { Client = name, Digest = KitFiles.Hash(name) });
        AddFile("Рабочий профиль", "Профиль Kitsune|*.json", () => selected.Profile,
            name => selected with { Profile = name });
        path.Margin = new Padding(0, 10, 0, 6);
        path.Text = "Сервер в профиле   ·   127.0.0.1:18443";
        files.Controls.Add(path);
        body.Controls.Add(files);
        var back = Ui.Link("Помощь по Kitsune");
        back.LinkClicked += (_, _) => Ui.Prompt(this,
            "1. Выберите файл .conf из папки с настройками личного сервера. Оставьте рядом файл ключей серверов.\n\n" +
            "2. Укажите установленный kitsune.exe и свой JSON из папки профилей Kitsune. В профиле должен быть сохранён адрес 127.0.0.1:18443.\n\n" +
            "3. Закройте старый запуск и отключите другие VPN. Если SSH-ключ защищён парольной фразой, добавьте его в системный ssh-agent.\n\n" +
            "4. Нажмите «Подключить» и подтвердите запрос Windows. При закрытии этого окна подключение остаётся в трее.", "Подключение Kitsune");
        var copy = Ui.Link("Адрес Kitsune в буфер");
        copy.LinkClicked += (_, _) => { try { Clipboard.SetText("127.0.0.1:18443"); copy.Text = "Скопировано"; } catch { copy.Text = "Повторить"; } };
        copy.Margin = new Padding(18, back.Margin.Top, 0, 0);
        body.Controls.Add(Ui.Row(back, copy));
        Controls.Add(body);
        body.SizeChanged += (_, _) => FitWindow();
        Shown += (_, _) => FitWindow();
        DpiChanged += (_, _) => BeginInvoke(FitWindow);
        FormClosing += (_, e) => { if (e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; Hide(); } };
        poll.Tick += async (_, _) => {
            if (busy || !Active) return;
            try {
                var old = Ready;
                session.Check();
                if (old != Ready) Render();
            } catch (Exception ex) { await Finish(ex); }
        };
        Disposed += (_, _) => poll.Dispose();
        Render();
    }

    void FitWindow()
    {
        if (!IsHandleCreated || WindowState != FormWindowState.Normal) return;
        var area = Screen.FromControl(this).WorkingArea;
        var height = Math.Min(body.Height, area.Height - (Height - ClientSize.Height) - 16);
        var extra = height < body.Height ? SystemInformation.VerticalScrollBarWidth : 0;
        Size = new Size(body.Width + extra + (Width - ClientSize.Width) -
            (VerticalScroll.Visible ? SystemInformation.VerticalScrollBarWidth : 0),
            height + Height - ClientSize.Height - (HorizontalScroll.Visible ? SystemInformation.HorizontalScrollBarHeight : 0));
        if (Visible && Bottom > area.Bottom) Top = Math.Max(area.Top, area.Bottom - Height - 8);
    }

    public void AttachProxy(Core core, StatusForm panel, Action settings, Action log)
    {
        var card = Ui.Card("", 400);
        card.Padding = new Padding(16, 14, 16, 12);
        card.Controls.Add(Ui.L("SSH-ПРОКСИ    /    ПРИЛОЖЕНИЯ И САЙТЫ", Palette.Bold, Palette.Brand));
        var title = Ui.L("", Palette.Header, width: 400);
        title.Margin = new Padding(0, 6, 0, 2);
        var description = Ui.L("", Palette.Small, Palette.Sub, 400);
        description.AutoEllipsis = true;
        description.MaximumSize = new Size(400, description.Font.Height * 2 + 4);
        card.Controls.Add(title);
        card.Controls.Add(description);
        var power = new ActionButton { Width = 400, Height = 40, Font = Palette.Bold, Margin = new Padding(0,10,0,6) };
        Ui.StyleButton(power, true);
        power.Click += async (_, _) => {
            if (!core.Config.IsComplete) settings();
            else await core.Toggle();
        };
        card.Controls.Add(power);
        var edit = Ui.Link("Настройки прокси");
        edit.LinkClicked += (_, _) => settings();
        var diagnostics = Ui.Link("Состояние");
        diagnostics.LinkClicked += (_, _) => panel.ShowNearTray();
        var journal = Ui.Link("Журнал");
        journal.LinkClicked += (_, _) => log();
        card.Controls.Add(Ui.Row(edit, diagnostics, journal));
        body.Controls.Add(card);
        body.Controls.SetChildIndex(card, body.Controls.Count - 2);
        void RefreshProxy()
        {
            if (IsDisposed) return;
            var view = panel.GetStatus();
            title.Text = view.Title;
            title.ForeColor = view.Color;
            description.Text = view.Detail;
            description.Visible = view.Detail.Length > 0;
            power.Enabled = !core.Busy;
            edit.Visible = core.Config.IsComplete;
            diagnostics.Visible = core.Config.IsComplete;
            power.Text = !core.Config.IsComplete ? "Настроить прокси" :
                core.Enabled ? "Отключить прокси" : "Подключить прокси";
        }
        core.Changed += RefreshProxy;
        Disposed += (_, _) => core.Changed -= RefreshProxy;
        RefreshProxy();
    }

    void AddFile(string title, string filter, Func<string> read, Func<string, KitFiles> set)
    {
        var label = Ui.Caption(title);
        label.Width = 154;
        var button = new ActionButton { Width = 244, Height = 36, Margin = Padding.Empty, Font = Palette.Small };
        Ui.StyleButton(button);
        selectors.Add((button, read));
        button.Click += (_, _) => {
            using var dlg = new OpenFileDialog { Filter = filter, Title = title, RestoreDirectory = true,
                InitialDirectory = File.Exists(read()) ? Path.GetDirectoryName(read()) :
                    title == "Рабочий профиль" ? KitFiles.Profiles : AppContext.BaseDirectory };
            if (dlg.ShowDialog(this) != DialogResult.OK) return;
            try {
                var next = set(dlg.FileName);
                next.Save();
                selected = next;
                warning = "";
            } catch { warning = "Не удалось прочитать файл или сохранить выбор."; }
            Render();
        };
        files.Controls.Add(Ui.Row(label, button));
    }

    void Render()
    {
        bool complete = true;
        foreach (var (b, read) in selectors) {
            var name = read();
            var ok = File.Exists(name);
            complete &= ok;
            b.Text = !ok ? "Выбрать файл…" : name == selected.Config ? "Личный сервер" : Path.GetFileName(name);
            if (b.Text.Length > 29) b.Text = b.Text[..23] + "…" + Path.GetExtension(name);
            b.AccessibleDescription = name == selected.Config ? "Выбрать конфигурацию SSH" : name;
            b.ForeColor = ok ? Palette.Ink : Palette.Brand;
        }
        files.Enabled = !busy && !Active;
        files.Visible = !complete || expanded;
        details.Visible = complete;
        details.Text = expanded ? "Скрыть параметры" : "Параметры Kitsune";
        bool issue = warning.Length > 0;
        state.Text = issue ? "Требуется внимание" : Active ? session.Stage : complete ? "Готов к подключению" : "Настройте Kitsune";
        state.ForeColor = issue ? Palette.Orange : Ready ? Palette.Green : Palette.Ink;
        hint.Text = issue ? warning : Ready ? "Работают маршруты рабочего профиля." :
            Active ? "Оставьте приложение открытым в трее." :
            complete ? "При запуске Windows запросит подтверждение." : "Выберите файлы один раз. Приложение запомнит пути.";
        route.Text = Ready ? "✓   Личный сервер    ───    ✓   IPv6    ───    ✓   Kitsune" :
            session.Forwarding ? "✓   Личный сервер    ───    ●   IPv6    ───    ○   Kitsune" :
            "○   Личный сервер    ───    ○   IPv6    ───    ○   Kitsune";
        route.ForeColor = Ready ? Palette.Green : Active ? Palette.Orange : Palette.Sub;
        toggle.Enabled = !busy && !closing;
        toggle.Text = busy ? (session.Stopping ? "Отключение…" : "Подключение…") : Active ? "Отключить Kitsune" :
            complete ? "Подключить Kitsune" : !File.Exists(selected.Config) ? "Выбрать конфигурацию SSH" :
            !File.Exists(selected.Client) ? "Выбрать клиент Kitsune" : "Выбрать рабочий профиль";
        toggle.BackColor = !toggle.Enabled ? Palette.Field : Active ? Palette.Selected : Palette.Brand;
        toggle.ForeColor = Active ? Palette.Ink : Palette.Night;
        toggle.FlatAppearance.MouseOverBackColor = Active ? Palette.StrongLine : Color.Aquamarine;
        toggle.FlatAppearance.MouseDownBackColor = Active ? Palette.Selected : Palette.Green;
        Changed?.Invoke();
    }

    public async Task Toggle()
    {
        if (busy) return;
        if (Active) { await Finish(null); return; }
        warning = "";
        busy = true;
        Render();
        try {
            await session.Start(selected, Render);
            busy = false;
            poll.Start();
            Render();
        } catch (Exception ex) { await Finish(ex); }
    }

    async Task Finish(Exception? ex)
    {
        busy = true;
        poll.Stop();
        var cleanup = session.Stop();
        Render();
        await cleanup;
        busy = false;
        warning = ex switch {
            null => "",
            Win32Exception { NativeErrorCode: 1223 } => "Запуск отменён в окне Windows.",
            InvalidOperationException => ex.Message,
            TimeoutException => "Время ожидания истекло. Проверьте личный сервер и профиль Kitsune.",
            JsonException => "Не удалось прочитать JSON профиля.",
            _ => "Не удалось запустить подключение. Проверьте выбранные файлы."
        };
        Render();
    }

    public void Shutdown() => session.SignalStop();
    public async Task StopAndClose()
    {
        closing = true;
        poll.Stop();
        Shutdown();
        while (busy) await Task.Delay(100);
        if (Active) await Finish(null);
    }
}
