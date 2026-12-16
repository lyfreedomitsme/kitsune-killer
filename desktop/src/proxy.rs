use std::{net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    task::JoinSet,
    time::{interval, sleep, timeout},
};

use crate::{
    config::{Paths, ProxyConfig},
    integrations::{self, Routing},
    ssh,
};

#[derive(Clone)]
pub struct Check {
    pub title: &'static str,
    pub result: bool,
    pub detail: String,
}

#[derive(Clone)]
pub struct View {
    pub configured: bool,
    pub active: bool,
    pub ready: bool,
    pub busy: bool,
    pub title: String,
    pub detail: String,
    pub checks: Vec<Check>,
}

impl View {
    pub fn idle(cfg: &ProxyConfig, paths: &Paths, error: Option<String>) -> Self {
        let configured = cfg.configured(paths);
        let (title, detail) = match &error {
            Some(message) => ("Ошибка прокси", message.as_str()),
            None if configured => ("Выключен", "Для выбранных приложений и сайтов"),
            None => ("Без настроек", "Укажите адрес SSH-сервера и ключ туннеля."),
        };
        Self {
            configured,
            active: false,
            ready: false,
            busy: false,
            title: title.into(),
            detail: detail.into(),
            checks: Vec::new(),
        }
    }

    pub fn connecting() -> Self {
        Self {
            configured: true,
            active: true,
            ready: false,
            busy: false,
            title: "Подключение…".into(),
            detail: "Открываем SSH-туннель.".into(),
            checks: Vec::new(),
        }
    }
}

pub async fn run(
    paths: Paths,
    cfg: ProxyConfig,
    mut stop: watch::Receiver<bool>,
    mut refresh: mpsc::UnboundedReceiver<()>,
    mut report: impl FnMut(View),
) {
    report(View::connecting());
    let result = run_proxy(&paths, &cfg, &mut stop, &mut refresh, &mut report).await;
    let error = result.err().map(|error| format!("{error:#}"));
    if let Some(message) = &error {
        paths.log(format!("SSH-прокси: {message}"));
    } else {
        paths.log("SSH-прокси выключен");
    }
    report(View::idle(&cfg, &paths, error));
}

async fn run_proxy(
    paths: &Paths,
    cfg: &ProxyConfig,
    stop: &mut watch::Receiver<bool>,
    refresh: &mut mpsc::UnboundedReceiver<()>,
    report: &mut impl FnMut(View),
) -> Result<()> {
    cfg.validate()?;
    let tunnel_listener = TcpListener::bind(("127.0.0.1", cfg.local_port))
        .await
        .context("Локальный порт SSH-прокси недоступен.")?;
    let pac_listener = TcpListener::bind(("127.0.0.1", cfg.pac_port))
        .await
        .context("Локальный порт PAC недоступен.")?;
    let mut pac_tasks = JoinSet::new();
    pac_tasks.spawn(serve_pac(pac_listener, cfg.pac()));
    let routing =
        Routing::enable(paths, cfg).context("Не удалось применить настройки маршрутизации.")?;
    let mut backoff = 3;

    while !*stop.borrow() {
        let result = tokio::select! {
            _ = stop.changed() => break,
            result = ssh::tunnel(paths, cfg) => result,
        };
        let reason = match result {
            Ok(session) => {
                paths.log(format!(
                    "SSH-туннель подключён к {}:{}",
                    cfg.host, cfg.ssh_port
                ));
                backoff = 3;
                let connection = Connection {
                    paths,
                    cfg,
                    listener: &tunnel_listener,
                    routing: &routing,
                };
                let result = connection.run(session, stop, refresh, report).await;
                if *stop.borrow() {
                    break;
                }
                result
                    .err()
                    .map(|error| format!("{error:#}"))
                    .unwrap_or_else(|| "SSH-соединение прервалось.".into())
            }
            Err(error) => format!("{error:#}"),
        };
        paths.log(format!("SSH-туннель: {reason}"));
        report(View {
            title: "Соединение прервано".into(),
            detail: format!("{reason} Повтор через {backoff} сек."),
            checks: vec![Check {
                title: "SSH-туннель",
                result: false,
                detail: reason,
            }],
            ..View::connecting()
        });
        tokio::select! {
            _ = stop.changed() => break,
            _ = refresh.recv() => {},
            _ = sleep(Duration::from_secs(backoff)) => {},
        }
        backoff = (backoff * 2).min(60);
    }
    drop(routing);
    Ok(())
}

