#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod brand;
mod config;
mod engine;
mod integrations;
mod platform;
mod proxy;
mod proxy_ui;
mod ssh;
mod tray;
mod vpn;

use cpui::{
    App, AppControl, Appearance, Bitmap, ButtonVariant, Color, FileDialog, Gradient, IconName,
    Options, Rect, Theme, Ui, Waker, Window,
};
use cpui_desktop::{Acquired, SingleInstance};
use engine::{Admin, Command, Engine, Event, State};
use proxy::View as Proxy;
use vpn::View as Vpn;

const APP_ID: &str = "io.github.lyfreedomitsme.kitsune-killer";

const WIDTH: f32 = 900.0;
const HEIGHT: f32 = 496.0;
const BACKGROUND: Color = Color::hex(0x101018);
const SIDEBAR: Color = Color::hex(0x15151f);
const SURFACE: Color = Color::hex(0x191923);
const BORDER: Color = Color::hex(0x2d2c3c);
const ACCENT: Color = Color::hex(0xc5acff);
const MUTED: Color = Color::hex(0xaaa7bc);
const INK: Color = Color::hex(0xf4f1ff);
const SUCCESS: Color = Color::hex(0x8be4b7);
use config::LOOPBACK;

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

#[derive(Clone, Copy, PartialEq, Default)]
enum Page {
    #[default]
    Connections,
    Settings,
    ProxySettings,
    Diagnostics,
    Journal,
}

const WARNING: Color = Color::hex(0xfbc383);
const PROFILE_FILES: [(&str, &str, IconName); 3] = [
    ("Конфигурация SSH", "conf", IconName::Terminal),
    ("Клиент VPN", "exe", IconName::Shield),
    ("Рабочий профиль", "json", IconName::FileJson),
];

struct Desktop {
    icon: Bitmap,
    instance: SingleInstance,
    _legacy_lock: platform::Handle,
    tray: Option<tray::Tray>,
    tray_anchor: Option<windows_sys::Win32::Foundation::POINT>,
    tray_focused: bool,
    show_main: bool,
    editor: Option<proxy_ui::Editor>,
    admin: Admin,
    page: Page,
    started: bool,
    closing: bool,
    hide: Option<Window>,
    waker: Option<Waker>,
    engine: Option<Engine>,
    state: Option<State>,
    error: Option<String>,
    journal: Vec<String>,
}

impl Desktop {
    fn new(icon: Bitmap, instance: SingleInstance, legacy_lock: platform::Handle) -> Self {
        Self {
            icon,
            instance,
            _legacy_lock: legacy_lock,
            tray: None,
            tray_anchor: None,
            tray_focused: false,
            show_main: false,
            editor: None,
            admin: Admin::default(),
            page: Page::Connections,
            started: false,
            closing: false,
            hide: None,
            waker: None,
            engine: None,
            state: None,
            error: None,
            journal: Vec::new(),
        }
    }

    fn start(&mut self, waker: Waker) {
        self.started = true;
        self.waker = Some(waker.clone());
        self.error = None;
        self.engine = match Engine::spawn(waker) {
            Ok(engine) => Some(engine),
            Err(error) => {
                self.error = Some(format!("Не удалось запустить движок подключений. {error}"));
                None
            }
        };
    }

    fn send(&mut self, command: Command) {
        if let Some(engine) = self.engine.as_mut() {
            self.error = engine
                .send(command)
                .err()
                .map(|error| format!("Служба подключений недоступна. {error}"));
        }
    }

    fn show_page(&mut self, page: Page) {
        self.page = page;
        self.show_main = true;
        if page == Page::Journal {
            self.send(Command::Journal);
        }
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }

