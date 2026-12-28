use crate::{
    config::*,
    ssh::{Prepared, Relay, prepare},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
const ADMIN: &str = r#"on run argv
with timeout of 604800 seconds
do shell script (item 1 of argv) with administrator privileges
end timeout
end run"#;

fn interfaces() -> Result<HashSet<String>> {
    let out = Command::new("/sbin/ifconfig").arg("-l").output()?;
    ensure!(out.status.success(), "Не удалось проверить интерфейсы.");
    Ok(String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter(|s| s.starts_with("utun"))
        .map(str::to_owned)
        .collect())
}
pub fn connected(pid: u32) -> bool {
    Command::new("/usr/sbin/lsof")
        .args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            "-iTCP:18443",
            "-sTCP:ESTABLISHED",
            "-Ft",
        ])
        .output()
        .is_ok_and(|r| r.status.success() && r.stdout.windows(5).any(|s| s == b"tIPv4"))
}
fn vpn(
    p: &Prepared,
    relay: &mut Relay,
    stop: &AtomicBool,
    report: &impl Fn(&str, bool),
) -> Result<()> {
    let before = interfaces()?;
    let tmp = p.tmp.path();
    let active = tmp.join("active");
    atomic_write(&active, b"1")?;
    let args = [
        std::process::id().to_string(),
        relay.pid.to_string(),
        active.display().to_string(),
        p.client.display().to_string(),
        tmp.join("profile.json").display().to_string(),
        p.digest.clone(),
    ];
    let command = format!(
        "/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root /bin/sh -c {} kk {}",
        quote(&include_str!("supervisor.sh").replace("ENGINE_SHA", PIN)),
        args.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" ")
    );
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    report("Подтвердите запуск VPN в окне macOS.", false);
    let mut worker = Command::new("/usr/bin/osascript")
        .args(["-e", ADMIN, &command])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| -> Result<()> {
        let mut deadline = Instant::now() + Duration::from_secs(120);
        let mut last = (false, false);
        while !stop.load(Ordering::Acquire) {
            ensure!(
                relay.child.try_wait()?.is_none(),
                "SSH-соединение прервано."
            );
            ensure!(
                worker.try_wait()?.is_none(),
                "Запуск отменён или Kitsune завершил работу. Проверьте профиль и разрешение macOS."
            );
            let state = (
                interfaces()?.difference(&before).next().is_some(),
                connected(relay.pid),
            );
            if state != last {
                if state == (true, true) {
                    report("Интерфейс и SSH-соединение активны.", true)
                } else {
                    report("Ожидание сети Kitsune…", false);
                    deadline = Instant::now() + Duration::from_secs(45);
                }
                last = state;
            }
            ensure!(
                state == (true, true) || Instant::now() < deadline,
                "Не удалось подтвердить подключение VPN."
            );
            thread::sleep(Duration::from_millis(650));
        }
        Ok(())
    })();
    let _ = fs::remove_file(active);
    report("Отключение VPN…", false);
    for _ in 0..75 {
        if worker.try_wait()?.is_some() {
            return result;
        }
        thread::sleep(Duration::from_millis(200));
    }
    thread::spawn(move || {
        let _ = worker.wait();
    });
    bail!("Остановка запрошена. Проверьте диалог macOS и завершение Kitsune.")
}
fn serve(mut s: TcpStream, pac: &str, port: u16) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_millis(300)))?;
    s.set_write_timeout(Some(Duration::from_millis(300)))?;
    let mut data = [0u8; 8192];
    let mut len = 0;
    while len < data.len() {
        let n = s.read(&mut data[len..])?;
        if n == 0 {
            break;
        }
        len += n;
        if data[..len].windows(4).any(|p| p == b"\r\n\r\n") {
            break;
        }
    }
    let request = std::str::from_utf8(&data[..len])?;
    let local = request.lines().any(|line| {
        line.eq_ignore_ascii_case(&format!("host: 127.0.0.1:{port}"))
            || line.eq_ignore_ascii_case(&format!("host: localhost:{port}"))
    });
    if !local || !request.starts_with("GET /proxy.pac HTTP/1.") {
        s.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")?
    } else {
        write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            pac.len(),
            pac
        )?
    }
    Ok(())
}
pub fn run(
    files: &Files,
    mode: usize,
    check_only: bool,
    stop: &AtomicBool,
    report: impl Fn(&str, bool),
) -> Result<()> {
    report("Проверка файлов…", false);
    if mode == 0 && !check_only {
        ensure!(
            Command::new("/usr/bin/pgrep")
                .args(["-x", "kitsune"])
                .output()?
                .status
                .code()
                == Some(1),
            "Закройте другую сессию Kitsune."
        );
    }
    let p = prepare(files, mode, !check_only)?;
    if check_only || stop.load(Ordering::Acquire) {
        return Ok(());
    }
    report("Подключение по SSH…", false);
    let mut relay = p.start(stop)?;
    if let Some(c) = &p.proxy {
        let listener = TcpListener::bind(("127.0.0.1", c.pac_port)).context("Порт PAC занят.")?;
        listener.set_nonblocking(true)?;
        let pac = c.pac();
        report("SSH подключён. PAC доступен локально.", true);
        while !stop.load(Ordering::Acquire) {
            ensure!(
                relay.child.try_wait()?.is_none(),
                "Соединение с прокси прервано."
            );
            match listener.accept() {
                Ok((s, _)) => {
                    let _ = serve(s, &pac, c.pac_port);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(120))
                }
                Err(_) => bail!("Локальный PAC недоступен."),
            }
        }
        Ok(())
    } else {
        vpn(&p, &mut relay, stop, &report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_quotes() -> Result<()> {
        let data = "a b' $HOME; sleep 99";
        let arg = format!("printf %s {}", quote(data));
        let output = Command::new("/bin/sh").args(["-c", &arg]).output()?;
        assert_eq!(output.stdout, data.as_bytes());
        Ok(())
    }
    #[test]
    fn administrator_script_parses() -> Result<()> {
        let out = tempfile::tempdir()?;
        let status = Command::new("/usr/bin/osacompile")
            .arg("-o")
            .arg(out.path().join("check.scpt"))
            .args(["-e", ADMIN])
            .status()?;
        assert!(status.success());
        Ok(())
    }
    #[test]
    fn supervisor_teardown() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let active = tmp.path().join("active");
        let test = tmp.path().join("mock");
        let marker = tmp.path().join("stopped");
        let data = format!(
            "#!/bin/sh\ncat >/dev/null\nprintf ok > {}\n",
            quote(&marker.display().to_string())
        );
        atomic_write(&test, data.as_bytes())?;
        atomic_write(&active, b"1")?;
        let h = hash(data.as_bytes());
        let pid = std::process::id().to_string();
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                &include_str!("supervisor.sh").replace("ENGINE_SHA", &h),
                "kk",
                &pid,
                &pid,
            ])
            .arg(&active)
            .arg(&test)
            .arg(&test)
            .arg(&h)
            .spawn()?;
        thread::sleep(Duration::from_millis(1250));
        fs::remove_file(active)?;
        assert!(child.wait()?.success());
        assert_eq!(fs::read(marker)?, b"ok");
        Ok(())
    }
}

