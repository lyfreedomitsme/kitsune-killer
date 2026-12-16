use std::{mem::size_of, ptr::null_mut, sync::mpsc};

use cpui::{
    Appearance, Color, IconName, Options, Scrollbar, Theme, Ui, Waker, Window,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    UI::WindowsAndMessaging::{
        GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    },
};

use crate::{ACCENT, BORDER, MUTED, Page, SURFACE, brand, engine::State, theme};

pub const TITLE: &str = "Kitsune Killer — меню трея";
const WIDTH: f32 = 224.0;
const HEIGHT: f32 = 256.0;

pub fn menu_window() -> Window {
    Window::named("tray-menu")
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Open(Page),
    Vpn,
    Proxy,
    Quit,
}

pub enum Click {
    Open,
    Menu(POINT),
}

pub struct Tray {
    icon: TrayIcon,
    clicks: mpsc::Receiver<Click>,
    connected: bool,
    tooltip: String,
}

fn icon(connected: bool) -> anyhow::Result<Icon> {
    let bitmap = brand::tray_icon(connected)?;
    let (width, height) = bitmap.size();
    Ok(Icon::from_rgba(bitmap.rgba().to_vec(), width, height)?)
}

impl Tray {
    pub fn new(waker: Waker) -> anyhow::Result<Self> {
        let icon = TrayIconBuilder::new()
            .with_tooltip("Kitsune Killer")
            .with_icon(icon(false)?)
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(false)
            .build()?;
        let (send, clicks) = mpsc::channel();
        TrayIconEvent::set_event_handler(Some(move |event| {
            let click = match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => Click::Open,
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } => Click::Menu(POINT {
                    x: position.x.round() as i32,
                    y: position.y.round() as i32,
                }),
                _ => return,
            };
            if send.send(click).is_ok() {
                waker.wake();
            }
        }));
        Ok(Self {
            icon,
            clicks,
            connected: false,
            tooltip: "Kitsune Killer".into(),
        })
    }

    pub fn clicks(&self) -> impl Iterator<Item = Click> + '_ {
        self.clicks.try_iter()
    }

    pub fn update(&mut self, state: Option<&State>) {
        let (connected, tooltip) = state
            .map(|state| {
                let vpn = if state.vpn.ready {
                    "VPN подключён"
                } else if !state.vpn.warning.is_empty() {
                    "Проверьте VPN"
                } else if state.vpn.active {
                    "VPN подключается"
                } else {
                    "VPN выключен"
                };
                (
                    is_connected(state),
                    format!("{vpn} · SSH-прокси: {}", state.proxy.title),
                )
            })
            .unwrap_or((false, "Kitsune Killer".into()));
        if connected != self.connected
            && let Ok(icon) = icon(connected)
            && self.icon.set_icon(Some(icon)).is_ok()
        {
            self.connected = connected;
        }
        if tooltip != self.tooltip && self.icon.set_tooltip(Some(&tooltip)).is_ok() {
            self.tooltip = tooltip;
        }
    }
}

fn proxy_connected(state: &State) -> bool {
    state.proxy.active
        && (state.proxy.ready || state.proxy.checks.first().is_some_and(|check| check.result))
}

fn is_connected(state: &State) -> bool {
    state.vpn.ready || proxy_connected(state)
}

fn heading(state: Option<&State>) -> &str {
    let Some(state) = state else {
        return "Загрузка состояния…";
    };
    if state.vpn.ready || proxy_connected(state) {
        if state.vpn.ready && proxy_connected(state) {
            "VPN и SSH-прокси подключены"
        } else if state.vpn.ready {
            "VPN подключён"
        } else {
            "SSH-прокси подключён"
        }
    } else if state.vpn.busy {
        &state.vpn.title
    } else if state.proxy.active {
        &state.proxy.title
    } else if state.vpn.active {
        &state.vpn.title
    } else if !state.vpn.warning.is_empty() {
        "VPN требует внимания"
    } else if state.proxy.title == "Ошибка прокси" {
        &state.proxy.title
    } else {
        "Подключения выключены"
    }
}

