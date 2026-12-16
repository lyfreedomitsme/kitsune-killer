use cpui::Ui;
use zeroize::Zeroizing;

use crate::{
    BORDER, MUTED, SUCCESS, SURFACE, WARNING,
    config::ProxyConfig,
    engine::{Admin, Command},
    page_heading,
    proxy::View,
    ssh::Action,
};

pub struct Editor {
    base: ProxyConfig,
    ssh_port: String,
    local_port: String,
    remote_port: String,
    pac_port: String,
    domains: String,
    password: Zeroizing<String>,
    autostart: bool,
    install_admin_key: bool,
    error: String,
}

impl Editor {
    pub fn new(base: ProxyConfig, autostart: bool) -> Self {
        Self {
            ssh_port: base.ssh_port.to_string(),
            local_port: base.local_port.to_string(),
            remote_port: base.remote_port.to_string(),
            pac_port: base.pac_port.to_string(),
            domains: base.domains.join("\n"),
            base,
            autostart,
            install_admin_key: true,
            password: Zeroizing::new(String::new()),
            error: String::new(),
        }
    }

    fn config(&self) -> Result<ProxyConfig, String> {
        let port = |text: &str| {
            text.trim()
                .parse::<u16>()
                .map_err(|_| "Порты должны быть целыми числами от 1 до 65535.".to_owned())
        };
        let mut next = ProxyConfig {
            host: self.base.host.trim().into(),
            user: self.base.user.trim().into(),
            admin_user: self.base.admin_user.trim().into(),
            ssh_port: port(&self.ssh_port)?,
            local_port: port(&self.local_port)?,
            remote_port: port(&self.remote_port)?,
            pac_port: port(&self.pac_port)?,
            domains: self.domains.lines().map(str::to_owned).collect(),
            ..self.base.clone()
        };
        next.domains = next.clean_domains();
        next.validate().map_err(|error| error.to_string())?;
        Ok(next)
    }

