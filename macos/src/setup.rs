use crate::{MUTED, WARNING, config::*, ssh};
use anyhow::{Context, Result, ensure};
use cpui::{Ui, Waker};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

fn checked(c: &ProxyConfig) -> Result<()> {
    c.validate()?;
    ensure!(
        safe_name(&c.host)
            && !c.host.contains('_')
            && safe_name(&c.admin_user)
            && c.user != c.admin_user
            && c.user != "root"
            && c.user.len() <= 32
            && c.user
                .starts_with(|v: char| v.is_ascii_lowercase() || v == '_')
            && c.user
                .bytes()
                .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || b"_-".contains(&v)),
        "Проверьте адрес и имена пользователей."
    );
    ensure!(
        c.local_port >= 1024
            && c.pac_port >= 1024
            && c.remote_port >= 1024
            && c.ssh_port != c.remote_port,
        "Проверьте порты прокси и SSH."
    );
    Ok(())
}
fn public_key(key: &Path) -> Result<String> {
    ensure!(!key.is_symlink(), "Недопустимый путь ключа.");
    if !key.exists() {
        ensure!(
            Command::new("/usr/bin/ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "kitsune-mac", "-f"])
                .arg(key)
                .stdin(Stdio::null())
                .output()?
                .status
                .success(),
            "Не удалось создать ключ."
        );
    }
    let public = Command::new("/usr/bin/ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(key)
        .output()?;
    ensure!(
        public.status.success(),
        "Не удалось прочитать ключ туннеля."
    );
    let text = std::str::from_utf8(&public.stdout)?;
    let b = text
        .split_whitespace()
        .nth(1)
        .context("Нет открытого ключа.")?;
    ensure!(
        text.starts_with("ssh-ed25519 ")
            && b.bytes()
                .all(|v| v.is_ascii_alphanumeric() || b"+/=".contains(&v)),
        "Неверный формат ключа."
    );
    Ok(format!("ssh-ed25519 {b}"))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Action {
    Probe,
    Existing,
    Full,
}

pub(crate) fn provision(
    c: &ProxyConfig,
    action: Action,
    root: &Path,
    identity: Option<&Path>,
    add_admin: bool,
) -> Result<Option<[PathBuf; 3]>> {
    checked(c)?;
    let dir = root.join(format!(
        "proxy-{}-{}-{}",
        c.host.to_ascii_lowercase(),
        c.ssh_port,
        c.user
    ));
    fs::create_dir_all(&dir)?;
    ensure!(!dir.is_symlink(), "Недопустимый путь.");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let key = dir.join("tunnel_ed25519");
    let hosts = dir.join("known_hosts");
    let cfg = dir.join("config.json");
    let tmp = tempfile::tempdir()?;
    let ask = tmp.path().join("askpass");
    atomic_write(&ask, include_bytes!("askpass.sh"))?;
    fs::set_permissions(&ask, fs::Permissions::from_mode(0o700))?;
    let known = dir.parent().unwrap().join(format!(
        "known-{}-{}",
        c.host.to_ascii_lowercase(),
        c.ssh_port
    ));
    if !known.exists() {
        atomic_write(&known, b"")?;
    }
    let admin = if c.admin_user == "root" {
        "bash -se"
    } else {
        "sudo -n bash -se"
    };
    let mut login = Command::new("/usr/bin/ssh");
    let admin_key = dir.join(format!("admin-{}", c.admin_user));
    if let Some(selected) = identity {
        let copy = tmp.path().join("admin");
        ssh::key(selected, &copy)?;
        login.args(["-o", "IdentitiesOnly=yes", "-i"]).arg(copy);
    } else if admin_key.is_file() {
        login
            .args(["-o", "IdentitiesOnly=yes", "-i"])
            .arg(&admin_key);
    }
    let probe = action == Action::Probe;
    let add_admin = add_admin && !probe;
    let mut script = String::new();
    if probe {
        login.args(["-o", "PreferredAuthentications=publickey"]);
    } else {
        let public = public_key(&key)?;
        script = format!(
            "{admin} <<'KK_PROXY_END'\nexport MODE={} TUNNEL_USER={} PROXY_PORT={} PUBKEY='{public}'\n{}\nKK_PROXY_END\n",
            if action == Action::Full {
                "full"
            } else {
                "existing"
            },
            c.user,
            c.remote_port,
            include_str!("setup.sh")
        );
        if add_admin {
            let public = public_key(&admin_key)?;
            script.push_str(&format!(
                r#"umask 077
cd "$HOME"
mkdir -p .ssh
test ! -L .ssh && test ! -L .ssh/authorized_keys || exit 1
touch .ssh/authorized_keys
grep -qxF '{public}' .ssh/authorized_keys || printf '\n%s\n' '{public}' >> .ssh/authorized_keys
"#
            ));
        }
    }
    let remote = if probe {
        "id -u | grep -qx 0 || sudo -n true"
    } else {
        "bash -se"
    };
    let mut child = login
        .args([
            "-T",
            "-F",
            "/dev/null",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=20",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "NumberOfPasswordPrompts=1",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "StrictHostKeyChecking=ask",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            &format!("UserKnownHostsFile=\"{}\"", known.display()),
            "-p",
            &c.ssh_port.to_string(),
            "-l",
            &c.admin_user,
            &c.host,
            remote,
        ])
        .env("LC_ALL", "C")
        .env("SSH_ASKPASS", &ask)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", ":0")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = input.write_all(script.as_bytes());
    });
    let result = child.wait_with_output()?;
    let err = String::from_utf8_lossy(&result.stderr);
    ensure!(
        !err.contains("Host key verification failed")
            && !err.contains("REMOTE HOST IDENTIFICATION HAS CHANGED"),
        "Ключ сервера не подтверждён или изменился."
    );
    ensure!(
        !err.contains("Permission denied"),
        "Сервер отклонил вход администратора."
    );
    ensure!(
        !err.contains("sudo:"),
        "Требуется root или sudo без дополнительного пароля."
    );
    if probe {
        ensure!(
            result.status.success(),
            "Не удалось подтвердить доступ по ключу с правами root или sudo."
        );
        return Ok(None);
    }
    ensure!(
        result.status.success()
            && String::from_utf8_lossy(&result.stdout).contains("Kitsune Killer: сервер готов"),
        "Настройка не завершена. Проверьте права, тип сервера и наличие пользователя tunnel."
    );
    if add_admin {
        let verified = Command::new("/usr/bin/ssh")
            .args([
                "-T",
                "-F",
                "/dev/null",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=12",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                &format!("UserKnownHostsFile=\"{}\"", known.display()),
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-i",
            ])
            .arg(&admin_key)
            .args([
                "-p",
                &c.ssh_port.to_string(),
                "-l",
                &c.admin_user,
                &c.host,
                "true",
            ])
            .output()?;
        ensure!(
            verified.status.success(),
            "Сервер настроен, но вход по новому ключу администратора не подтверждён."
        );
    }
    let trusted = read(&known)?;
    let staged_hosts = tmp.path().join("known_hosts");
    atomic_write(&staged_hosts, &trusted)?;
    let stage = tmp.path().join("config.json");
    save(&stage, c)?;
    let mut files = Files::default();
    files.paths[4] = stage;
    files.paths[5] = key.clone();
    files.paths[6] = staged_hosts;
    let p = ssh::prepare(&files, 1, false)?;
    let mut check = Command::new("/usr/bin/ssh")
        .args(["-vvv", "-T", "-F"])
        .arg(p.tmp.path().join("ssh.conf"))
        .args([
            "-o",
            "ConnectTimeout=12",
            "-W",
            &format!("127.0.0.1:{}", c.remote_port),
            "kk-proxy",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let (tx, rx) = mpsc::channel();
    let stderr = check.stderr.take().unwrap();
    use std::io::{BufRead, BufReader};
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("channel 0: open confirm")
                || line.contains("channel_input_open_confirmation: channel 0")
            {
                let _ = tx.send(());
                break;
            }
        }
    });
    let ok = rx.recv_timeout(Duration::from_secs(22)).is_ok();
    let _ = check.kill();
    let _ = check.wait();
    ensure!(
        ok,
        "Команда выполнена, но порт прокси недоступен. Проверьте порт и права туннеля."
    );
    atomic_write(&hosts, &trusted)?;
    if cfg.exists() {
        atomic_write(&dir.join("config.previous.json"), &read(&cfg)?)?;
    }
    save(&cfg, c)?;
    Ok(Some([cfg, key, hosts]))
}