fn menu_theme() -> Theme {
    let mut menu_theme = theme().with_font_size(13);
    menu_theme.row_height = 24.0;
    menu_theme.control_height = 26.0;
    menu_theme.muted = Color::hex(0x2a2538);
    menu_theme
}

pub fn options(anchor: POINT) -> Options {
    Options::new(TITLE)
        .size(WIDTH, HEIGHT)
        .position(anchor.x as f32, anchor.y as f32)
        .decorations(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(true)
        .appearance(Appearance::Dark)
        .theme(menu_theme())
}

pub fn position(ui: &Ui<'_>, point: POINT) {
    let Ok(handle) = ui.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    let hwnd = window.hwnd.get() as _;
    let mut bounds = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // These calls use the live CPUI window and position it with physical coordinates on its monitor.
    let ok = unsafe {
        GetWindowRect(hwnd, &mut bounds) != 0
            && GetMonitorInfoW(
                MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            ) != 0
    };
    if !ok {
        return;
    }
    let work = monitor.rcWork;
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let x = (point.x - width + 12).clamp(work.left, (work.right - width).max(work.left));
    let y = if point.y - height - 8 >= work.top {
        point.y - height - 8
    } else {
        point.y + 8
    };
    let y = y.clamp(work.top, (work.bottom - height).max(work.top));
    if (bounds.left, bounds.top) != (x, y) {
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
            )
        };
    }
}

pub fn show(ui: &mut Ui<'_>, state: Option<&State>, closing: bool) -> Option<Action> {
    ui.with_theme(menu_theme(), |ui| contents(ui, state, closing))
}

fn contents(ui: &mut Ui<'_>, state: Option<&State>, closing: bool) -> Option<Action> {
    let connected = state.is_some_and(is_connected);
    let mut action = None;
    ui.scroll()
        .scrollbar(Scrollbar::Never)
        .fill()
        .bg(SURFACE)
        .border(1, BORDER)
        .p(7)
        .gap(4)
        .children(|ui| {
            ui.row().items_center().gap(7).px(2).py(2).children(|ui| {
                ui.canvas(27, 27)
                    .paint(|p| brand::tray_badge(p, 27.0, connected));
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text("Kitsune Killer").font_bold().text_size(13);
                    ui.text(heading(state))
                        .text_size(11)
                        .text_color(if connected { ACCENT } else { MUTED });
                });
            });

            let vpn_active = state.is_some_and(|state| state.vpn.active);
            let vpn_busy = state.is_some_and(|state| state.vpn.busy);
            let vpn_label = if vpn_active {
                "Отключить VPN"
            } else {
                "Подключить VPN"
            };
            let proxy_label = match state {
                Some(state) if state.proxy.active => "Выключить SSH-прокси",
                Some(state) if state.proxy.configured => "Включить SSH-прокси",
                _ => "Настроить SSH-прокси",
            };
            ui.column().w_fill().gap(3).children(|ui| {
                let vpn_button = ui
                    .button(vpn_label)
                    .w_fill()
                    .icon(IconName::Power)
                    .disabled(state.is_none() || closing || vpn_busy);
                if (if vpn_active {
                    vpn_button.outline()
                } else {
                    vpn_button.primary()
                })
                .clicked()
                {
                    action = Some(Action::Vpn);
                }
                if ui
                    .button(proxy_label)
                    .w_fill()
                    .outline()
                    .icon(IconName::Terminal)
                    .disabled(
                        state.is_none() || closing || state.is_some_and(|state| state.proxy.busy),
                    )
                    .clicked()
                {
                    action = Some(Action::Proxy);
                }
            });

            ui.separator();
            ui.column().w_fill().children(|ui| {
                for (page, text, icon) in [
                    (Page::Connections, "Подключения", IconName::Home),
                    (Page::Settings, "Настройки", IconName::Settings),
                    (
                        Page::Diagnostics,
                        "Диагностика SSH-прокси",
                        IconName::Terminal,
                    ),
                    (Page::Journal, "Журнал", IconName::List),
                ] {
                    ui.sidebar_item(&mut action, Some(Action::Open(page)), text)
                        .icon(icon);
                }
            });
            ui.separator();
            ui.sidebar_item(&mut action, Some(Action::Quit), "Выйти")
                .icon(IconName::Power)
                .disabled(closing);
        });
    action
}
