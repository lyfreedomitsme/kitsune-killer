use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
};

use anyhow::Result;
use cpui::Waker;
use tokio::{
    sync::{mpsc as async_mpsc, watch},
    task::JoinHandle,
};

use crate::{
    config::{Paths, ProxyConfig},
    integrations,
    proxy::{self, View as Proxy},
    ssh,
    vpn::{self, View as Vpn},
};

#[derive(Clone)]
pub struct State {
    pub vpn: Vpn,
    pub proxy: Proxy,
}

#[derive(Default)]
pub struct Admin {
    pub busy: bool,
    pub text: String,
    pub manual: Option<String>,
    pub can_disable: bool,
}

pub enum Event {
    State(State),
    Vpn(Vpn),
    Proxy(Proxy),
    Config {
        config: ProxyConfig,
        autostart: bool,
    },
    Admin(Admin),
    Journal(Vec<String>),
    Error(String),
    Closing,
    Exited,
}

pub enum Command {
    VpnToggle,
    SelectFile {
        slot: usize,
        path: PathBuf,
    },
    ProxyToggle,
    ProxyRefresh,
    ProxyReconnect,
    Save {
        config: ProxyConfig,
        autostart: bool,
    },
    Admin {
        config: ProxyConfig,
        action: ssh::Action,
    },
    AdminDone {
        config: ProxyConfig,
        result: Result<ssh::ResultView>,
    },
    Journal,
    Quit,
}

#[derive(Clone)]
struct Reporter {
    send: mpsc::Sender<Event>,
    waker: Waker,
}

impl Reporter {
    fn emit(&self, event: Event) {
        if self.send.send(event).is_ok() {
            self.waker.wake();
        }
    }

    fn failure(&self, error: anyhow::Error) {
        self.emit(Event::Error(format!("{error:#}")));
    }
}

pub struct Engine {
    input: async_mpsc::UnboundedSender<Command>,
    pub events: Receiver<Event>,
}

impl Engine {
    pub fn spawn(waker: Waker) -> io::Result<Self> {
        let (input, commands) = async_mpsc::unbounded_channel();
        let (send, events) = mpsc::channel();
        let controller = input.clone();
        let report = Reporter { send, waker };
        thread::Builder::new()
            .name("kitsune-connections".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build();
                match result {
                    Ok(runtime) => {
                        if let Err(error) =
                            runtime.block_on(run(controller, commands, report.clone()))
                        {
                            report.failure(error);
                        }
                    }
                    Err(error) => report.failure(error.into()),
                }
                report.emit(Event::Exited);
            })?;
        Ok(Self { input, events })
    }

    pub fn send(&mut self, command: Command) -> io::Result<()> {
        self.input
            .send(command)
            .map_err(|_| io::Error::other("Движок подключений завершился."))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.input.send(Command::Quit);
    }
}

