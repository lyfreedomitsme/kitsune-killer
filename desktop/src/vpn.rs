use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read},
    net::TcpListener,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    config::{self, LOOPBACK, Paths},
    platform::{self, Handle},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Files {
    config: PathBuf,
    client: PathBuf,
    profile: PathBuf,
    digest: String,
}

#[derive(Clone)]
pub struct View {
    pub active: bool,
    pub ready: bool,
    pub busy: bool,
    pub complete: bool,
    pub title: String,
    pub detail: String,
    pub warning: String,
    pub files: [String; 3],
}

impl Files {
    pub fn load(paths: &Paths) -> Result<Self> {
        if let Some(selected) = config::load(&paths.data.join("kitsune.json"))? {
            return Ok(selected);
        }
        let mut files = Self::default();
        if let Ok(entries) = fs::read_dir(paths.roaming.join("Kitsune").join("profiles")) {
            let profiles: Vec<_> = entries
                .flatten()
                .map(|file| file.path())
                .filter(|file| extension(file, "json"))
                .take(2)
                .collect();
            if let [profile] = profiles.as_slice() {
                files.profile = profile.clone();
            }
        }
        Ok(files)
    }

    pub fn select(&mut self, paths: &Paths, slot: usize, file: PathBuf) -> Result<()> {
        ensure!(
            file.is_absolute() && file.is_file(),
            "Выберите существующий файл."
        );
        let mut next = self.clone();
        match slot {
            0 if extension(&file, "conf") => next.config = file,
            1 if client_name(&file) => {
                next.digest = file_hash(File::open(&file)?)?;
                next.client = file;
            }
            2 if extension(&file, "json") => next.profile = file,
            _ => anyhow::bail!("Выберите файл подходящего типа."),
        }
        config::save(&paths.data.join("kitsune.json"), &next)?;
        *self = next;
        Ok(())
    }

    pub fn idle(&self, warning: Option<String>) -> View {
        let files = [&self.config, &self.client, &self.profile].map(|path| {
            path.file_name()
                .filter(|_| path.is_file())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let complete = files.iter().all(|name| !name.is_empty());
        let (title, detail) = match &warning {
            Some(message) => ("Требуется внимание", message.as_str()),
            None if complete => ("VPN отключён", "Windows запросит разрешение на запуск VPN."),
            None => (
                "Настройте рабочий VPN",
                "Выберите три файла на экране настроек.",
            ),
        };
        View {
            active: false,
            ready: false,
            busy: false,
            complete,
            title: title.into(),
            detail: detail.into(),
            warning: warning.unwrap_or_default(),
            files,
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.config.is_file() && self.client.is_file() && self.profile.is_file(),
            "Выберите конфигурацию SSH, клиент и профиль."
        );
        let _ = checked_client(&self.client, &self.digest)?;
        validate_profile(&self.profile)
    }
}

fn extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
}

fn client_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("kitsune.exe"))
}

fn file_hash(mut file: File) -> Result<String> {
    let mut sha = Sha256::new();
    let mut buffer = [0; 32768];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sha.update(&buffer[..count]);
    }
    Ok(format!("{:X}", sha.finalize()))
}

fn checked_client(path: &Path, digest: &str) -> Result<File> {
    ensure!(
        path.is_absolute() && client_name(path),
        "Выберите доверенный kitsune.exe."
    );
    // Keep the handle open across the launch so the checked executable cannot be replaced.
    let locked = OpenOptions::new().read(true).share_mode(1).open(path)?;
    ensure!(
        file_hash(locked.try_clone()?)?.eq_ignore_ascii_case(digest),
        "Клиент изменился. Выберите доверенный kitsune.exe ещё раз."
    );
    Ok(locked)
}

fn validate_profile(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && extension(path, "json"),
        "Выберите JSON-профиль Kitsune."
    );
    let profile: serde_json::Value = config::load(path)?.context("Профиль Kitsune отсутствует.")?;
    ensure!(
        profile["server"].as_str() == Some(LOOPBACK),
        "В профиле Kitsune укажите сервер {LOOPBACK}."
    );
    Ok(())
}