struct Connection<'a> {
    paths: &'a Paths,
    cfg: &'a ProxyConfig,
    listener: &'a TcpListener,
    routing: &'a Routing,
}

impl Connection<'_> {
    async fn run(
        &self,
        session: ssh::Session,
        stop: &mut watch::Receiver<bool>,
        refresh: &mut mpsc::UnboundedReceiver<()>,
        report: &mut impl FnMut(View),
    ) -> Result<()> {
        let session = Arc::new(session);
        let mut clients = JoinSet::new();
        let mut checks = JoinSet::new();
        let mut alive = interval(Duration::from_secs(2));
        let mut health = interval(Duration::from_secs(30));
        let mut last = View {
            title: "Проверка…".into(),
            detail: "SSH-туннель открыт.".into(),
            checks: vec![Check {
                title: "SSH-туннель",
                result: true,
                detail: "Порт проброса открыт.".into(),
            }],
            ..View::connecting()
        };
        report(last.clone());
        loop {
            tokio::select! {
                _ = stop.changed() => break,
                _ = alive.tick() => ensure!(!session.is_closed(), "SSH-соединение прервалось."),
                accepted = self.listener.accept() => {
                    let (stream, origin) = accepted?;
                    if clients.len() >= 128 { continue; }
                    let port = self.cfg.remote_port;
                    let session = session.clone();
                    clients.spawn(async move {
                        let channel = timeout(Duration::from_secs(12), session.channel_open_direct_tcpip(
                            "127.0.0.1", port.into(), origin.ip().to_string(), origin.port().into()
                        )).await??;
                        let mut stream = stream;
                        let mut remote = channel.into_stream();
                        copy_bidirectional(&mut stream, &mut remote).await?;
                        Ok::<(), anyhow::Error>(())
                    });
                }
                _ = clients.join_next(), if !clients.is_empty() => {},
                _ = health.tick() => {
                    if checks.is_empty() {
                        self.schedule_health(&mut checks);
                    }
                }
                request = refresh.recv() => {
                    if request.is_some() && checks.is_empty() {
                        last.detail = "Проверяем выход и маршрутизацию…".into();
                        report(last.clone());
                        self.schedule_health(&mut checks);
                    }
                }
                result = checks.join_next(), if !checks.is_empty() => {
                    if let Some(Ok(view)) = result {
                        last = view;
                        report(last.clone());
                    }
                }
            }
        }
        clients.abort_all();
        let _ = timeout(
            Duration::from_secs(1),
            session.disconnect(russh::Disconnect::ByApplication, "", ""),
        )
        .await;
        Ok(())
    }

    fn schedule_health(&self, checks: &mut JoinSet<View>) {
        let paths = self.paths.clone();
        let cfg = self.cfg.clone();
        let applied = self.routing.pac_applied();
        let foreign = self.routing.foreign_pac;
        checks.spawn(async move { diagnose(&paths, &cfg, applied, foreign).await });
    }
}

async fn serve_pac(listener: TcpListener, text: String) {
    let text: Arc<str> = text.into();
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { break };
                if clients.len() >= 32 { continue; }
                let text = text.clone();
                clients.spawn(async move {
                    let _ = timeout(Duration::from_secs(3), pac_request(stream, &text)).await;
                });
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

async fn pac_request(mut socket: TcpStream, text: &str) -> Result<()> {
    let mut line = Vec::new();
    let mut input = BufReader::new((&mut socket).take(4096));
    input.read_until(b'\n', &mut line).await?;
    let request = String::from_utf8_lossy(&line);
    let mut fields = request.split_ascii_whitespace();
    let get = fields.next() == Some("GET");
    let path = fields.next().unwrap_or("").split('?').next().unwrap_or("");
    if get && path == "/proxy.pac" {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n",
            text.len()
        );
        socket.write_all(header.as_bytes()).await?;
        socket.write_all(text.as_bytes()).await?;
    } else {
        socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
    }
    socket.shutdown().await?;
    Ok(())
}