struct VpnJob {
    stop: Arc<AtomicBool>,
    task: JoinHandle<()>,
}
impl VpnJob {
    fn start(paths: Paths, files: vpn::Files, report: Reporter) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let task = tokio::task::spawn_blocking(move || {
            vpn::run(paths, files, stopping, |view| report.emit(Event::Vpn(view)));
        });
        Self { stop, task }
    }

    fn signal(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct ProxyJob {
    stop: watch::Sender<bool>,
    refresh: async_mpsc::UnboundedSender<()>,
    task: JoinHandle<()>,
}
impl ProxyJob {
    fn start(paths: Paths, cfg: ProxyConfig, report: Reporter) -> Self {
        let (stop, stop_rx) = watch::channel(false);
        let (refresh, refresh_rx) = async_mpsc::unbounded_channel();
        let task = tokio::spawn(proxy::run(paths, cfg, stop_rx, refresh_rx, move |view| {
            report.emit(Event::Proxy(view))
        }));
        Self {
            stop,
            refresh,
            task,
        }
    }

    async fn finish(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

struct Controller {
    paths: Paths,
    files: vpn::Files,
    config: ProxyConfig,
    vpn: Option<VpnJob>,
    proxy: Option<ProxyJob>,
    admin: Option<JoinHandle<()>>,
    checked_admin: Option<(String, u16, String)>,
    input: async_mpsc::UnboundedSender<Command>,
    report: Reporter,
}

async fn run(
    input: async_mpsc::UnboundedSender<Command>,
    mut commands: async_mpsc::UnboundedReceiver<Command>,
    report: Reporter,
) -> Result<()> {
    let paths = Paths::from_environment()?;
    let config = match ProxyConfig::load(&paths) {
        Ok(config) => config,
        Err(error) => {
            report.failure(error);
            ProxyConfig::default()
        }
    };
    let files = match vpn::Files::load(&paths) {
        Ok(files) => files,
        Err(error) => {
            report.failure(error);
            vpn::Files::default()
        }
    };
    for result in [
        integrations::recover(&paths),
        integrations::migrate_autostart(),
    ] {
        if let Err(error) = result {
            report.failure(error);
        }
    }

    let mut state = Controller {
        paths,
        files,
        config,
        vpn: None,
        proxy: None,
        admin: None,
        checked_admin: None,
        input,
        report,
    };
    state.send_config();
    state.report.emit(Event::State(State {
        vpn: state.files.idle(None),
        proxy: Proxy::idle(&state.config, &state.paths, None),
    }));
    if state.config.start_proxy_on_launch
        && let Err(error) = state.start_proxy()
    {
        state.paths.log(format!("Автозапуск SSH-прокси: {error:#}"));
        state.report.failure(error);
    }
    while let Some(command) = commands.recv().await {
        if matches!(command, Command::Quit) {
            break;
        }
        if let Err(error) = state.handle(command).await {
            state.report.failure(error);
        }
    }

    state.report.emit(Event::Closing);
    if let Some(task) = state.admin.take() {
        task.abort();
    }
    if let Some(job) = &state.vpn {
        job.signal();
    }
    if let Some(job) = state.proxy.take() {
        job.finish().await;
    }
    if let Some(job) = state.vpn.take() {
        let _ = job.task.await;
    }
    Ok(())
}

impl Controller {
    fn send_config(&self) {
        self.report.emit(Event::Config {
            config: self.config.clone(),
            autostart: integrations::autostart(),
        });
    }

    fn start_proxy(&mut self) -> Result<()> {
        anyhow::ensure!(
            self.config.configured(&self.paths),
            "Укажите адрес SSH-сервера и создайте ключ туннеля."
        );
        self.config.validate()?;
        self.proxy = Some(ProxyJob::start(
            self.paths.clone(),
            self.config.clone(),
            self.report.clone(),
        ));
        Ok(())
    }

    async fn stop_proxy(&mut self) -> bool {
        if let Some(job) = self.proxy.take() {
            let running = !job.task.is_finished();
            job.finish().await;
            running
        } else {
            false
        }
    }

    async fn change_config(&mut self, config: ProxyConfig, launch: bool) -> Result<()> {
        config.validate()?;
        config.save(&self.paths)?;
        let running = self.stop_proxy().await;
        self.config = config;
        self.send_config();
        if (launch || running) && self.config.configured(&self.paths) {
            self.start_proxy()?;
        } else {
            self.report
                .emit(Event::Proxy(Proxy::idle(&self.config, &self.paths, None)));
        }
        Ok(())
    }

    async fn handle(&mut self, command: Command) -> Result<()> {
        match command {
            Command::VpnToggle => {
                if let Some(job) = &self.vpn
                    && !job.task.is_finished()
                {
                    job.signal();
                } else {
                    self.vpn = Some(VpnJob::start(
                        self.paths.clone(),
                        self.files.clone(),
                        self.report.clone(),
                    ));
                }
            }
            Command::SelectFile { slot, path } => {
                anyhow::ensure!(
                    self.vpn.as_ref().is_none_or(|job| job.task.is_finished()),
                    "Отключите VPN перед заменой файлов."
                );
                self.files.select(&self.paths, slot, path)?;
                self.report.emit(Event::Vpn(self.files.idle(None)));
            }
            Command::ProxyToggle => {
                if !self.stop_proxy().await {
                    self.start_proxy()?;
                }
            }
            Command::ProxyRefresh => {
                if let Some(job) = &self.proxy {
                    let _ = job.refresh.send(());
                }
            }
            Command::ProxyReconnect => {
                self.stop_proxy().await;
                self.start_proxy()?;
            }
            Command::Save { config, autostart } => {
                self.change_config(config, false).await?;
                integrations::set_autostart(autostart)?;
                self.send_config();
            }
            Command::Journal => self.report.emit(Event::Journal(self.paths.journal()?)),
            Command::Admin { mut config, action } => {
                if self.admin.as_ref().is_some_and(|job| !job.is_finished()) {
                    return Ok(());
                }
                config.validate()?;
                config.start_proxy_on_launch = self.config.start_proxy_on_launch;
                if matches!(action, ssh::Action::DisablePassword) {
                    anyhow::ensure!(
                        self.checked_admin.as_ref() == Some(&admin_identity(&config)),
                        "Сначала проверьте вход по ключу на этом сервере."
                    );
                }
                if matches!(action, ssh::Action::Forget) {
                    self.stop_proxy().await;
                }
                self.checked_admin = None;
                let tx = self.input.clone();
                let paths = self.paths.clone();
                let report = self.report.clone();
                self.admin = Some(tokio::spawn(async move {
                    let result = ssh::manage(&paths, &config, action, |note| {
                        report.emit(Event::Admin(Admin {
                            text: note.into(),
                            busy: true,
                            ..Admin::default()
                        }))
                    })
                    .await;
                    let _ = tx.send(Command::AdminDone { config, result });
                }));
                self.report.emit(Event::Admin(Admin {
                    text: "Выполняем операцию…".into(),
                    busy: true,
                    ..Admin::default()
                }));
            }
            Command::AdminDone { config, result } => {
                self.admin = None;
                let mut status = Admin::default();
                match result {
                    Ok(ssh::ResultView::Manual(command)) => {
                        status.text = "Команда для ручной настройки готова.".into();
                        status.manual = Some(command);
                    }
                    Ok(ssh::ResultView::Text(text)) => status.text = text,
                    Ok(ssh::ResultView::Setup) => {
                        status.text = match self.change_config(config, true).await {
                            Ok(()) => "Сервер настроен. Открываем SSH-прокси.".into(),
                            Err(error) => format!("Сервер настроен. Ошибка запуска: {error:#}"),
                        };
                    }
                    Ok(ssh::ResultView::Checked { password_enabled }) => {
                        status.can_disable = password_enabled != Some(false);
                        status.text = match password_enabled {
                            Some(true) => "Вход по ключу прошёл три раза. Вход по паролю включён.",
                            Some(false) => "Вход по ключу работает. Вход по паролю выключен.",
                            None => "Вход по ключу работает. Настройку входа по паролю определить не удалось.",
                        }.into();
                        if status.can_disable {
                            self.checked_admin = Some(admin_identity(&config));
                        }
                    }
                    Err(error) => {
                        status.text = format!("{error:#}");
                        self.paths.log(&status.text);
                    }
                }
                self.report.emit(Event::Admin(status));
                if !matches!(self.proxy.as_ref(), Some(job) if !job.task.is_finished()) {
                    self.report
                        .emit(Event::Proxy(Proxy::idle(&self.config, &self.paths, None)));
                }
            }
            Command::Quit => unreachable!("handled by controller loop"),
        }
        Ok(())
    }
}

fn admin_identity(config: &ProxyConfig) -> (String, u16, String) {
    (
        config.host.trim().into(),
        config.ssh_port,
        config.admin_user.trim().into(),
    )
}