fn forwarding_host(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path)?;
    let mut host = None;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.split('#').next().unwrap_or_default();
        let fields: Vec<_> = line
            .split(|c: char| c.is_whitespace() || c == '=')
            .filter(|field| !field.is_empty())
            .collect();
        match fields.as_slice() {
            [directive, name] if directive.eq_ignore_ascii_case("Host") => {
                host = name
                    .as_bytes()
                    .first()
                    .filter(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .filter(|_| {
                        name.bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
                    })
                    .map(|_| *name);
            }
            [directive, ..]
                if directive.eq_ignore_ascii_case("Host")
                    || directive.eq_ignore_ascii_case("Match") =>
            {
                host = None
            }
            [directive, address, ..]
                if directive.eq_ignore_ascii_case("LocalForward") && *address == LOOPBACK =>
            {
                if let Some(host) = host {
                    return Ok(host.to_owned());
                }
            }
            _ => {}
        }
    }
    anyhow::bail!("В конфигурации SSH не найден сервер с перенаправлением на {LOOPBACK}.")
}

struct ManagedChild(Child);
impl Drop for ManagedChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

enum RelayMessage {
    Listening,
    Failed(&'static str),
}

fn relay_messages(child: &mut ManagedChild) -> mpsc::Receiver<RelayMessage> {
    let (send, receive) = mpsc::channel();
    if let Some(stderr) = child.0.stderr.take() {
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let message = if line.contains("Local forwarding listening on 127.0.0.1 port 18443")
                {
                    RelayMessage::Listening
                } else if line.contains("Permission denied") {
                    RelayMessage::Failed("SSH отклонил ключ. Проверьте доступ и ssh-agent.")
                } else if line.contains("Host key verification failed") {
                    RelayMessage::Failed("Ключ сервера не совпал. Проверьте файл известных узлов.")
                } else if line.contains("Address already in use") {
                    RelayMessage::Failed("Порт 18443 уже занят.")
                } else {
                    continue;
                };
                if send.send(message).is_err() {
                    break;
                }
            }
        });
    }
    receive
}

pub fn run(paths: Paths, files: Files, stopping: Arc<AtomicBool>, mut report: impl FnMut(View)) {
    let mut view = files.idle(None);
    let mut stage = |title: &str, detail: &str, ready: bool, busy: bool| {
        view.active = true;
        view.ready = ready;
        view.busy = busy;
        view.title = title.into();
        view.detail = detail.into();
        report(view.clone());
    };
    let result = run_session(&files, &stopping, &mut stage, &paths);
    let warning = result.err().map(|error| format!("{error:#}"));
    if let Some(message) = &warning {
        paths.log(format!("Kitsune VPN: {message}"));
    } else if view.active {
        paths.log("Kitsune VPN отключён");
    }
    report(files.idle(warning));
}