    fn tray_menu(&mut self, ui: &mut Ui<'_>) {
        if let Some(anchor) = self.tray_anchor {
            tray::position(ui, anchor);
        }
        if ui.window_focused() {
            self.tray_focused = true;
        } else if self.tray_focused {
            ui.request_close();
            return;
        }
        if ui.take_key(cpui::Key::Escape) {
            ui.request_close();
            return;
        }

        let Some(action) = tray::show(ui, self.state.as_ref(), self.closing) else {
            return;
        };
        ui.request_close();
        match action {
            tray::Action::Open(page) => self.show_page(page),
            tray::Action::Vpn => {
                if self
                    .state
                    .as_ref()
                    .is_some_and(|state| state.vpn.active || state.vpn.complete)
                {
                    self.send(Command::VpnToggle);
                } else {
                    self.show_page(Page::Settings);
                }
            }
            tray::Action::Proxy => {
                if self
                    .state
                    .as_ref()
                    .is_some_and(|state| state.proxy.configured)
                {
                    self.send(Command::ProxyToggle);
                } else {
                    self.show_page(Page::ProxySettings);
                }
            }
            tray::Action::Quit => {
                if self.engine.is_some() {
                    self.send(Command::Quit);
                } else {
                    ui.quit();
                }
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        let old_page = self.page;
        ui.column()
            .w(212)
            .h_fill()
            .bg(SIDEBAR)
            .p(16)
            .gap(4)
            .children(|ui| {
                ui.row()
                    .items_center()
                    .gap(10)
                    .px(4)
                    .pt(7)
                    .pb(24)
                    .children(|ui| {
                        ui.canvas(35, 35).paint(|p| brand::badge(p, 35.0));
                        ui.text("Kitsune Killer")
                            .font_bold()
                            .text_size(15)
                            .w_fill()
                            .truncate();
                    });
                ui.sidebar_item(&mut self.page, Page::Connections, "Подключения")
                    .icon(IconName::Home);
                ui.sidebar_item(&mut self.page, Page::Settings, "Настройки")
                    .icon(IconName::Settings);
                ui.sidebar_item(&mut self.page, Page::Journal, "Журнал")
                    .icon(IconName::List);
                ui.spacer();
                ui.separator();
                let label = if self.closing {
                    "Завершение…"
                } else {
                    "Выйти"
                };
                if ui
                    .button(label)
                    .ghost()
                    .w_fill()
                    .icon(IconName::Power)
                    .disabled(self.closing)
                    .clicked()
                {
                    if self.engine.is_some() {
                        self.send(Command::Quit);
                    } else {
                        ui.quit();
                    }
                }
            });
        if self.page != old_page && self.page == Page::Journal {
            self.send(Command::Journal);
        }
    }

    fn connections(&mut self, ui: &mut Ui<'_>) {
        page_heading(ui, "Подключения", "VPN и SSH-прокси работают независимо");
        if let Some(State { vpn, proxy }) = self.state.clone() {
            self.vpn_card(ui, &vpn);
            self.proxy_card(ui, &proxy);
        } else if self.error.is_none() {
            ui.row().gap(10).items_center().children(|ui| {
                ui.spinner();
                ui.text("Открываем службу подключений…").muted();
            });
        }
    }

    fn vpn_card(&mut self, ui: &mut Ui<'_>, vpn: &Vpn) {
        let title = if vpn.ready {
            "VPN подключён"
        } else if vpn.active || vpn.busy || !vpn.warning.is_empty() || !vpn.complete {
            &vpn.title
        } else {
            "VPN отключён"
        };
        ui.row()
            .w_fill()
            .p(22)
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
                ui.column().w_fill().gap(14).children(|ui| {
                    ui.row().items_center().gap(9).children(|ui| {
                        ui.icon(IconName::Shield).size(17).text_color(ACCENT);
                        ui.text("Kitsune VPN").text_size(14).font_semibold();
                        if vpn.ready {
                            ui.row()
                                .items_center()
                                .gap(6)
                                .px(8)
                                .py(4)
                                .rounded(6)
                                .bg(Color::hex(0x20382e))
                                .children(|ui| {
                                    dot(ui, SUCCESS);
                                    ui.text("Активен")
                                        .text_size(11)
                                        .font_semibold()
                                        .text_color(SUCCESS);
                                });
                        }
                    });
                    ui.column().gap(5).children(|ui| {
                        ui.text(title).text_size(31).font_bold();
                        ui.text(&vpn.detail)
                            .text_size(14)
                            .text_color(if vpn.warning.is_empty() {
                                MUTED
                            } else {
                                WARNING
                            });
                    });
                    ui.row().items_center().gap(8).pt(4).children(|ui| {
                        let (label, variant) = if vpn.active {
                            ("Отключить VPN", ButtonVariant::Outline)
                        } else if vpn.complete {
                            ("Подключить VPN", ButtonVariant::Primary)
                        } else {
                            ("Настроить VPN", ButtonVariant::Primary)
                        };
                        if ui
                            .button(label)
                            .large()
                            .variant(variant)
                            .icon(IconName::Power)
                            .disabled(vpn.busy || self.closing)
                            .clicked()
                        {
                            if vpn.active || vpn.complete {
                                self.send(Command::VpnToggle);
                            } else {
                                self.page = Page::Settings;
                            }
                        }
                        if ui.button("Параметры").large().link().clicked() {
                            self.page = Page::Settings;
                        }
                    });
                });
                ui.canvas(164, 164).paint(|p| brand::emblem(p, vpn.ready));
            });
    }