async fn limited_get(client: &reqwest::Client, url: &str) -> Result<String> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await? {
        ensure!(
            data.len() + bytes.len() <= 65536,
            "Ответ проверки слишком большой."
        );
        data.extend_from_slice(&bytes);
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

async fn exit_check(cfg: &ProxyConfig) -> Result<String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(reqwest::Proxy::all(cfg.url())?)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let body = limited_get(&client, "https://claude.ai/cdn-cgi/trace").await?;
    let ip = body
        .lines()
        .find_map(|line| line.strip_prefix("ip="))
        .context("Сервис не сообщил адрес выхода.")?
        .parse::<IpAddr>()?;
    let country = body
        .lines()
        .find_map(|line| line.strip_prefix("loc="))
        .filter(|value| value.len() == 2 && value.bytes().all(|c| c.is_ascii_uppercase()))
        .context("Сервис не сообщил страну выхода.")?;
    ensure!(country != "RU", "{ip}, RU — выход в России.");
    Ok(format!("Выход {ip}, {country}"))
}

async fn diagnose(paths: &Paths, cfg: &ProxyConfig, applied: bool, foreign: bool) -> View {
    let exit = exit_check(cfg).await;
    let mut checks = vec![
        Check {
            title: "SSH-туннель",
            result: true,
            detail: "Порт проброса открыт.".into(),
        },
        Check {
            title: "Выход через туннель",
            result: exit.is_ok(),
            detail: exit.unwrap_or_else(|error| format!("Нет подтверждения выхода. {error:#}")),
        },
    ];
    if cfg.claude_code {
        checks.push(Check {
            title: "Claude Code",
            result: integrations::claude_applied(paths, cfg),
            detail: "HTTPS_PROXY в настройках Claude Code.".into(),
        });
    }
    if cfg.codex_cli || cfg.gemini_cli {
        checks.push(Check {
            title: "Codex и Gemini в терминале",
            result: integrations::cli_applied(paths, cfg),
            detail: "Адрес прокси и обёртки в PATH пользователя.".into(),
        });
    }
    let served = match reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(client) => limited_get(&client, &cfg.pac_url())
            .await
            .is_ok_and(|response| {
                response.contains(&format!("PROXY 127.0.0.1:{}", cfg.local_port))
            }),
        Err(_) => false,
    };
    let manual = integrations::manual_proxy();
    let pac = if foreign {
        "В Windows уже установлен другой PAC."
    } else if !applied {
        "Windows не применяет PAC туннеля."
    } else if !served {
        "Локальный PAC недоступен."
    } else if manual {
        "В Windows включён ручной прокси. Проверьте применение PAC."
    } else {
        "PAC выбранных сайтов доступен."
    };
    checks.push(Check {
        title: "Маршрутизация сайтов",
        result: applied && served && !manual,
        detail: pac.into(),
    });
    let ready = checks.iter().all(|check| check.result);
    let first_error = checks.iter().find(|check| !check.result);
    View {
        title: if ready {
            "Подключён"
        } else {
            "Частично подключён"
        }
        .into(),
        detail: first_error
            .map(|check| check.detail.clone())
            .unwrap_or_else(|| checks[1].detail.clone()),
        ready,
        checks,
        ..View::connecting()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pac_is_served_on_loopback() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let body = ProxyConfig::default().pac();
        let server = tokio::spawn(serve_pac(listener, body));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()?;
        let pac = limited_get(&client, &format!("http://{address}/proxy.pac?v=fixture")).await?;
        assert!(pac.contains("PROXY 127.0.0.1:8888"));
        assert!(
            limited_get(&client, &format!("http://{address}/missing"))
                .await
                .is_err()
        );
        server.abort();
        Ok(())
    }
}