    pub fn show(&mut self, ui: &mut Ui<'_>, admin: &Admin, can_edit: bool) -> Option<Command> {
        page_heading(ui, "Параметры SSH-прокси", "Сервер, маршрутизация и доступ");
        let disabled = !can_edit || admin.busy;
        let mut action = None;
        let mut save = false;
        ui.column()
            .w_fill()
            .p(18)
            .gap(10)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .disabled(disabled)
            .children(|ui| {
                ui.text("Сервер").font_semibold().text_size(17);
                ui.row().w_fill().gap(10).children(|ui| {
                    input(
                        ui,
                        "Адрес SSH-сервера",
                        &mut self.base.host,
                        "server.example.com",
                    );
                    input(ui, "Порт SSH", &mut self.ssh_port, "22");
                });
                ui.row().w_fill().gap(10).children(|ui| {
                    input(ui, "Пользователь туннеля", &mut self.base.user, "tunnel");
                    input(ui, "Администратор", &mut self.base.admin_user, "root");
                });
                ui.row().w_fill().gap(10).children(|ui| {
                    input(ui, "Локальный порт", &mut self.local_port, "8888");
                    input(ui, "Порт на сервере", &mut self.remote_port, "8888");
                    input(ui, "Порт PAC", &mut self.pac_port, "8889");
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    if ui.button("Сохранить").primary().clicked() {
                        save = true;
                    }
                    if ui.button("Создать ключ").outline().clicked() {
                        action = Some(Action::Generate);
                    }
                    if ui.button("Команда для сервера").outline().clicked() {
                        action = Some(Action::Manual);
                    }
                });
            });
        ui.column()
            .w_fill()
            .p(18)
            .gap(10)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .disabled(disabled)
            .children(|ui| {
                ui.text("Доступ к серверу").font_semibold().text_size(17);
                ui.text_input(&mut self.password)
                    .password()
                    .w_fill()
                    .placeholder("Пароль администратора, если требуется");
                ui.checkbox(
                    &mut self.install_admin_key,
                    "Добавить ключ администратора при настройке",
                );
                ui.flow().w_fill().gap(8).children(|ui| {
                    if ui.button("Проверить доступ").outline().clicked() {
                        action = Some(Action::Probe);
                    }
                    if ui.button("Настроить сервер").outline().clicked() {
                        ui.open_dialog("proxy-setup");
                    }
                    if ui.button("Добавить ключ").outline().clicked() {
                        action = Some(Action::AddKey(std::mem::take(&mut self.password)));
                    }
                    if ui.button("Проверить вход по ключу").outline().clicked()
                    {
                        action = Some(Action::Check);
                    }
                    if ui
                        .button("Выключить вход по паролю")
                        .outline()
                        .disabled(!admin.can_disable)
                        .clicked()
                    {
                        ui.open_dialog("proxy-password");
                    }
                    if ui.button("Забыть ключ сервера").outline().clicked() {
                        ui.open_dialog("proxy-forget");
                    }
                });
            });
        if !admin.text.is_empty() || admin.manual.is_some() {
            ui.column()
                .w_fill()
                .p(18)
                .gap(8)
                .rounded(14)
                .bg(SURFACE)
                .border(1, BORDER)
                .children(|ui| {
                    ui.text(&admin.text).text_color(MUTED);
                    if let Some(command) = &admin.manual
                        && ui.button("Скопировать команду").outline().clicked()
                    {
                        ui.copy_text(command);
                        ui.toast("Команда скопирована");
                    }
                });
        }
        ui.column()
            .w_fill()
            .p(18)
            .gap(10)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .disabled(disabled)
            .children(|ui| {
                ui.text("Маршрутизация").font_semibold().text_size(17);
                ui.text("Домены через прокси, по одному на строку")
                    .text_color(MUTED);
                ui.textarea(&mut self.domains).w_fill().h(100);
                ui.switch(&mut self.base.claude_code, "Claude Code");
                ui.switch(&mut self.base.codex_cli, "Codex в терминале");
                ui.switch(&mut self.base.gemini_cli, "Gemini в терминале");
            });
        ui.column()
            .w_fill()
            .p(18)
            .gap(10)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .disabled(disabled)
            .children(|ui| {
                ui.text("Автозапуск").font_semibold().text_size(17);
                ui.switch(
                    &mut self.autostart,
                    "Запускать Kitsune Killer при входе в Windows",
                );
                ui.switch(
                    &mut self.base.start_proxy_on_launch,
                    "Включать SSH-прокси при запуске приложения",
                );
                if ui.button("Сохранить настройки").primary().clicked() {
                    save = true;
                }
            });
        if ui
            .alert_dialog("proxy-setup", "Настроить прокси на этом сервере?")
            .description(
                "Приложение установит tinyproxy и обновит настройки SSH для пользователя туннеля.",
            )
            .confirm("Настроить")
            .confirmed()
        {
            action = Some(Action::Setup {
                password: std::mem::take(&mut self.password),
                install_admin_key: self.install_admin_key,
            });
        }
        if ui.alert_dialog("proxy-password", "Выключить вход по паролю?")
            .description("SSH-сервер будет принимать ключи. Приложение ещё раз проверит вход по ключу перед изменением.")
            .confirm("Выключить").danger().confirmed()
        {
            action = Some(Action::DisablePassword);
        }
        if ui
            .alert_dialog("proxy-forget", "Забыть отпечаток ключа?")
            .description(
                "При следующем подключении для этого сервера будет сохранён новый отпечаток.",
            )
            .confirm("Забыть")
            .danger()
            .confirmed()
        {
            action = Some(Action::Forget);
        }
        if !self.error.is_empty() {
            ui.text(&self.error).text_color(WARNING);
        }
        if !save && action.is_none() {
            return None;
        }
        match self.config() {
            Ok(config) => {
                self.error.clear();
                Some(match action {
                    Some(action) => Command::Admin { config, action },
                    None => Command::Save {
                        config,
                        autostart: self.autostart,
                    },
                })
            }
            Err(error) => {
                self.error = error;
                None
            }
        }
    }
}

fn input(ui: &mut Ui<'_>, label: &str, value: &mut String, hint: &str) {
    ui.column().w_fill().gap(4).children(|ui| {
        ui.text(label).text_color(MUTED);
        ui.text_input(value).w_fill().placeholder(hint);
    });
}

pub fn diagnostics(ui: &mut Ui<'_>, proxy: Option<&View>, can_send: bool) -> Option<Command> {
    page_heading(
        ui,
        "Диагностика SSH-прокси",
        "Состояние туннеля и маршрутов",
    );
    let Some(proxy) = proxy else { return None };
    let mut command = None;
    ui.column()
        .w_fill()
        .p(18)
        .gap(10)
        .rounded(14)
        .bg(SURFACE)
        .border(1, BORDER)
        .children(|ui| {
            ui.text(&proxy.title).font_semibold();
            ui.text(&proxy.detail).text_color(MUTED);
            for check in &proxy.checks {
                ui.separator();
                ui.text(check.title)
                    .text_color(if check.result { SUCCESS } else { WARNING });
                ui.text(&check.detail).muted();
            }
            ui.row().gap(8).children(|ui| {
                if ui
                    .button("Проверить")
                    .outline()
                    .disabled(!proxy.active || !can_send)
                    .clicked()
                {
                    command = Some(Command::ProxyRefresh);
                }
                if ui
                    .button("Переподключить")
                    .outline()
                    .disabled(!proxy.active || !can_send)
                    .clicked()
                {
                    command = Some(Command::ProxyReconnect);
                }
            });
        });
    command
}
