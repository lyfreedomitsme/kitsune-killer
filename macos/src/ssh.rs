use crate::config::*;
use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const STRICT: &str = "BatchMode yes
StrictHostKeyChecking yes
GlobalKnownHostsFile /dev/null
ExitOnForwardFailure yes
UpdateHostKeys no
ForwardAgent no
ForwardX11 no
PasswordAuthentication no
KbdInteractiveAuthentication no
ControlMaster no
ControlPath none
PermitLocalCommand no
";
pub(crate) fn key(src: &Path, out: &Path) -> Result<()> {
    let bytes = read(src)?;
    ensure!(
        bytes
            .windows(16)
            .take(100)
            .any(|s| s == b"PRIVATE KEY-----"),
        "Нужен закрытый ключ OpenSSH или PEM."
    );
    let mut cleaned = bytes
        .into_iter()
        .filter(|v| *v != b'\r')
        .collect::<Vec<_>>();
    if !cleaned.ends_with(b"\n") {
        cleaned.push(b'\n');
    }
    atomic_write(out, &cleaned)
}
fn quoted(path: &Path) -> Result<String> {
    let s = path.to_str().context("Проверьте кодировку пути.")?;
    ensure!(
        !s.contains(['\n', '\r', '"', '\\', '$', '%']),
        "Недопустимый путь временных файлов."
    );
    Ok(format!("\"{s}\""))
}
fn resolved(files: &Files, slot: usize, v: &str) -> Result<PathBuf> {
    if !files.paths[slot].as_os_str().is_empty() {
        return Ok(files.paths[slot].clone());
    }
    let name = v.trim_matches('"').replace('\\', "/");
    let base = files.paths[0].parent().context("Папка SSH")?;
    let p = if name.get(1..3) == Some(":/") {
        base.join(name.rsplit('/').next().unwrap_or(""))
    } else if let Some(tail) = name.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").context("HOME")?).join(tail)
    } else {
        base.join(name)
    };
    if !p.is_file() {
        let label = if slot == 2 {
            "Ключ SSH"
        } else {
            "Известные узлы"
        };
        let filename = p
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| s.len() <= 80 && !s.chars().any(char::is_control))
            .unwrap_or("файл");
        bail!("Не найден {filename}. Откройте «Дополнительно» → «{label}».");
    }
    Ok(p)
}
fn vpn_conf(files: &Files, tmp: &Path) -> Result<(String, String)> {
    let mut ans = STRICT.to_string();
    let mut block = String::new();
    let mut alias = None;
    let mut seen = [false; 2];
    let data = read(&files.paths[0])?;
    let mut n = 0;
    for line in std::str::from_utf8(&data)
        .context("Нужен файл .conf в UTF-8.")?
        .lines()
    {
        let s = line.split('#').next().unwrap_or("").trim();
        if s.is_empty() {
            continue;
        }
        let (k, v) = s
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .context("Проверьте .conf.")?;
        let k = k.to_ascii_lowercase();
        let v = v.trim().trim_start_matches('=').trim();
        let mut value = v.to_owned();
        match k.as_str() {
            "host" => block = v.to_owned(),
            "localforward" => {
                let mut parts = v.split_whitespace();
                ensure!(
                    parts.next() == Some(LOOPBACK)
                        && parts.next().is_some()
                        && parts.next().is_none()
                        && safe_name(&block)
                        && alias.is_none(),
                    "Нужен один Host с LocalForward {LOOPBACK}."
                );
                alias = Some(block.clone())
            }
            "identityfile" | "userknownhostsfile" => {
                let i = usize::from(k == "userknownhostsfile");
                seen[i] = true;
                let src = resolved(files, i + 2, v)?;
                let dst = tmp.join(format!("import{n}"));
                n += 1;
                if i == 0 {
                    key(&src, &dst)?
                } else {
                    known(&src, &dst)?
                }
                value = quoted(&dst)?;
            }
            "stricthostkeychecking"
            | "batchmode"
            | "exitonforwardfailure"
            | "updatehostkeys"
            | "globalknownhostsfile"
            | "controlmaster"
            | "controlpath"
            | "controlpersist"
            | "forwardagent"
            | "forwardx11"
            | "passwordauthentication"
            | "kbdinteractiveauthentication"
            | "addkeystoagent"
            | "usekeychain" => continue,
            "hostname"
            | "user"
            | "port"
            | "proxyjump"
            | "hostkeyalias"
            | "identitiesonly"
            | "addressfamily"
            | "tcpkeepalive"
            | "connecttimeout"
            | "serveraliveinterval"
            | "serveralivecountmax"
            | "loglevel"
            | "compression"
            | "requesttty"
            | "preferredauthentications"
            | "ipqos"
            | "hostkeyalgorithms"
            | "pubkeyacceptedalgorithms"
            | "kexalgorithms"
            | "ciphers"
            | "macs" => {}
            _ => bail!("В .conf есть неподдерживаемая директива. Команды и Include запрещены."),
        }
        ans.push_str(&format!("{k} {value}\n"));
    }
    for (i, k) in ["IdentityFile", "UserKnownHostsFile"].iter().enumerate() {
        if !seen[i] && !files.paths[i + 2].as_os_str().is_empty() {
            let dst = tmp.join(format!("extra{i}"));
            if i == 0 {
                key(&files.paths[2], &dst)?
            } else {
                known(&files.paths[3], &dst)?
            }
            ans.insert_str(0, &format!("{k} {}\n", quoted(&dst)?));
        }
    }
    Ok((
        alias.context("Не найден LocalForward 127.0.0.1:18443.")?,
        ans,
    ))
}
fn known(src: &Path, dst: &Path) -> Result<()> {
    let data = read(src)?;
    ensure!(
        data.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{'),
        "Для VPN нужен known_hosts в формате OpenSSH."
    );
    atomic_write(dst, &data)
}
#[derive(Debug)]
pub(crate) struct NetworkError(pub &'static str);
impl std::fmt::Display for NetworkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for NetworkError {}

fn startup_error(line: &str) -> Option<anyhow::Error> {
    let line = line.to_ascii_lowercase();
    let message = if line.contains("permission denied")
        || line.contains("load key ")
        || line.contains("signing failed")
    {
        "SSH не принял ключ. Проверьте файл ключа и ssh-agent."
    } else if line.contains("host key verification failed")
        || line.contains("remote host identification has changed")
        || line.contains("no matching host key")
    {
        "Не подтверждён ключ SSH-сервера. Проверьте known_hosts."
    } else if line.contains("address already in use") {
        "Локальный порт занят."
    } else if line.contains("timed out")
        || line.contains("timeout,")
        || line.contains("operation timeout")
    {
        return Some(NetworkError("Сервер SSH не ответил вовремя.").into());
    } else if line.contains("connection refused") {
        return Some(NetworkError("Сервер отклонил соединение.").into());
    } else if line.contains("could not resolve hostname")
        || line.contains("network is unreachable")
        || line.contains("no route to host")
    {
        return Some(NetworkError("Сеть или адрес SSH недоступны.").into());
    } else {
        return None;
    };
    Some(anyhow::anyhow!(message))
}

fn pinned(label: &str, pin: &str, lines: &[u8]) -> Result<String> {
    for line in String::from_utf8_lossy(lines)
        .lines()
        .filter(|s| !s.starts_with('#'))
    {
        let fields: Vec<_> = line.split_whitespace().collect();
        if let [_, alg, encoded, ..] = fields.as_slice()
            && let Ok(b) = STANDARD.decode(encoded)
            && STANDARD_NO_PAD.encode(Sha256::digest(b)) == pin
        {
            return Ok(format!("{label} {alg} {encoded}\n"));
        }
    }
    bail!("Ключ прокси не совпал с known_hosts.json. Подключение остановлено.")
}
fn proxy_conf(
    files: &Files,
    tmp: &Path,
    c: &ProxyConfig,
    online: bool,
) -> Result<(String, String)> {
    let secret = tmp.join("key");
    key(&files.paths[5], &secret)?;
    let out = tmp.join("known");
    let data = read(&files.paths[6])?;
    if data.iter().find(|v| !v.is_ascii_whitespace()) == Some(&b'{') {
        let pins: std::collections::BTreeMap<String, String> = serde_json::from_slice(&data)
            .map_err(|_| anyhow::anyhow!("Проверьте known_hosts.json."))?;
        let pin = pins
            .get(&format!("{}:{}", c.host, c.ssh_port))
            .context("Нет отпечатка для адреса и порта прокси.")?
            .trim()
            .trim_start_matches("SHA256:")
            .trim_end_matches('=');
        ensure!(
            STANDARD_NO_PAD.decode(pin).is_ok_and(|v| v.len() == 32),
            "Неверный отпечаток прокси."
        );
        if online {
            let label = if c.ssh_port == 22 {
                c.host.clone()
            } else {
                format!("[{}]:{}", c.host, c.ssh_port)
            };
            // Each algorithm opens a separate unauthenticated connection.
            // Try the usual Windows pin first to avoid a burst of connections.
            let mut keys = Vec::new();
            for algorithms in ["ed25519", "ecdsa,rsa"] {
                let scan = Command::new("/usr/bin/ssh-keyscan")
                    .args([
                        "-T",
                        "6",
                        "-t",
                        algorithms,
                        "-p",
                        &c.ssh_port.to_string(),
                        &c.host,
                    ])
                    .output()?;
                keys.extend(scan.stdout);
                if pinned(&label, pin, &keys).is_ok() {
                    break;
                }
            }
            if keys.is_empty() {
                bail!(NetworkError("Сервер прокси не прислал ключ SSH."));
            }
            atomic_write(&out, pinned(&label, pin, &keys)?.as_bytes())?;
        }
    } else {
        known(&files.paths[6], &out)?
    }
    Ok((
        "kk-proxy".into(),
        format!(
            "{STRICT}Host kk-proxy\nHostName {}\nUser {}\nPort {}\nIdentitiesOnly yes\nIdentityFile {}\nUserKnownHostsFile {}\nLocalForward 127.0.0.1:{} 127.0.0.1:{}\n",
            c.host,
            c.user,
            c.ssh_port,
            quoted(&secret)?,
            quoted(&out)?,
            c.local_port,
            c.remote_port
        ),
    ))
}

pub struct Prepared {
    pub tmp: tempfile::TempDir,
    pub proxy: Option<ProxyConfig>,
    pub digest: String,
    pub client: PathBuf,
    args: Vec<String>,
    port: u16,
}
pub fn prepare(files: &Files, mode: usize, online: bool) -> Result<Prepared> {
    let tmp = tempfile::Builder::new().prefix("kk-").tempdir()?;
    let mut digest = String::new();
    let mut client = PathBuf::new();
    let (alias, content, proxy, port) = if mode == 0 {
        client = engine()?;
        let b = profile(&read(&files.paths[1])?)?;
        let file = tmp.path().join("profile.json");
        atomic_write(&file, &b)?;
        digest = hash(&b);
        let status = Command::new(&client)
            .args(["validate", "-config"])
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(
            status.success(),
            "Kitsune отклонил профиль. Проверьте ключи и формат JSON."
        );
        let (alias, conf) = vpn_conf(files, tmp.path())?;
        (alias, conf, None, 18443)
    } else {
        let c = files.proxy()?;
        let (alias, conf) = proxy_conf(files, tmp.path(), &c, online)?;
        let p = c.local_port;
        (alias, conf, Some(c), p)
    };
    let conf = tmp.path().join("ssh.conf");
    atomic_write(&conf, content.as_bytes())?;
    let args = [
        "-N",
        "-T",
        "-F",
        conf.to_str().context("SSH")?,
        "-o",
        "ServerAliveInterval=20",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "ConnectTimeout=15",
        &alias,
    ]
    .map(str::to_string)
    .to_vec();
    let result = Command::new("/usr/bin/ssh")
        .arg("-G")
        .args(&args)
        .output()?;
    let expected = format!("localforward [127.0.0.1]:{port} ");
    ensure!(
        result.status.success()
            && String::from_utf8_lossy(&result.stdout)
                .lines()
                .any(|s| s.starts_with(&expected)),
        "OpenSSH не принял конфигурацию или порт."
    );
    Ok(Prepared {
        tmp,
        proxy,
        digest,
        client,
        args,
        port,
    })
}
pub struct Relay {
    pub child: Child,
    pub pid: u32,
}
impl Drop for Relay {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}
impl Prepared {
    pub fn start(&self, stop: &AtomicBool) -> Result<Relay> {
        drop(
            std::net::TcpListener::bind(("127.0.0.1", self.port))
                .context("Локальный порт занят.")?,
        );
        let mut cmd = Command::new("/bin/bash");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C");
        for k in ["SSH_AUTH_SOCK", "HOME", "USER", "LOGNAME"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        let child = cmd
            .args([
                "-c",
                include_str!("relay.sh"),
                "relay",
                "/usr/bin/ssh",
                "-v",
            ])
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut relay = Relay { child, pid: 0 };
        let mut pid = String::new();
        BufReader::new(relay.child.stdout.take().unwrap()).read_line(&mut pid)?;
        relay.pid = pid.trim().parse()?;
        let marker = format!(
            "Local forwarding listening on 127.0.0.1 port {}.",
            self.port
        );
        let stderr = relay.child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reason = NetworkError("SSH-соединение прервано.").into();
            let mut stream = BufReader::new(stderr);
            for line in stream.by_ref().lines().map_while(Result::ok) {
                if line.contains(&marker) {
                    let _ = tx.send(Ok(()));
                    break;
                }
                if let Some(error) = startup_error(&line) {
                    reason = error;
                }
            }
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
            let _ = tx.send(Err(reason));
        });
        let until = Instant::now() + Duration::from_secs(40);
        loop {
            ensure!(!stop.load(Ordering::Acquire), "Отменено.");
            if let Ok(result) = rx.recv_timeout(Duration::from_millis(150)) {
                result?;
                return Ok(relay);
            }
            ensure!(
                Instant::now() < until,
                NetworkError("Время ожидания SSH истекло.")
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_commands() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = Files::default();
        f.paths[0] = dir.path().join("a.conf");
        for k in [
            "Match exec",
            "ProxyCommand",
            "Include",
            "RemoteForward",
            "LocalCommand",
        ] {
            atomic_write(
                &f.paths[0],
                format!("Host a\nLocalForward {LOOPBACK} localhost:443\n{k} something").as_bytes(),
            )
            .unwrap();
            assert!(vpn_conf(&f, dir.path()).is_err());
        }
    }
    #[test]
    fn retry_only_network_errors() {
        for msg in [
            "Connection timed out",
            "Operation timed out",
            "Connection refused",
            "No route to host",
        ] {
            assert!(startup_error(msg).unwrap().is::<NetworkError>());
        }
        for msg in [
            "Host key verification failed",
            "Permission denied (publickey)",
            "Address already in use",
            "Load key abc: invalid format",
        ] {
            assert!(!startup_error(msg).unwrap().is::<NetworkError>());
        }
    }
    #[test]
    fn wrong_pin() {
        assert!(pinned("host", "different", b"host ssh-ed25519 dGVzdA==").is_err());
    }
}