    fn proxy_card(&mut self, ui: &mut Ui<'_>, proxy: &Proxy) {
        let color = if proxy.ready {
            SUCCESS
        } else if proxy.active {
            WARNING
        } else {
            MUTED
        };
        let detail = &proxy.detail;
        let status = &proxy.title;
        let label = if !proxy.configured {
            "Настроить"
        } else if proxy.active {
            "Выключить"
        } else {
            "Включить"
        };
        ui.column()
            .w_fill()
            .gap(8)
            .p(18)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    feature_icon(ui, IconName::Terminal);
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text("SSH-прокси").font_semibold().text_size(16);
                        ui.text(detail).muted().text_size(13);
                    });
                    ui.row().items_center().gap(6).children(|ui| {
                        dot(ui, color);
                        ui.text(status).text_color(color).text_size(12);
                    });
                    if ui
                        .button(label)
                        .outline()
                        .w(104)
                        .disabled(proxy.busy || self.closing)
                        .clicked()
                    {
                        if proxy.configured {
                            self.send(Command::ProxyToggle);
                        } else {
                            self.page = Page::ProxySettings;
                        }
                    }
                });
                if proxy.active && ui.button("Диагностика").small().link().clicked() {
                    self.page = Page::Diagnostics;
                }
            });
    }

    fn settings(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .justify_between()
            .items_center()
            .children(|ui| {
                page_heading(ui, "Настройки", "Файлы для подключения к рабочей сети");
                if ui
                    .button("Настройки SSH-прокси")
                    .outline()
                    .small()
                    .disabled(self.state.is_none() || self.closing)
                    .clicked()
                {
                    self.page = Page::ProxySettings;
                }
            });
        let Some(vpn) = self.state.as_ref().map(|state| state.vpn.clone()) else {
            return;
        };
        ui.column()
            .w_fill()
            .p(18)
            .gap(12)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                ui.text("Профиль Kitsune").font_semibold().text_size(17);
                for (slot, (title, extension, icon)) in PROFILE_FILES.into_iter().enumerate() {
                    ui.separator();
                    ui.row().w_fill().items_center().gap(12).children(|ui| {
                        feature_icon(ui, icon);
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(title).font_semibold();
                            let file = &vpn.files[slot];
                            ui.text(if file.is_empty() {
                                "Выберите файл"
                            } else {
                                file
                            })
                            .muted()
                            .text_size(13)
                            .w_fill()
                            .truncate();
                        });
                        if ui
                            .button("Выбрать файл")
                            .outline()
                            .small()
                            .disabled(vpn.busy || vpn.active || self.closing)
                            .clicked()
                        {
                            ui.show_file_dialog(
                                slot,
                                FileDialog::open_file().filter(title, &[extension]),
                            );
                        }
                    });
                }
            });
        if !vpn.warning.is_empty() {
            ui.text(vpn.warning).text_color(WARNING);
        }
        ui.row()
            .w_fill()
            .items_center()
            .gap(12)
            .p(18)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                feature_icon(ui, IconName::Server);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("Адрес сервера в профиле").font_semibold();
                    ui.text(LOOPBACK).mono().text_color(ACCENT);
                });
                if ui
                    .button("Копировать")
                    .outline()
                    .small()
                    .icon(IconName::Copy)
                    .clicked()
                {
                    ui.copy_text(LOOPBACK);
                    ui.toast("Адрес скопирован");
                }
            });
    }

    fn journal(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                page_heading(ui, "Журнал", "Последние события подключений");
                if ui
                    .button("Обновить")
                    .outline()
                    .small()
                    .disabled(self.state.is_none())
                    .clicked()
                {
                    self.send(Command::Journal);
                }
            });
        ui.column()
            .w_fill()
            .p(18)
            .gap(12)
            .rounded(14)
            .bg(SURFACE)
            .border(1, BORDER)
            .children(|ui| {
                if self.journal.is_empty() {
                    ui.text("Записей пока нет").muted();
                }
                for (index, event) in self.journal.iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    ui.text(event).text_size(13);
                }
            });
    }
}

