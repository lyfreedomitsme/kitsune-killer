use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use russh::{
    ChannelMsg,
    client::{self, KeyboardInteractiveAuthResponse},
    keys::{
        Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate,
        load_secret_key, ssh_key::LineEnding,
    },
};
use tokio::time::{sleep, timeout};
use zeroize::Zeroizing;

use crate::config::{self, Paths, ProxyConfig};

const SETUP: &str = include_str!("../../server/setup.sh");
const NO_PASSWORD: &str = include_str!("../../server/no-password.sh");
const AUTH_TIMEOUT: Duration = Duration::from_secs(22);

#[derive(Debug)]
struct KeyChanged;
impl std::fmt::Display for KeyChanged {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Ключ SSH-сервера изменился. Проверьте отпечаток на сервере.")
    }
}
impl std::error::Error for KeyChanged {}

#[derive(Debug)]
struct AuthDenied;
impl std::fmt::Display for AuthDenied {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("Сервер отклонил логин, пароль или ключ SSH.")
    }
}
impl std::error::Error for AuthDenied {}

pub struct HostVerifier {
    path: PathBuf,
    id: String,
}

static HOSTS: Mutex<()> = Mutex::new(());

fn pins(path: &Path) -> Result<BTreeMap<String, String>> {
    Ok(config::load(path)?.unwrap_or_default())
}

fn clean_fingerprint(value: &str) -> &str {
    value
        .trim()
        .strip_prefix("SHA256:")
        .unwrap_or(value.trim())
        .trim_end_matches('=')
}

impl client::Handler for HostVerifier {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, received: &PublicKeyOrCertificate) -> Result<bool> {
        let _lock = HOSTS.lock().expect("host keys lock");
        let mut keys = pins(&self.path)?;
        let fingerprint = received
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();
        if let Some(expected) = keys.get(&self.id) {
            if clean_fingerprint(expected) != clean_fingerprint(&fingerprint) {
                return Err(KeyChanged.into());
            }
        } else {
            keys.insert(self.id.clone(), clean_fingerprint(&fingerprint).into());
            config::save(&self.path, &keys)?;
        }
        Ok(true)
    }
}

pub type Session = client::Handle<HostVerifier>;

async fn connect(paths: &Paths, cfg: &ProxyConfig) -> Result<Session> {
    ensure!(!cfg.host.trim().is_empty(), "Укажите адрес SSH-сервера.");
    let id = format!("{}:{}", cfg.host.trim(), cfg.ssh_port);
    let known = pins(&paths.host_keys())?.contains_key(&id);
    let settings = || client::Config {
        keepalive_interval: Some(Duration::from_secs(20)),
        keepalive_max: 3,
        ..client::Config::default()
    };
    let connect_with = |settings| {
        client::connect(
            Arc::new(settings),
            (cfg.host.trim(), cfg.ssh_port),
            HostVerifier {
                id: id.clone(),
                path: paths.host_keys(),
            },
        )
    };
    let result = connect_with(settings()).await;
    if !known
        || !result
            .as_ref()
            .is_err_and(|error| error.downcast_ref::<KeyChanged>().is_some())
    {
        return result.context("SSH-соединение не установлено");
    }
    // Existing installations may have pinned a different algorithm offered by the same host.
    // Retry only with verifiers that still require exactly the stored fingerprint.
    for algorithm in settings().preferred.key.iter() {
        let mut candidate = settings();
        candidate.preferred.key = vec![algorithm.clone()].into();
        if let Ok(session) = connect_with(candidate).await {
            return Ok(session);
        }
    }
    Err(KeyChanged.into())
}

async fn key_auth(session: &mut Session, user: &str, paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        let Ok(key) = load_secret_key(path, None) else {
            continue;
        };
        let hash = if key.algorithm().is_rsa() {
            session
                .best_supported_rsa_hash()
                .await?
                .flatten()
                .or(Some(HashAlg::Sha256))
        } else {
            None
        };
        if session
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await?
            .success()
        {
            return Ok(());
        }
    }
    Err(AuthDenied.into())
}

async fn password_auth(session: &mut Session, user: &str, password: &str) -> Result<()> {
    if session
        .authenticate_password(user, password)
        .await?
        .success()
    {
        return Ok(());
    }
    let mut reply = session
        .authenticate_keyboard_interactive_start(user, None::<String>)
        .await?;
    for _ in 0..4 {
        match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure { .. } => break,
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                if prompts
                    .iter()
                    .any(|prompt| prompt.echo || !prompt.prompt.to_lowercase().contains("password"))
                {
                    break;
                }
                reply = session
                    .authenticate_keyboard_interactive_respond(
                        prompts.iter().map(|_| password.to_owned()).collect(),
                    )
                    .await?;
            }
        }
    }
    Err(AuthDenied.into())
}