fn run_session(
    files: &Files,
    stopping: &AtomicBool,
    stage: &mut impl FnMut(&str, &str, bool, bool),
    paths: &Paths,
) -> Result<()> {
    files.validate()?;
    ensure!(
        !platform::kitsune_adapter_up()? && !platform::kitsune_process_exists()?,
        "Отключите текущую сессию Kitsune перед запуском."
    );
    drop(TcpListener::bind(LOOPBACK).context("Порт 18443 уже занят.")?);
    let host = forwarding_host(&files.config)?;
    let ssh = platform::system_exe("OpenSSH\\ssh.exe")?;
    stage(
        "Подключаемся к серверу",
        "Открываем локальный SSH-туннель.",
        false,
        true,
    );
    let mut relay = ManagedChild(
        platform::quiet_command(&ssh)
            .current_dir(
                files
                    .config
                    .parent()
                    .context("Папка конфигурации SSH недоступна.")?,
            )
            .args(["-v", "-F"])
            .arg(&files.config)
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=20",
                "-o",
                "ServerAliveCountMax=3",
                "-N",
                "-T",
                &host,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let messages = relay_messages(&mut relay);
    let until = Instant::now() + Duration::from_secs(35);
    let mut last_error = "SSH не открыл порт. Проверьте сервер, ключ и конфигурацию.";
    loop {
        if stopping.load(Ordering::Acquire) {
            return Ok(());
        }
        match messages.recv_timeout(Duration::from_millis(150)) {
            Ok(RelayMessage::Listening) => break,
            Ok(RelayMessage::Failed(message)) => last_error = message,
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("{last_error}"),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
        ensure!(Instant::now() < until, "{last_error}");
    }
    stage(
        "Подтвердите запуск VPN",
        "Windows запросит разрешение на запуск клиента.",
        false,
        true,
    );
    let id = uuid::Uuid::new_v4().simple().to_string();
    let stop = Handle::stop_event(&event_name(&id), true)?;
    let executable = std::env::current_exe()?;
    let worker = platform::elevated(
        &executable,
        &[
            "--kitsune-session".into(),
            std::process::id().to_string().into(),
            relay.0.id().to_string().into(),
            id.into(),
            files.client.clone().into(),
            files.profile.clone().into(),
            files.digest.clone().into(),
        ],
    )?;

    let result = (|| {
        let until = Instant::now() + Duration::from_secs(40);
        let mut last = None;
        let mut connected_once = false;
        loop {
            if stopping.load(Ordering::Acquire) {
                stage(
                    "Отключаем VPN",
                    "Завершаем клиент VPN и SSH-туннель.",
                    false,
                    true,
                );
                return Ok(());
            }
            ensure!(
                relay.0.try_wait()?.is_none(),
                "Связь с личным сервером прервалась."
            );
            ensure!(
                !worker.ended(),
                "Kitsune завершил работу. Код {}.",
                worker.exit_code()
            );
            let ready = platform::kitsune_adapter_up()? && platform::relay_connected()?;
            if !ready && !connected_once && Instant::now() >= until {
                anyhow::bail!("Время ожидания истекло. Проверьте личный сервер и профиль Kitsune.");
            }
            if last != Some(ready) {
                if ready {
                    connected_once = true;
                    stage(
                        "VPN подключён",
                        "Адаптер Kitsune активен, связь с туннелем установлена.",
                        true,
                        false,
                    );
                    paths.log("Kitsune VPN подключён");
                } else {
                    stage(
                        "Ждём сеть Kitsune",
                        "SSH-туннель открыт. Ожидаем рабочую сеть.",
                        false,
                        !connected_once,
                    );
                }
                last = Some(ready);
            }
            thread::sleep(Duration::from_millis(500));
        }
    })();
    stop.signal();
    worker.wait(14_000);
    result
}

fn event_name(id: &str) -> String {
    format!("KitsuneKiller-vpn-{id}")
}

pub fn elevated_worker(args: &[OsString]) -> Result<()> {
    let [parent, relay, id, client, profile, digest] = args else {
        anyhow::bail!("Неверные параметры VPN.");
    };
    let parent = parent.to_string_lossy().parse()?;
    let relay = relay.to_string_lossy().parse()?;
    let id = id.to_string_lossy();
    ensure!(
        id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Неверный идентификатор VPN."
    );
    let parent = Handle::checked_process(parent, &std::env::current_exe()?)?;
    let relay = Handle::checked_process(relay, &platform::system_exe("OpenSSH\\ssh.exe")?)?;
    let stop = Handle::stop_event(&event_name(&id), false)?;
    ensure!(
        !stop.ended() && !parent.ended() && !relay.ended() && !platform::kitsune_adapter_up()?,
        "Сессия уже завершена или запущена."
    );
    let client = Path::new(client);
    let profile = Path::new(profile);
    let _locked = checked_client(client, &digest.to_string_lossy())?;
    validate_profile(profile)?;
    let mut vpn = ManagedChild(
        platform::quiet_command(client)
            .current_dir(client.parent().context("Папка Kitsune недоступна.")?)
            .args(["client", "-config"])
            .arg(profile)
            .arg("-watch-stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    loop {
        ensure!(
            vpn.0.try_wait()?.is_none(),
            "Клиент Kitsune завершил работу."
        );
        if stop.wait(250) || parent.ended() || relay.ended() {
            break;
        }
    }
    drop(vpn.0.stdin.take());
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until && vpn.0.try_wait()?.is_none() {
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_legacy_fields_and_checks_selected_client() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let data = directory.path().to_path_buf();
        let paths = Paths {
            data: data.clone(),
            home: data.clone(),
            roaming: data.clone(),
        };
        let ssh = data.join("ssh.conf");
        fs::write(
            &ssh,
            "Host relay\n  LocalForward 127.0.0.1:18443 internal:443\n",
        )?;
        assert_eq!(forwarding_host(&ssh)?, "relay");
        let client = data.join("kitsune.exe");
        fs::write(&client, "fixture only")?;
        let profile = data.join("work.json");
        fs::write(&profile, r#"{"server":"127.0.0.1:18443"}"#)?;
        let mut files = Files::default();
        for (index, path) in [ssh, client.clone(), profile].into_iter().enumerate() {
            files.select(&paths, index, path)?;
        }
        let loaded = Files::load(&paths)?;
        assert!(loaded.idle(None).complete);
        loaded.validate()?;
        fs::write(&client, "changed")?;
        assert!(loaded.validate().is_err());
        Ok(())
    }
}