#[test]
#[ignore = "Run via tests/loopback.py with ephemeral files"]
fn offline_loopback() -> Result<()> {
    use std::net::TcpStream;
    let root = std::path::PathBuf::from(std::env::var("KK_FIXTURE")?);
    let mut f = Files::default();
    for (i, s) in [
        (0, "VPN.conf"),
        (1, "client.json"),
        (4, "config.json"),
        (5, "tunnel_rsa"),
        (6, "known_hosts.json"),
    ] {
        f.paths[i] = root.join(s);
    }
    fn echo(port: u16, pid: Option<u32>) -> Result<()> {
        let mut s = TcpStream::connect(("127.0.0.1", port))?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.write_all(b"hello")?;
        let mut data = [0; 5];
        s.read_exact(&mut data)?;
        assert_eq!(&data, b"hello");
        if let Some(pid) = pid {
            assert!(connected(pid));
        }
        Ok(())
    }
    let flag = AtomicBool::new(false);
    let vpn = prepare(&f, 0, true)?;
    let relay = vpn.start(&flag)?;
    echo(18443, Some(relay.pid))?;
    drop(relay);
    let cfg = f.proxy()?;
    use crate::setup::{Action, provision};
    let mut c = cfg.clone();
    c.admin_user = "admin".into();
    let identity = root.join("tunnel_rsa");
    assert!(provision(&c, Action::Probe, &root, Some(&identity), false)?.is_none());
    let saved = provision(&c, Action::Existing, &root, Some(&identity), true)?.unwrap();
    let snapshot = saved.clone().map(|p| std::fs::read(p).unwrap());
    assert!(provision(&c, Action::Probe, &root, None, false)?.is_none());
    let repeated = provision(&c, Action::Full, &root, None, false)?.unwrap();
    assert_eq!(saved, repeated);
    assert_eq!(snapshot, repeated.map(|p| std::fs::read(p).unwrap()));
    let mut mac = f.clone();
    mac.paths[4..7].clone_from_slice(&saved);
    assert_eq!(mac.proxy()?.domains, cfg.domains);
    for _ in 0..2 {
        let relay = prepare(&mac, 1, true)?;
        let link = relay.start(&flag)?;
        echo(cfg.local_port, None)?;
        drop(link);
    }
    thread::scope(|scope| -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let job = scope.spawn(|| {
            run(&f, 1, false, &flag, move |_, ok| {
                if ok {
                    let _ = tx.send(());
                }
            })
        });
        let res = (|| -> Result<()> {
            rx.recv_timeout(Duration::from_secs(30))?;
            echo(cfg.local_port, None)?;
            let mut s = TcpStream::connect(("127.0.0.1", cfg.pac_port))?;
            s.set_read_timeout(Some(Duration::from_secs(4)))?;
            write!(
                s,
                "GET /proxy.pac HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                cfg.pac_port
            )?;
            let mut data = String::new();
            s.read_to_string(&mut data)?;
            assert!(
                data.contains("200 OK")
                    && data.contains("example.invalid")
                    && data.contains(&cfg.local_port.to_string())
            );
            Ok(())
        })();
        flag.store(true, Ordering::Release);
        job.join().unwrap()?;
        res
    })?;
    for port in [18443, cfg.local_port, cfg.pac_port] {
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err())
    }
    Ok(())
}
