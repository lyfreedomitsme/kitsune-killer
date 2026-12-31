mod brand;
mod close_button;
mod config;
mod routing;
mod session;
mod setup;
mod sites;
mod ssh;
mod terminal;
use config::{Files, ITEMS, LOOPBACK};
use cpui::{
    App, AppControl, Appearance, Bitmap, ButtonVariant, Color, FileDialog, Gradient, IconName,
    Options, Rect, Theme, Ui, Waker, Window,
};
use cpui_desktop::{Acquired, SingleInstance};
use cpui_desktop::{Tray, TrayEvent, TrayItem, TrayMenu};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};
const APP_ID: &str = "io.github.lyfreedomitsme.kitsune-killer";

const WIDTH: f32 = 940.0;
const HEIGHT: f32 = 578.0;
const BACKGROUND: Color = Color::hex(0x101018);
const SIDEBAR: Color = Color::hex(0x15151f);
const SURFACE: Color = Color::hex(0x191923);
const BORDER: Color = Color::hex(0x2d2c3c);
const ACCENT: Color = Color::hex(0xc5acff);
const MUTED: Color = Color::hex(0xaaa7bc);
const INK: Color = Color::hex(0xf4f1ff);
const SUCCESS: Color = Color::hex(0x8be4b7);

fn theme() -> Theme {
    Theme {
        background: BACKGROUND,
        foreground: INK,
        surface: SURFACE,
        muted: Color::hex(0x232231),
        muted_foreground: MUTED,
        border: BORDER,
        border_strong: Color::hex(0x615378),
        accent: ACCENT,
        accent_hover: Color::hex(0xd7c4ff),
        accent_active: Color::hex(0xaa8ce8),
        accent_foreground: Color::hex(0x1d142e),
        secondary: Color::hex(0x2c2240),
        secondary_foreground: Color::hex(0xe4d5ff),
        success: SUCCESS,
        success_foreground: Color::hex(0x142a21),
        ring: ACCENT.alpha(0.55),
        radius: 8.0,
        radius_lg: 16.0,
        row_height: 42.0,
        control_height: 36.0,
        control_height_lg: 42.0,
        ..Theme::dark().with_font_size(14.0)
    }
}

fn page_heading(ui: &mut Ui<'_>, title: &str, description: &str) {
    ui.column().gap(5).children(|ui| {
        ui.text(title).font_bold().text_size(28);
        ui.text(description).muted().text_size(14);
    });
}

fn dot(ui: &mut Ui<'_>, color: Color) {
    ui.canvas(7, 7)
        .paint(|p| p.rounded(Rect::new(0.0, 0.0, 7.0, 7.0), 3.5, color));
}

fn feature_icon(ui: &mut Ui<'_>, icon: IconName) {
    ui.canvas(38, 38).paint(|p| {
        p.rounded(Rect::new(0.0, 0.0, 38.0, 38.0), 9.0, Color::hex(0x2b223b));
        p.icon(icon, Rect::new(10.0, 10.0, 18.0, 18.0), ACCENT);
    });
}

fn window_options(icon: Bitmap) -> Options {
    Options::new("Kitsune Killer")
        .size(WIDTH, HEIGHT)
        .min_size(870, 520)
        .appearance(Appearance::Dark)
        .theme(theme())
        .icon(icon)
}