pub struct Form {
    c: ProxyConfig,
    port: String,
    remote: String,
    local: String,
    pac: String,
    advanced: bool,
    action: Action,
    add_admin: bool,
    pub identity: Option<PathBuf>,
    rx: Option<mpsc::Receiver<Result<Option<[PathBuf; 3]>>>>,
    pub status: String,
    pub import: bool,
}
impl Form {
    pub fn new(files: &Files) -> Self {
        let c = files.proxy_source().unwrap_or_default();
        Self {
            port: c.ssh_port.to_string(),
            remote: c.remote_port.to_string(),
            local: c.local_port.to_string(),
            pac: c.pac_port.to_string(),
            c,
            advanced: false,
            action: Action::Existing,
            identity: None,
            add_admin: false,
            rx: None,
            status: String::new(),
            import: files.complete(1),
        }
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }
    pub fn poll(&mut self, files: &mut Files) -> bool {
        let Some(rx) = &self.rx else { return false };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(_) => Err(anyhow::anyhow!("Настройка прервана.")),
        };
        self.rx = None;
        let result = result.and_then(|paths| {
            let Some(paths) = paths else { return Ok(false) };
            let mut next = files.clone();
            next.paths[4..7].clone_from_slice(&paths);
            save(&Files::path()?, &next)?;
            *files = next;
            Ok(true)
        });
        match result {
            Ok(false) => {
                self.status = "Вход по ключу и права администратора подтверждены.".into();
                false
            }
            Ok(true) => {
                self.status = "Порт проверен. Подключение прокси…".into();
                self.import = true;
                self.add_admin = false;
                self.identity = None;
                true
            }
            Err(e) => {
                self.status = e.to_string();
                false
            }
        }
    }
    pub fn show(&mut self, ui: &mut Ui<'_>, w: Option<Waker>, blocked: bool) {
        fn input(ui: &mut Ui<'_>, label: &str, val: &mut String, hint: &str) {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(label).text_color(MUTED);
                ui.text_input(val).w_fill().placeholder(hint);
            });
        }
        let mut start = false;
        ui.column()
            .w_fill()
            .p(18)
            .gap(12)
            .rounded(14)
            .bg(crate::SURFACE)
            .border(1, crate::BORDER)
            .disabled(blocked || self.busy())
            .children(|ui| {
                ui.row().w_fill().gap(12).children(|ui| {
                    input(
                        ui,
                        "Адрес SSH-сервера",
                        &mut self.c.host,
                        "server.example.com",
                    );
                    input(ui, "Порт SSH", &mut self.port, "22");
                });
                ui.row().w_fill().gap(12).children(|ui| {
                    input(ui, "Администратор", &mut self.c.admin_user, "root");
                    input(ui, "Пользователь туннеля", &mut self.c.user, "tunnel");
                });
                if ui
                    .button(if self.advanced {
                        "Скрыть порты"
                    } else {
                        "Порты прокси и PAC"
                    })
                    .link()
                    .small()
                    .clicked()
                {
                    self.advanced = !self.advanced;
                }
                if self.advanced {
                    ui.row().w_fill().gap(10).children(|ui| {
                        input(ui, "На сервере", &mut self.remote, "8888");
                        input(ui, "На Mac", &mut self.local, "8888");
                        input(ui, "PAC", &mut self.pac, "8889");
                    });
                }
                ui.row().items_center().gap(10).children(|ui| {
                    if ui
                        .button("Ключ администратора…")
                        .small()
                        .outline()
                        .clicked()
                    {
                        ui.show_file_dialog(7, cpui::FileDialog::open_file());
                    }
                    if let Some(path) = &self.identity {
                        ui.text(
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string(),
                        )
                        .truncate()
                        .w_fill();
                        if ui.button("Убрать").small().ghost().clicked() {
                            self.identity = None;
                        }
                    } else {
                        ui.text("Необязательно · admin_rsa").muted().text_size(13);
                    }
                });
                ui.checkbox(
                    &mut self.add_admin,
                    "Добавить отдельный ключ администратора для Mac",
                );
                ui.text("После сверки отпечатка SSH запросит пароль, если не подошёл ключ.")
                    .muted()
                    .text_size(13);
                ui.row().gap(12).children(|ui| {
                    if ui.button("Проверить ключ").outline().small().clicked() {
                        self.action = Action::Probe;
                        start = true;
                    }
                    if ui.button("Добавить Mac к прокси").small().clicked() {
                        self.action = Action::Existing;
                        start = true;
                    }
                    if ui.button("Настроить сервер").small().outline().clicked() {
                        self.action = Action::Full;
                        start = true;
                    }
                });
            });
        if start {
            let r = (|| -> Result<()> {
                self.c.host = self.c.host.trim().to_string();
                self.c.ssh_port = self.port.parse()?;
                self.c.local_port = self.local.parse()?;
                self.c.remote_port = self.remote.parse()?;
                self.c.pac_port = self.pac.parse()?;
                checked(&self.c)
            })();
            if let Err(e) = r {
                self.status = e.to_string()
            } else {
                self.status.clear();
                if self.action != Action::Probe {
                    ui.open_dialog("setup-confirm");
                }
            }
        }
        let message = if self.action == Action::Full {
            "Будут установлены Tinyproxy и настройки SSH на Debian/Ubuntu. Существующий конфиг Tinyproxy будет заменён."
        } else {
            "В существующий аккаунт туннеля будет добавлен открытый ключ Mac. Настройки Tinyproxy не изменятся."
        };
        let extra = if self.add_admin {
            " Будет добавлен отдельный ключ входа администратора без парольной фразы."
        } else {
            ""
        };
        let confirmed = ui
            .alert_dialog("setup-confirm", "Подтвердите изменение сервера")
            .description(format!(
                "{}@{} • {}{extra} Затем приложение проверит порт и включит прокси.",
                self.c.admin_user, self.c.host, message
            ))
            .confirm("Продолжить")
            .confirmed();
        if (confirmed || (start && self.action == Action::Probe && self.status.is_empty()))
            && !self.busy()
            && !blocked
        {
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let c = self.c.clone();
            let action = self.action;
            let identity = self.identity.clone();
            let add = self.add_admin;
            self.status = "Ожидание SSH и проверки прокси…".into();
            thread::spawn(move || {
                let r = Files::path().and_then(|path| {
                    provision(&c, action, path.parent().unwrap(), identity.as_deref(), add)
                });
                let _ = tx.send(r);
                if let Some(w) = w {
                    w.wake();
                }
            });
        }
        if !self.status.is_empty() {
            ui.text(&self.status).text_color(WARNING);
        }
    }
}