async fn authenticate(
    paths: &Paths,
    cfg: &ProxyConfig,
    user: &str,
    keys: &[PathBuf],
    password: Option<&str>,
) -> Result<Session> {
    timeout(AUTH_TIMEOUT, async {
        let mut session = connect(paths, cfg).await?;
        if let Some(password) = password {
            password_auth(&mut session, user, password).await?;
        } else {
            key_auth(&mut session, user, keys).await?;
        }
        Ok(session)
    })
    .await
    .context("Время ожидания SSH истекло.")?
}

pub async fn tunnel(paths: &Paths, cfg: &ProxyConfig) -> Result<Session> {
    authenticate(paths, cfg, cfg.user.trim(), &[paths.tunnel_key()], None).await
}

fn admin_keys(paths: &Paths) -> Vec<PathBuf> {
    std::iter::once(paths.admin_key())
        .chain(["id_ed25519", "id_ecdsa", "id_rsa"].map(|name| paths.home.join(".ssh").join(name)))
        .filter(|path| path.is_file())
        .collect()
}

async fn admin(paths: &Paths, cfg: &ProxyConfig, password: Option<&str>) -> Result<Session> {
    authenticate(
        paths,
        cfg,
        cfg.admin_user.trim(),
        &admin_keys(paths),
        password,
    )
    .await
}

fn public_key(path: &Path) -> Result<String> {
    let key = if path.exists() {
        load_secret_key(path, None)
            .with_context(|| format!("Ключ {} не читается. Проверьте файл.", path.display()))?
    } else {
        let mut key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
        key.set_comment("kitsune-killer");
        let text = key.to_openssh(LineEnding::LF)?;
        config::atomic_write(path, text.as_bytes())?;
        key
    };
    let public = key.public_key().to_openssh()?;
    let public_path = path.with_extension("pub");
    if std::fs::read_to_string(&public_path)
        .ok()
        .is_none_or(|old| old.trim() != public)
    {
        config::atomic_write(&public_path, format!("{public}\n").as_bytes())?;
    }
    Ok(public)
}

async fn exec(session: &Session, command: &str, script: Option<&str>) -> Result<(u32, String)> {
    timeout(
        Duration::from_secs(if script.is_some() { 600 } else { 25 }),
        async {
            let mut channel = session.channel_open_session().await?;
            channel.exec(true, command).await?;
            if let Some(script) = script {
                channel
                    .data(script.replace("\r\n", "\n").as_bytes())
                    .await?;
            }
            channel.eof().await?;
            const LOG_LIMIT: usize = 64 * 1024;
            let mut output = VecDeque::new();
            let mut code = u32::MAX;
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        let data = &data[data.len().saturating_sub(LOG_LIMIT)..];
                        let discard = (output.len() + data.len()).saturating_sub(LOG_LIMIT);
                        output.drain(..discard);
                        output.extend(data);
                    }
                    ChannelMsg::ExitStatus { exit_status } => code = exit_status,
                    ChannelMsg::Failure => anyhow::bail!("SSH-сервер отклонил выполнение команды."),
                    _ => {}
                }
            }
            Ok((
                code,
                String::from_utf8_lossy(output.make_contiguous()).into_owned(),
            ))
        },
    )
    .await
    .context("Команда на SSH-сервере не завершилась вовремя.")?
}