impl App for Desktop {
    fn close_requested(&mut self, window: Window) -> bool {
        if window == tray::menu_window() {
            self.tray_anchor = None;
            self.tray_focused = false;
            return true;
        }
        if self.engine.is_none() || self.closing {
            return true;
        }
        if self.tray.is_some() {
            if let Some(waker) = &self.waker {
                self.hide = Some(window);
                waker.wake();
            }
        } else {
            self.send(Command::Quit);
        }
        false
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.started {
            self.instance.wake_with(app.waker());
            self.tray = tray::Tray::new(app.waker()).ok();
            self.start(app.waker());
        }
        if let Some(window) = self.hide.take() {
            app.hide_window(window);
        }
        let mut show =
            std::mem::take(&mut self.show_main) || self.instance.activations().count() > 0;
        let clicks: Vec<_> = self
            .tray
            .as_ref()
            .map(|tray| tray.clicks().collect())
            .unwrap_or_default();
        let menu = tray::menu_window();
        for click in clicks {
            match click {
                tray::Click::Open => {
                    app.close_window(menu);
                    show = true;
                }
                tray::Click::Menu(_) if app.windows().contains(&menu) => app.close_window(menu),
                tray::Click::Menu(anchor) if !self.closing => {
                    self.tray_anchor = Some(anchor);
                    self.tray_focused = false;
                    app.open_window(menu, tray::options(anchor));
                }
                tray::Click::Menu(_) => {}
            }
        }
        if show && !self.closing {
            if app.windows().contains(&Window::MAIN) {
                app.focus_window(Window::MAIN);
            } else {
                app.open_window(Window::MAIN, window_options(self.icon.clone()));
            }
        }

        let events: Vec<_> = self
            .engine
            .as_ref()
            .map(|engine| engine.events.try_iter().collect())
            .unwrap_or_default();
        let changed = !events.is_empty();
        for event in events {
            match event {
                Event::State(state) => {
                    self.state = Some(state);
                    if self.page == Page::Journal {
                        self.send(Command::Journal);
                    }
                }
                Event::Vpn(vpn) => {
                    if let Some(state) = self.state.as_mut() {
                        state.vpn = vpn;
                    }
                }
                Event::Proxy(proxy) => {
                    if let Some(state) = self.state.as_mut() {
                        state.proxy = proxy;
                    }
                }
                Event::Config { config, autostart } => {
                    self.editor = Some(proxy_ui::Editor::new(config, autostart));
                }
                Event::Admin(admin) => self.admin = admin,
                Event::Journal(entries) => self.journal = entries,
                Event::Error(message) => self.error = Some(message),
                Event::Closing => self.closing = true,
                Event::Exited => {
                    self.engine = None;
                    self.state = None;
                    if !self.closing && self.error.is_none() {
                        self.error = Some("Движок подключений завершился.".into());
                    }
                }
            }
        }
        if changed && let Some(tray) = &mut self.tray {
            tray.update(self.state.as_ref());
        }
        if self.engine.is_none() && (self.closing || app.windows().is_empty()) {
            app.quit();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() == tray::menu_window() {
            self.tray_menu(ui);
            return;
        }
        for slot in 0..PROFILE_FILES.len() {
            match ui.file_dialog_outcome(slot) {
                Some(cpui::FileDialogOutcome::Chosen([path])) => {
                    self.send(Command::SelectFile {
                        slot,
                        path: path.clone(),
                    });
                }
                Some(cpui::FileDialogOutcome::Unavailable) => {
                    self.error = Some("Windows не удалось открыть диалог выбора файла.".into());
                }
                _ => {}
            }
        }
        ui.row().fill().bg(BACKGROUND).children(|ui| {
            self.sidebar(ui);
            ui.column().w(1).h_fill().bg(BORDER);
            ui.scroll().fill().p(30).gap(20).children(|ui| {
                if let Some(message) = &self.error {
                    let mut retry = false;
                    ui.row()
                        .w_fill()
                        .gap(12)
                        .items_center()
                        .p(12)
                        .rounded(8)
                        .bg(SURFACE)
                        .border(1, BORDER)
                        .children(|ui| {
                            ui.text(message).w_fill().text_color(WARNING);
                            retry = self.engine.is_none()
                                && ui.button("Повторить").outline().small().clicked();
                        });
                    if retry {
                        self.start(ui.waker());
                    }
                }
                match self.page {
                    Page::Connections => self.connections(ui),
                    Page::Settings => self.settings(ui),
                    Page::ProxySettings => {
                        if ui.button("К настройкам").link().clicked() {
                            self.page = Page::Settings;
                        }
                        if let Some(editor) = self.editor.as_mut()
                            && let Some(command) =
                                editor.show(ui, &self.admin, !self.closing && self.engine.is_some())
                        {
                            self.send(command);
                        }
                    }
                    Page::Diagnostics => {
                        if ui.button("К подключениям").link().clicked() {
                            self.page = Page::Connections;
                        }
                        if let Some(command) = proxy_ui::diagnostics(
                            ui,
                            self.state.as_ref().map(|state| &state.proxy),
                            !self.closing && self.engine.is_some(),
                        ) {
                            self.send(command);
                        }
                    }
                    Page::Journal => self.journal(ui),
                }
            });
        });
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
        .min_size(800, 480)
        .appearance(Appearance::Dark)
        .theme(theme())
        .icon(icon)
}

fn run_app() -> anyhow::Result<()> {
    let instance = match SingleInstance::acquire(APP_ID)? {
        Acquired::Held(instance) => instance,
        Acquired::Forwarded => return Ok(()),
    };
    let lock = platform::Handle::legacy_mutex()?;
    let icon = brand::window_icon()?;
    cpui::run(
        window_options(icon.clone()),
        Desktop::new(icon, instance, lock),
    )?;
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--kitsune-session") {
        std::process::exit(if vpn::elevated_worker(&args[1..]).is_ok() {
            0
        } else {
            14
        });
    }
    if let Err(error) = run_app() {
        platform::application_error(&format!("{error:#}"));
    }
}