const WARNING: Color = Color::hex(0xfbc383);
const NAMES: [&str; 2] = ["Kitsune VPN", "SSH-прокси"];
#[derive(Default)]
struct Link {
    stop: Option<Arc<AtomicBool>>,
    refresh: Arc<AtomicBool>,
    ready: bool,
    status: String,
    failed: bool,
}
struct Message(usize, String, bool, bool, bool);
struct Desktop {
    setup: setup::Form,
    sites: Option<sites::Rules>,
    site_error: String,
    close_action: Option<objc2::rc::Retained<close_button::HideAction>>,
    files: Files,
    page: usize,
    advanced: bool,
    links: [Link; 2],
    log: Vec<String>,
    tx: mpsc::Sender<Message>,
    rx: mpsc::Receiver<Message>,
    instance: Option<SingleInstance>,
    tray: Option<Tray>,
    wake: Option<Waker>,
    closing: bool,
    start_proxy: bool,
    start_vpn: bool,
    hide: bool,
    terminal: bool,
    alert: String,
}
impl Desktop {
    fn new(instance: Option<SingleInstance>, files: Files) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            setup: setup::Form::new(&files),
            sites: None,
            site_error: String::new(),
            close_action: None,
            files,
            page: 0,
            advanced: false,
            links: Default::default(),
            log: vec![],
            tx,
            rx,
            instance,
            tray: None,
            wake: None,
            closing: false,
            start_proxy: false,
            start_vpn: false,
            hide: false,
            terminal: terminal::installed(),
            alert: String::new(),
        }
    }
    fn menu(&self) -> TrayMenu {
        let title = |i: usize| match (self.links[i].stop.is_some(), self.files.complete(i)) {
            (true, _) => format!("Отключить {}", NAMES[i]),
            (false, true) => format!("Подключить {}", NAMES[i]),
            _ => format!("Настроить {}", NAMES[i]),
        };
        TrayMenu::new()
            .item(TrayItem::new("open", "Открыть Kitsune Killer"))
            .separator()
            .item(TrayItem::new("vpn", title(0)))
            .item(TrayItem::new("proxy", title(1)))
            .separator()
            .item(TrayItem::new("quit", "Выйти"))
    }
    fn sync_menu(&self) {
        if let Some(t) = &self.tray {
            t.set_menu(&self.menu());
            if let Ok(ic) = brand::tray_icon(self.links.iter().any(|l| l.ready)) {
                t.set_icon(&ic)
            }
        }
    }
    fn push(&mut self, txt: String) {
        self.log.insert(
            0,
            format!("{}     {txt}", chrono::Local::now().format("%H:%M:%S")),
        );
        self.log.truncate(100);
    }
    fn ready_to_quit(&self) -> bool {
        self.closing && !self.setup.busy() && self.links.iter().all(|l| l.stop.is_none())
    }
    fn shutdown(&mut self) {
        self.hide = false;
        if self.setup.busy() {
            self.alert = "Приложение закроется после завершения настройки SSH.".into();
        }
        self.closing = true;
        for l in &self.links {
            if let Some(s) = &l.stop {
                s.store(true, Ordering::Release)
            }
        }
        if let Some(w) = &self.wake {
            w.wake();
        }
    }
    fn toggle(&mut self, i: usize, test: bool) {
        if i == 1 && self.setup.busy() {
            return;
        }
        if self.closing {
            return;
        }
        if let Some(s) = &self.links[i].stop {
            s.store(true, Ordering::Release);
            self.links[i].status = "Остановка…".into();
            return;
        }
        if !self.files.complete(i) {
            self.page = i + 1;
            return;
        }
        let Some(w) = self.wake.clone() else { return };
        let flag = Arc::new(AtomicBool::new(false));
        self.links[i] = Link {
            stop: Some(flag.clone()),
            status: "Проверка…".into(),
            ..Default::default()
        };
        self.sync_menu();
        let refresh = self.links[i].refresh.clone();
        let tx = self.tx.clone();
        let files = self.files.clone();
        thread::spawn(move || {
            let send = |text: &str, ready: bool, done: bool, failed: bool| {
                let _ = tx.send(Message(i, text.into(), ready, done, failed));
                w.wake();
            };
            let result = session::run(&files, i, test, &flag, &refresh, |s, r| {
                send(s, r, false, false)
            });
            match result {
                Err(e)
                    if !flag.load(Ordering::Acquire)
                        || e.to_string().starts_with("Остановка запрошена") =>
                {
                    send(&e.to_string(), false, true, true)
                }
                Ok(()) if test => send(
                    "Файлы проверены без подключения к сети.",
                    false,
                    true,
                    false,
                ),
                _ => send("Отключено.", false, true, false),
            }
        });
    }
    fn selected(&mut self, index: usize, path: PathBuf) {
        let i = usize::from(index >= 4);
        if self.links[i].stop.is_some() {
            return;
        }
        self.alert.clear();
        if let Err(e) = self.files.select(index, path) {
            self.alert = e.to_string();
            return;
        }
        if index == 4 {
            self.sites = None;
            self.site_error.clear();
            self.setup = setup::Form::new(&self.files);
            self.setup.import = true;
        }
        self.links[i] = Link::default();
        self.sync_menu();
    }
    fn buttons(&mut self, ui: &mut Ui<'_>, i: usize, home: bool) {
        let busy = self.links[i].stop.is_some();
        let complete = self.files.complete(i);
        let label = match (busy, complete, i) {
            (true, _, _) => "Отключить",
            (false, false, 0) if home => "Настроить VPN",
            (false, false, _) if home => "Настроить прокси",
            (_, _, 0) => "Подключить VPN",
            _ => "Подключить прокси",
        };
        ui.row().items_center().gap(10).children(|ui| {
            if ui
                .button(label)
                .variant(if busy {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Primary
                })
                .icon(IconName::Power)
                .disabled(self.closing || (!home && !busy && !complete))
                .clicked()
            {
                self.toggle(i, false)
            }
            if i == 1 && busy && !self.closing && ui.button("Проверить сейчас").outline().clicked()
            {
                self.links[i].refresh.store(true, Ordering::Release);
                ui.toast("Проверяем SSH и правила сайтов");
            }
            if home && complete && ui.button("Параметры").link().clicked() {
                self.page = i + 1;
            }
            if !home
                && !(busy && i == 1)
                && ui
                    .button("Проверить файлы")
                    .outline()
                    .disabled(busy || !complete || self.closing)
                    .clicked()
            {
                self.toggle(i, true)
            }
        });
    }
    fn status(&self, ui: &mut Ui<'_>, i: usize) {
        let l = &self.links[i];
        let info = if !l.status.is_empty() {
            &l.status
        } else if !self.files.complete(i) {
            if i == 0 {
                "Выберите конфигурацию SSH и профиль Kitsune."
            } else {
                "Для выбранных сайтов и программ."
            }
        } else {
            "Файлы выбраны. Подключение запускается вручную."
        };
        ui.text(info)
            .w_fill()
            .text_color(if l.failed || l.status.starts_with("Частично") {
                WARNING
            } else if l.ready {
                SUCCESS
            } else {
                MUTED
            })
            .text_size(14);
    }
    fn home(&mut self, ui: &mut Ui<'_>) {
        page_heading(
            ui,
            "Подключения",
            "VPN и SSH-прокси можно включать независимо.",
        );
        ui.row()
            .w_fill()
            .p(24)
            .gap(16)
            .items_center()
            .rounded(16)
            .bg_gradient(Gradient::linear(
                12.0,
                Color::hex(0x1a1725),
                Color::hex(0x2b2041),
            ))
            .border(1, Color::hex(0x413352))
            .children(|ui| {
                ui.column().w_fill().gap(16).children(|ui| {
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.icon(IconName::Shield).size(18).text_color(ACCENT);
                        ui.text("Kitsune Privacy  1.3.2")
                            .font_semibold()
                            .text_color(ACCENT);
                    });
                    let l = &self.links[0];
                    let title = if l.ready {
                        "VPN подключён"
                    } else if l.stop.is_some() {
                        if l.status.starts_with("Откл") || l.status.starts_with("Ост") {
                            "Отключение VPN"
                        } else if l.status.starts_with("Провер") {
                            "Проверка файлов"
                        } else {
                            "Подключение VPN"
                        }
                    } else if !self.files.complete(0) {
                        "Настройте VPN"
                    } else {
                        "VPN отключён"
                    };
                    ui.text(title).font_bold().text_size(29);
                    self.status(ui, 0);
                    self.buttons(ui, 0, true);
                });
                brand::vpn_emblem(ui, self.links[0].ready);
            });
        ui.column()
            .w_fill()
            .p(20)
            .gap(15)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                ui.row().items_center().w_fill().gap(12).children(|ui| {
                    feature_icon(ui, IconName::Terminal);
                    ui.column().gap(4).w_fill().children(|ui| {
                        ui.text("SSH-прокси").text_size(18).font_semibold();
                        self.status(ui, 1);
                    });
                });
                self.buttons(ui, 1, true);
            });
    }
    fn site_rules(&mut self, ui: &mut Ui<'_>) {
        page_heading(
            ui,
            "Сайты и CLI",
            "Выберите, что направлять через SSH-прокси.",
        );
        if self.sites.is_none() {
            match self.files.proxy() {
                Ok(c) => self.sites = Some(sites::Rules::from_proxy(&c)),
                Err(e) => {
                    ui.text(if self.files.paths[4].as_os_str().is_empty() {
                        "Сначала настройте SSH-прокси.".into()
                    } else {
                        e.to_string()
                    })
                    .text_color(WARNING);
                    if ui.button("Настроить SSH-прокси").clicked() {
                        self.page = 2;
                    }
                    return;
                }
            }
        }
        let editor = self.sites.as_mut().unwrap();
        ui.column()
            .w_fill()
            .p(16)
            .gap(13)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                ui.text("Сайты в браузере").font_semibold().text_size(16);
                for (states, groups) in editor.groups.chunks_mut(3).zip(sites::GROUPS.chunks(3)) {
                    ui.row().w_fill().gap(10).children(|ui| {
                        for (state, (label, names)) in states.iter_mut().zip(groups) {
                            ui.column().w_fill().children(|ui| {
                                ui.switch(state, label).tooltip(names.join(", "));
                            });
                        }
                    });
                }
            });
        ui.column().w_fill().gap(8).children(|ui| {
            ui.text("Свои сайты").font_semibold().text_size(16);
            ui.text("По одному домену или ссылке на строку. Поддомены включаются автоматически.")
                .muted()
                .text_size(13);
            ui.textarea(&mut editor.custom)
                .w_fill()
                .h(80)
                .placeholder("example.com");
        });
        ui.column()
            .w_fill()
            .p(16)
            .gap(12)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                ui.text("Команды в Терминале").font_semibold().text_size(16);
                ui.row().w_fill().gap(10).children(|ui| {
                    for (idx, name) in ["Claude Code", "Codex", "Gemini CLI"].iter().enumerate() {
                        ui.column().w_fill().children(|ui| {
                            ui.switch(&mut editor.cli[idx], *name);
                        });
                    }
                });
                if !self.terminal
                    && ui
                        .button("Включить интеграцию zsh")
                        .small()
                        .link()
                        .clicked()
                {
                    match terminal::toggle() {
                        Ok(()) => {
                            self.terminal = terminal::installed();
                            ui.toast("Откройте новое окно Терминала");
                        }
                        Err(e) => self.site_error = e.to_string(),
                    }
                }
            });
        if !self.site_error.is_empty() {
            ui.text(&self.site_error).text_color(WARNING);
        }
        let busy = self.links[1].stop.is_some();
        ui.row().items_center().w_fill().gap(12).children(|ui| {
            if ui
                .button(if busy {
                    "Сохранить и применить"
                } else {
                    "Сохранить"
                })
                .disabled(self.closing || self.setup.busy())
                .clicked()
            {
                match self.files.proxy().and_then(|c| editor.save_for(&c)) {
                    Ok(saved) => {
                        *editor = saved;
                        self.site_error.clear();
                        if busy {
                            ui.toast("Правила сохранены. Для сайтов macOS может запросить пароль.");
                        } else {
                            ui.toast("Правила сохранены");
                        }
                    }
                    Err(e) => self.site_error = e.to_string(),
                }
            }
            if ui.button("Отменить правки").outline().clicked() {
                match self.files.proxy() {
                    Ok(c) => {
                        *editor = sites::Rules::from_proxy(&c);
                        self.site_error.clear();
                    }
                    Err(e) => self.site_error = e.to_string(),
                }
            }
        });
    }
    fn settings(&mut self, ui: &mut Ui<'_>, i: usize) {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                if i == 0 {
                    page_heading(
                        ui,
                        "Настройки",
                        "Рабочий VPN  ·  Kitsune Privacy 1.3.2 встроен",
                    );
                    if ui
                        .button("Настройки SSH-прокси")
                        .outline()
                        .small()
                        .clicked()
                    {
                        self.page = 2;
                    }
                } else {
                    page_heading(
                        ui,
                        "SSH-прокси",
                        "Подключение к серверу или импорт с Windows",
                    );
                    if ui.button("К настройкам VPN").outline().small().clicked() {
                        self.page = 1;
                    }
                }
            });
        let busy = self.links[i].stop.is_some();
        if i == 1 {
            if ui
                .button(if self.setup.import {
                    "Настроить через SSH"
                } else {
                    "Импорт с Windows"
                })
                .outline()
                .small()
                .disabled(busy || self.setup.busy())
                .clicked()
            {
                self.setup.import = !self.setup.import;
            }
            if !self.setup.import {
                self.setup.show(ui, self.wake.clone(), busy || self.closing);
                return;
            }
        }
        ui.column()
            .w_fill()
            .p(18)
            .gap(12)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                for slot in if i == 0 { 0..4 } else { 4..7 } {
                    if slot == 2 {
                        ui.separator();
                        let manual = self.files.paths[2..4]
                            .iter()
                            .any(|p| !p.as_os_str().is_empty());
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                let title = if self.advanced {
                                    "Скрыть дополнительные поля"
                                } else {
                                    "Дополнительно"
                                };
                                if ui.button(title).small().link().clicked() {
                                    self.advanced = !self.advanced;
                                }
                                ui.text(if manual {
                                    "Выбраны свои файлы SSH"
                                } else {
                                    "Параметры SSH из .conf"
                                })
                                .muted()
                                .text_size(12);
                            });
                        if !self.advanced {
                            break;
                        }
                    }
                    let (title, hint) = ITEMS[slot];
                    let file = &self.files.paths[slot];
                    if slot != i * 4 {
                        ui.separator();
                    }
                    let name = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(hint)
                        .to_string();
                    let exists = !file.as_os_str().is_empty();
                    ui.row().w_fill().items_center().gap(12).children(|ui| {
                        feature_icon(
                            ui,
                            match slot {
                                1 | 4 => IconName::FileJson,
                                0 => IconName::Terminal,
                                _ => IconName::Shield,
                            },
                        );
                        ui.column().gap(3).w_fill().children(|ui| {
                            ui.text(title).font_semibold();
                            ui.text(name).muted().text_size(13).w_fill().truncate();
                        });
                        if exists && ui.button("Убрать").small().ghost().disabled(busy).clicked()
                        {
                            self.selected(slot, PathBuf::new());
                        }
                        if ui
                            .button("Выбрать…")
                            .small()
                            .outline()
                            .disabled(busy)
                            .clicked()
                        {
                            ui.show_file_dialog(slot, FileDialog::open_file());
                        }
                    });
                }
            });
        if i == 0 {
            ui.row()
                .w_fill()
                .items_center()
                .gap(12)
                .p(15)
                .rounded(14)
                .bg(SURFACE)
                .border(1, BORDER)
                .children(|ui| {
                    feature_icon(ui, IconName::Server);
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text("Только через SSH · без запасных адресов")
                            .font_semibold();
                        ui.text(LOOPBACK).mono().text_color(ACCENT);
                    });
                    if ui
                        .button("Копировать")
                        .icon(IconName::Copy)
                        .outline()
                        .small()
                        .clicked()
                    {
                        ui.copy_text(LOOPBACK);
                        ui.toast("Адрес скопирован");
                    }
                });
        }
        self.buttons(ui, i, false);
        if self.files.complete(i) || self.links[i].failed {
            self.status(ui, i);
        }
        if i == 1
            && let Ok(c) = self.files.proxy()
        {
            ui.column().w_fill().gap(8).children(|ui|{
 ui.text(format!("{}   •   Домены в PAC: {}",c.url(),c.clean_domains().len())).mono();
 ui.text("Правила сайтов применяются на время подключения. Проверка выхода каждые 30 с.").muted();
 ui.row().gap(8).children(|ui|{
 if ui.button("Копировать PAC").outline().clicked(){ui.copy_text(c.pac_url());ui.toast("Адрес PAC скопирован");}
 if ui.button("Команда для Терминала").outline().clicked(){
 ui.copy_text(format!("export HTTP_PROXY={0} HTTPS_PROXY={0} http_proxy={0} https_proxy={0} NO_PROXY=localhost,127.0.0.1,::1 no_proxy=localhost,127.0.0.1,::1",c.url()));ui.toast("Команда скопирована");}
 });
                if ui.button(if self.terminal {"Убрать интеграцию из ~/.zshrc"}else{"Добавить Claude, Codex и Gemini в ~/.zshrc"}).small().link().clicked(){
                    match terminal::toggle(){
                        Ok(())=>{self.terminal=terminal::installed();ui.toast("Откройте новое окно Терминала");}
                        Err(e)=>self.alert=e.to_string()
                    }
                }
            });
        }
    }
}
impl App for Desktop {
    // The titlebar button is handled separately by AppKit.
    fn close_requested(&mut self, _window: Window) -> bool {
        self.shutdown();
        self.ready_to_quit()
    }
    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.close_action.is_none() {
            self.close_action = close_button::HideAction::install(app.waker());
        }
        if self.setup.poll(&mut self.files) && !self.closing {
            self.sites = None;
            self.site_error.clear();
            self.page = 2;
            self.links[1] = Link::default();
            self.sync_menu();
            self.toggle(1, false);
        }
        if self.wake.is_none() {
            self.wake = Some(app.waker());
            if let Some(instance) = &self.instance {
                instance.wake_with(app.waker());
            }
            if let Ok(icon) = brand::tray_icon(false)
                && let Ok(t) = Tray::new(APP_ID, &icon)
            {
                t.wake_with(app.waker());
                t.set_tooltip("Kitsune Killer");
                self.tray = Some(t);
                self.sync_menu();
            }
        }
        if std::mem::take(&mut self.start_vpn) {
            self.toggle(0, false);
        }
        if std::mem::take(&mut self.start_proxy) {
            self.toggle(1, false);
        }
        if self
            .close_action
            .as_ref()
            .is_some_and(|action| action.take_request())
            && !self.closing
        {
            self.hide = true;
        }
        if std::mem::take(&mut self.hide) {
            app.hide_window(Window::MAIN)
        }
        let mut show = app.reopened()
            || (self.closing && self.setup.busy() && !app.is_window_visible(Window::MAIN))
            || self
                .instance
                .as_ref()
                .is_some_and(|inst| inst.activations().count() > 0);
        let events: Vec<_> = self
            .tray
            .as_ref()
            .map(|t| t.events().collect())
            .unwrap_or_default();
        for e in events {
            match e {
                TrayEvent::Menu(id) if id == "quit" => self.shutdown(),
                TrayEvent::Menu(id) if id == "vpn" || id == "proxy" => {
                    let i = usize::from(id == "proxy");
                    self.toggle(i, false);
                    show = true;
                }
                _ => show = true,
            }
        }
        while let Ok(Message(i, s, ready, done, failed)) = self.rx.try_recv() {
            let l = &mut self.links[i];
            l.ready = ready;
            l.status = s.clone();
            l.failed = failed;
            if done {
                l.stop = None
            }
            // The exit IP belongs on the live card, not in the session log.
            let entry = if let Some((title, _)) = s.split_once(" · Выход ") {
                title
            } else {
                &s
            };
            self.push(format!("{}    {entry}", NAMES[i]));
            self.sync_menu();
            if failed {
                show = true;
            }
        }
        if show {
            app.focus_window(Window::MAIN);
        }
        if self.ready_to_quit() {
            app.quit()
        }
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Some(cpui::FileDialogOutcome::Chosen([path])) = ui.file_dialog_outcome(7) {
            self.setup.identity = Some(path.clone());
        }
        for slot in 0..ITEMS.len() {
            match ui.file_dialog_outcome(slot) {
                Some(cpui::FileDialogOutcome::Chosen([path])) => self.selected(slot, path.clone()),
                Some(cpui::FileDialogOutcome::Unavailable) => {
                    self.alert = "Не удалось открыть Finder.".into()
                }
                _ => {}
            }
        }
        ui.row().fill().bg(BACKGROUND).children(|ui| {
            ui.column()
                .w(214)
                .h_fill()
                .p(16)
                .gap(5)
                .bg(SIDEBAR)
                .children(|ui| {
                    ui.row()
                        .items_center()
                        .gap(9)
                        .px(4)
                        .pt(7)
                        .pb(24)
                        .children(|ui| {
                            ui.canvas(35, 35).paint(|p| brand::badge(p, 35.));
                            ui.text("Kitsune Killer").font_bold().text_size(16);
                        });
                    let mut selected = if self.page == 2 { 1 } else { self.page };
                    let old = selected;
                    for (i, label, ic) in [
                        (0, "Подключения", IconName::Home),
                        (4, "Сайты и CLI", IconName::Globe),
                        (1, "Настройки", IconName::Settings),
                        (3, "Журнал", IconName::List),
                    ] {
                        ui.sidebar_item(&mut selected, i, label).icon(ic);
                    }
                    if selected != old {
                        self.page = selected;
                    }
                    ui.spacer();
                    for (i, l) in self.links.iter().enumerate() {
                        ui.row().items_center().gap(9).p(5).children(|ui| {
                            dot(
                                ui,
                                if l.ready {
                                    SUCCESS
                                } else if l.stop.is_some() || l.failed {
                                    WARNING
                                } else {
                                    MUTED
                                },
                            );
                            ui.text(format!(
                                "{}   {}",
                                if i == 0 { "VPN" } else { "SSH" },
                                if l.ready {
                                    "активен"
                                } else if l.status.starts_with("Частично") {
                                    "частично"
                                } else if l.stop.is_some() {
                                    "ожидание"
                                } else {
                                    "выключен"
                                }
                            ))
                            .muted()
                            .text_size(12);
                        });
                    }
                    ui.separator();
                    if self.tray.is_some()
                        && !self.closing
                        && ui.button("Скрыть").ghost().w_fill().clicked()
                    {
                        self.hide = true;
                        if let Some(w) = &self.wake {
                            w.wake();
                        }
                    }
                    if ui
                        .button(if self.closing {
                            "Завершение…"
                        } else {
                            "Выйти"
                        })
                        .ghost()
                        .w_fill()
                        .icon(IconName::Power)
                        .clicked()
                    {
                        self.shutdown()
                    }
                });
            ui.column().w(1).h_fill().bg(BORDER);
            ui.scroll().fill().p(28).gap(17).children(|ui| {
                if !self.alert.is_empty() {
                    ui.text(&self.alert).text_color(WARNING);
                }
                match self.page {
                    0 => self.home(ui),
                    1 | 2 => self.settings(ui, self.page - 1),
                    4 => self.site_rules(ui),
                    _ => {
                        page_heading(
                            ui,
                            "Журнал",
                            "Только текущий запуск. Ключи и содержимое профилей не записываются.",
                        );
                        if self.log.is_empty() {
                            ui.text("Подключений пока нет.").muted();
                        } else {
                            if ui.button("Очистить").small().outline().clicked() {
                                self.log.clear();
                            }
                            for txt in &self.log {
                                ui.separator();
                                ui.text(txt).text_size(13);
                            }
                        }
                    }
                }
            });
        });
    }
}
fn run_app() -> anyhow::Result<()> {
    let instance = match SingleInstance::acquire(APP_ID)? {
        Acquired::Held(inst) => inst,
        Acquired::Forwarded => return Ok(()),
    };
    let mut app = Desktop::new(Some(instance), Files::load().unwrap_or_default());
    let mode = std::env::args().nth(1);
    app.start_vpn = app.files.complete(0) && mode.as_deref() == Some("--connect-both");
    if app.files.complete(1)
        && (matches!(mode.as_deref(), Some("--connect-proxy" | "--connect-both"))
            || app.files.proxy().is_ok_and(|c| c.start_proxy_on_launch))
    {
        app.start_proxy = true;
    }
    if let Err(e) = config::engine() {
        app.alert = e.to_string()
    }
    cpui::run(window_options(brand::window_icon()?), app)?;
    Ok(())
}
fn main() {
    if let Err(e) = run_app() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[test]
fn renders_views() {
    let mut app = Desktop::new(None, Files::default());
    app.sites = Some(sites::Rules::from_proxy(&config::ProxyConfig::default()));
    app.terminal = true;
    for i in 0..5 {
        app.page = i;
        let mut target = cpui::Offscreen::new_transparent(WIDTH, HEIGHT, 1.0).unwrap();
        let mut ctx = cpui::Context::new(theme());
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        let frame = target.snapshot();
        assert!(frame.pixels.iter().any(|&p| p == 0xffc5acff));
        if let Some(dir) = std::env::var_os("KK_PREVIEWS") {
            let data: Vec<u8> = frame
                .pixels
                .iter()
                .flat_map(|&p| {
                    let [_, r, g, b] = p.to_be_bytes();
                    [r, g, b]
                })
                .collect();
            std::fs::write(PathBuf::from(dir).join(format!("{i}.rgb")), data).unwrap();
        }
    }
}

#[test]
fn quit_exits_idle_even_after_hide() {
    let mut desktop = Desktop::new(None, Files::default());
    desktop.hide = true;
    assert!(desktop.close_requested(Window::MAIN));
    assert!(!desktop.hide);
}

#[test]
fn quit_waits_for_both_sessions() {
    let mut desktop = Desktop::new(None, Files::default());
    for link in &mut desktop.links {
        link.stop = Some(Arc::new(AtomicBool::new(false)));
    }
    assert!(!desktop.close_requested(Window::MAIN));
    for link in &desktop.links {
        assert!(link.stop.as_ref().unwrap().load(Ordering::Acquire));
    }
    desktop.links[0].stop = None;
    assert!(!desktop.close_requested(Window::MAIN));
    desktop.links[1].stop = None;
    assert!(desktop.ready_to_quit());
}