async fn privileged(session: &Session) -> Result<bool> {
    let (_, output) = exec(session,
        "if [ \"$(id -u)\" = 0 ]; then echo PT-ROOT; elif sudo -n true 2>/dev/null; then echo PT-SUDO; fi",
        None).await?;
    if output.lines().any(|line| line.trim() == "PT-ROOT") {
        Ok(true)
    } else if output.lines().any(|line| line.trim() == "PT-SUDO") {
        Ok(false)
    } else {
        anyhow::bail!("Для этой операции нужен root или sudo без пароля.")
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn setup_env(cfg: &ProxyConfig, public: &str) -> String {
    format!(
        "TUNNEL_USER={} PROXY_PORT={} PUBKEY={}",
        quote(cfg.user.trim()),
        cfg.remote_port,
        quote(public)
    )
}

async fn apply_script(
    session: &Session,
    root: bool,
    env: &str,
    script: &str,
    marker: &str,
    paths: &Paths,
) -> Result<()> {
    let command = format!("{}env {env} bash -s", if root { "" } else { "sudo -n " });
    let (code, output) = exec(session, &command, Some(script)).await?;
    paths.log(&output);
    if code != 0 || !output.contains(marker) {
        let reason = output
            .lines()
            .find_map(|line| line.strip_prefix("PT-ERROR:"))
            .or_else(|| output.lines().last())
            .unwrap_or("Сервер завершил команду с ошибкой.")
            .trim();
        anyhow::bail!("{reason}");
    }
    Ok(())
}

async fn password_enabled(session: &Session, root: bool) -> Result<Option<bool>> {
    let (_, state) = exec(
        session,
        &format!("{}sshd -T 2>/dev/null", if root { "" } else { "sudo -n " }),
        None,
    )
    .await?;
    Ok(state.lines().find_map(|line| match line.trim() {
        "passwordauthentication yes" => Some(true),
        "passwordauthentication no" => Some(false),
        _ => None,
    }))
}

async fn add_admin_key(session: &Session, paths: &Paths) -> Result<()> {
    let key = quote(&public_key(&paths.admin_key())?);
    let cmd = format!(
        "umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && (grep -qxF {key} ~/.ssh/authorized_keys || printf '%s\\n' {key} >> ~/.ssh/authorized_keys)"
    );
    let (code, _) = exec(session, &cmd, None).await?;
    ensure!(
        code == 0,
        "Не удалось записать публичный ключ в authorized_keys."
    );
    Ok(())
}

pub enum Action {
    Manual,
    Generate,
    Probe,
    Setup {
        password: Zeroizing<String>,
        install_admin_key: bool,
    },
    AddKey(Zeroizing<String>),
    Check,
    DisablePassword,
    Forget,
}

pub enum ResultView {
    Text(String),
    Manual(String),
    Setup,
    Checked { password_enabled: Option<bool> },
}

pub async fn manage(
    paths: &Paths,
    cfg: &ProxyConfig,
    action: Action,
    note: impl Fn(&str),
) -> Result<ResultView> {
    match action {
        Action::Manual => {
            let public = public_key(&paths.tunnel_key())?;
            let command = format!(
                "sudo env {} bash <<'KITSUNE_SETUP'\n{}\nKITSUNE_SETUP",
                setup_env(cfg, &public),
                SETUP.replace("\r\n", "\n")
            );
            Ok(ResultView::Manual(command))
        }
        Action::Generate => {
            public_key(&paths.tunnel_key())?;
            Ok(ResultView::Text("Ключ туннеля готов.".into()))
        }
        Action::Forget => {
            let _lock = HOSTS.lock().expect("host keys lock");
            let path = paths.host_keys();
            let mut keys = pins(&path)?;
            keys.remove(&format!("{}:{}", cfg.host.trim(), cfg.ssh_port));
            config::save(&path, &keys)?;
            Ok(ResultView::Text(
                "Отпечаток выбранного сервера удалён.".into(),
            ))
        }
        Action::Probe => {
            note("Проверяем вход администратора по ключу…");
            let session = admin(paths, cfg, None).await?;
            let root = privileged(&session).await?;
            Ok(ResultView::Text(
                if root {
                    "Вход по ключу работает. Доступ root подтверждён."
                } else {
                    "Вход по ключу работает. Доступ через sudo подтверждён."
                }
                .into(),
            ))
        }
        Action::Setup {
            password,
            install_admin_key,
        } => {
            note("Открываем SSH-сессию администратора…");
            let (session, password_used) = match admin(paths, cfg, None).await {
                Ok(session) => (session, false),
                Err(error)
                    if error.downcast_ref::<AuthDenied>().is_some() && !password.is_empty() =>
                {
                    (admin(paths, cfg, Some(&password)).await?, true)
                }
                Err(error) => return Err(error),
            };
            let root = privileged(&session).await?;
            let public = public_key(&paths.tunnel_key())?;
            note("Устанавливаем прокси и разрешаем локальный проброс…");
            apply_script(
                &session,
                root,
                &setup_env(cfg, &public),
                SETUP,
                "сервер готов",
                paths,
            )
            .await?;
            if password_used && install_admin_key {
                note("Добавляем и проверяем ключ администратора…");
                add_admin_key(&session, paths).await?;
                let _ = admin(paths, cfg, None).await?;
            }
            note("Проверяем ключ туннеля и удалённый порт…");
            let client = tunnel(paths, cfg).await?;
            let channel = timeout(
                Duration::from_secs(10),
                client.channel_open_direct_tcpip(
                    "127.0.0.1",
                    cfg.remote_port.into(),
                    "127.0.0.1",
                    0,
                ),
            )
            .await
            .context("Прокси на сервере не открыл порт.")??;
            channel.close().await?;
            Ok(ResultView::Setup)
        }
        Action::AddKey(password) => {
            ensure!(!password.is_empty(), "Введите пароль администратора.");
            let session = admin(paths, cfg, Some(&password)).await?;
            add_admin_key(&session, paths).await?;
            let _ = admin(paths, cfg, None).await?;
            Ok(ResultView::Text(
                "Ключ администратора добавлен. Вход по ключу проверен.".into(),
            ))
        }
        Action::Check | Action::DisablePassword => {
            let disabling = matches!(action, Action::DisablePassword);
            let mut result = None;
            for step in 1..=3 {
                note(&format!("Вход по ключу: {step} из 3…"));
                let session = admin(paths, cfg, None).await?;
                let root = privileged(&session).await?;
                if step == 3 {
                    result = Some((session, root));
                } else {
                    sleep(Duration::from_secs(3)).await;
                }
            }
            let (session, root) = result.expect("three checks");
            if disabling {
                note("Выключаем вход по паролю и проверяем повторный вход по ключу…");
                apply_script(
                    &session,
                    root,
                    "",
                    NO_PASSWORD,
                    "вход по паролю выключен",
                    paths,
                )
                .await?;
                let fresh = admin(paths, cfg, None).await
                    .context("SSH изменён. Повторный вход по ключу не прошёл. Подробности и путь к резервной копии в журнале.")?;
                let privileged_user = privileged(&fresh).await?;
                let enabled = password_enabled(&fresh, privileged_user).await?;
                ensure!(
                    enabled == Some(false),
                    "Не удалось подтвердить, что вход по паролю выключен."
                );
                return Ok(ResultView::Checked {
                    password_enabled: enabled,
                });
            }
            Ok(ResultView::Checked {
                password_enabled: password_enabled(&session, root).await?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use russh::{
        Channel, ChannelId,
        server::{self, Msg, Server as _, VerifiedPublicKey},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[derive(Clone)]
    struct Echo {
        port: u16,
    }

    impl server::Server for Echo {
        type Handler = Self;
        fn new_client(&mut self, _: Option<std::net::SocketAddr>) -> Self {
            self.clone()
        }
    }

    impl server::Handler for Echo {
        type Error = russh::Error;

        async fn auth_publickey(
            &mut self,
            user: &str,
            _: VerifiedPublicKey<'_>,
        ) -> Result<server::Auth, Self::Error> {
            if user == "tunnel" {
                Ok(server::Auth::Accept)
            } else {
                Ok(server::Auth::reject())
            }
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            _: Channel<Msg>,
            target: &str,
            port: u32,
            _: &str,
            _: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            if target == "127.0.0.1" && port == u32::from(self.port) {
                reply.accept().await;
            }
            Ok(())
        }

        async fn data(
            &mut self,
            channel: ChannelId,
            data: &[u8],
            session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            session.data(channel, data.to_vec())
        }
    }

    #[tokio::test]
    async fn ssh_key_pin_and_local_forward_round_trip() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().to_path_buf();
        let paths = Paths {
            data: root.clone(),
            home: root.clone(),
            roaming: root,
        };
        let _ = public_key(&paths.tunnel_key())?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let cfg = ProxyConfig {
            host: "127.0.0.1".into(),
            ssh_port: listener.local_addr()?.port(),
            ..ProxyConfig::default()
        };
        let port = cfg.remote_port;
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
        let server = Arc::new(server::Config {
            keys: vec![key],
            ..server::Config::default()
        });
        let task =
            tokio::spawn(async move { Echo { port }.run_on_socket(server, &listener).await });
        let session = tunnel(&paths, &cfg).await?;
        let channel = session
            .channel_open_direct_tcpip("127.0.0.1", port.into(), "127.0.0.1", 1000)
            .await?;
        let mut stream = channel.into_stream();
        stream.write_all(b"proxy round trip").await?;
        let mut buffer = [0; 16];
        timeout(Duration::from_secs(3), stream.read_exact(&mut buffer)).await??;
        assert_eq!(&buffer, b"proxy round trip");

        let saved = pins(&paths.host_keys())?;
        assert!(saved.contains_key(&format!("127.0.0.1:{}", cfg.ssh_port)));
        config::save(
            &paths.host_keys(),
            &BTreeMap::from([(format!("127.0.0.1:{}", cfg.ssh_port), "invalid".to_owned())]),
        )?;
        assert!(
            tunnel(&paths, &cfg).await.is_err(),
            "an unexpected host key must never be accepted"
        );
        task.abort();
        Ok(())
    }
}
