use crate::{
    config::*,
    ssh::{NetworkError, Prepared, Relay, prepare},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{
        Mutex, MutexGuard, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
pub(crate) const ADMIN: &str = r#"on run argv
with timeout of 604800 seconds
do shell script (item 1 of argv) with prompt (item 2 of argv) with administrator privileges
end timeout
end run"#;

// osascript lives for the whole connection. Only serialize the prompt and
// initial network setup, never the lifetime of the two independent tunnels.
static AUTHORIZATION: Mutex<()> = Mutex::new(());
fn authorization(
    stop: &AtomicBool,
    report: &impl Fn(&str, bool),
) -> Result<MutexGuard<'static, ()>> {
    let mut queued = false;
    loop {
        ensure!(!stop.load(Ordering::Acquire), "Отменено.");
        match AUTHORIZATION.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(err)) => return Ok(err.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if !queued {
                    report("Ожидание подтверждения другого подключения в macOS…", false);
                    queued = true;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn configure_route(
    route: &mut crate::routing::Route,
    c: &ProxyConfig,
    stop: &AtomicBool,
    refresh: &AtomicBool,
    report: &impl Fn(&str, bool),
) -> Result<()> {
    let _guard = authorization(stop, report)?;
    report(
        "SSH подключён. Подтвердите правила прокси в окне macOS.",
        false,
    );
    route.configure(c);
    // Give the user time to respond. Do not start a failed-probe timer or
    // schedule another prompt while the first one is still pending.
    let deadline = Instant::now() + Duration::from_secs(120);
    while !route.inactive() && !route.applied() {
        if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
            route.cancel_pending();
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    refresh.store(false, Ordering::Release);
    if !route.inactive() {
        report("Правила прокси активны. Проверяем выход…", false);
    }
    Ok(())
}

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
// Keep the two links independent. Only transient transport failures are
// retried. Never loop on a changed host key, failed authentication or a busy port.
fn retry<T>(
    stop: &AtomicBool,
    refresh: &AtomicBool,
    report: &impl Fn(&str, bool),
    mut attempt: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut delay = 3;
    loop {
        ensure!(!stop.load(Ordering::Acquire), "Отменено.");
        match attempt() {
            Err(e) if e.is::<NetworkError>() => {
                report(&format!("{e} Повтор через {delay} с…"), false);
                for _ in 0..delay * 10 {
                    ensure!(!stop.load(Ordering::Acquire), "Отменено.");
                    if refresh.swap(false, Ordering::AcqRel) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                delay = (delay * 2).min(60);
            }
            result => return result,
        }
    }
}

fn reconnect(
    p: &Prepared,
    stop: &AtomicBool,
    refresh: &AtomicBool,
    report: &impl Fn(&str, bool),
    cause: &'static str,
) -> Result<Relay> {
    let mut initial = Some(cause);
    retry(stop, refresh, report, || {
        if let Some(reason) = initial.take() {
            bail!(NetworkError(reason));
        }
        report("Повторное подключение SSH…", false);
        p.start(stop)
    })
}

fn vpn(
    p: &Prepared,
    link: Relay,
    stop: &AtomicBool,
    refresh: &AtomicBool,
    report: &impl Fn(&str, bool),
) -> Result<()> {
    let mut approval = Some(authorization(stop, report)?);
    let mut relay = Some(link);
    let before = interfaces()?;
    let tmp = p.tmp.path();
    let active = tmp.join("active");
    atomic_write(&active, b"1")?;
    let args = [
        std::process::id().to_string(),
        tmp.join("paused").display().to_string(),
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
        .args([
            "-e",
            ADMIN,
            &command,
            "Kitsune Killer — запуск рабочего VPN",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| -> Result<()> {
        let mut deadline = Instant::now() + Duration::from_secs(120);
        let mut last = (false, false);
        let mut connected_once = false;
        while !stop.load(Ordering::Acquire) {
            ensure!(
                worker.try_wait()?.is_none(),
                "Запуск отменён или Kitsune завершил работу. Проверьте профиль и разрешение macOS."
            );
            if approval.is_some() {
                // A running client confirms authorization even if the remote
                // network is not ready yet. Do not block PAC on its handshake.
                if Command::new("/usr/bin/pgrep")
                    .args(["-x", "kitsune"])
                    .output()?
                    .status
                    .success()
                {
                    approval.take();
                    deadline = Instant::now() + Duration::from_secs(45);
                    report("Ожидание сети Kitsune…", false);
                } else {
                    ensure!(
                        Instant::now() < deadline,
                        "Не подтверждён запуск VPN в macOS."
                    );
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
            let lost = relay.as_mut().unwrap().child.try_wait()?.is_some();
            if lost || (last != (true, true) && Instant::now() >= deadline && connected_once) {
                let paused = tmp.join("paused");
                atomic_write(&paused, b"1")?;
                drop(relay.take());
                relay = Some(reconnect(
                    p,
                    stop,
                    refresh,
                    report,
                    if lost {
                        "SSH-соединение VPN прервано."
                    } else {
                        "VPN потерял связь."
                    },
                )?);
                fs::remove_file(paused)?;
                last = (false, false);
                deadline = Instant::now() + Duration::from_secs(45);
                report("SSH восстановлен. Ожидание сети Kitsune…", false);
                continue;
            }
            let state = (
                interfaces()?.difference(&before).next().is_some(),
                connected(relay.as_ref().unwrap().pid),
            );
            if state != last {
                if state == (true, true) {
                    connected_once = true;
                    report("Интерфейс и SSH-соединение активны.", true)
                } else {
                    report("Ожидание сети Kitsune…", false);
                    deadline = Instant::now() + Duration::from_secs(45);
                }
                last = state;
            }
            ensure!(
                connected_once || state == (true, true) || Instant::now() < deadline,
                "Не удалось подтвердить подключение VPN."
            );
            thread::sleep(Duration::from_millis(650));
        }
        Ok(())
    })();
    let _ = fs::remove_file(active);
    if approval.is_some() && worker.try_wait()?.is_none() {
        let _ = worker.kill();
    }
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
    let valid = request
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|line| line.split_once(" HTTP/1."))
        .is_some_and(|(path, _)| {
            path == "/proxy.pac"
                || path.strip_prefix("/proxy.pac?v=").is_some_and(|v| {
                    v.len() == 36 && v.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                })
        });
    if !local || !valid {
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
    refresh: &AtomicBool,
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
    let p = retry(stop, refresh, &report, || prepare(files, mode, !check_only))?;
    if check_only || stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let relay = retry(stop, refresh, &report, || {
        report("Подключение по SSH…", false);
        p.start(stop)
    })?;
    if let Some(c) = &p.proxy {
        let listener = TcpListener::bind(("127.0.0.1", c.pac_port)).context("Порт PAC занят.")?;
        listener.set_nonblocking(true)?;
        let mut route = crate::routing::Route::new(c, p.tmp.path());
        let pac = route.pac.clone();
        let port = c.pac_port;
        let (end, exit) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            while matches!(exit.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                match listener.accept() {
                    Ok((s, _)) => {
                        let _ = serve(s, &pac.read().unwrap(), port);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(40))
                    }
                    Err(_) => return,
                }
            }
        });
        let result = watch_proxy(&p, relay, stop, &report, &mut route, &server, refresh);
        drop(route);
        drop(end);
        let _ = server.join();
        result
    } else {
        vpn(&p, relay, stop, refresh, &report)
    }
}

fn watch_proxy(
    p: &Prepared,
    mut relay: Relay,
    stop: &AtomicBool,
    report: &impl Fn(&str, bool),
    route: &mut crate::routing::Route,
    server: &thread::JoinHandle<()>,
    refresh: &AtomicBool,
) -> Result<()> {
    let c = &mut p.proxy.as_ref().unwrap().clone();
    // The test fixture serves an echo socket. It must not change system settings
    // or contact an external diagnostic service.
    if cfg!(test) {
        report("Проверка локального туннеля", true);
    }
    let mut next = Instant::now();
    let mut last = String::new();
    let mut last_result = None;
    let (send, recv) = std::sync::mpsc::channel();
    let mut running = false;
    let mut wants_cli = c.codex_cli || c.gemini_cli || c.claude_code;
    let mut cli_ok = false;
    let mut applied = false;
    let mut poll = Instant::now();
    let mut started = Instant::now();
    let mut failures = 0;
    let mut last_applied = None;
    let mut allow_repair = Instant::now();
    let start_cli = |c: &ProxyConfig| {
        if cfg!(test) {
            None
        } else {
            crate::terminal::Session::start(c).ok()
        }
    };
    let mut cli = start_cli(c);
    if !cfg!(test) {
        configure_route(route, c, stop, refresh, report)?;
        started = Instant::now();
    }
    while !stop.load(Ordering::Acquire) {
        ensure!(!server.is_finished(), "Локальный PAC недоступен.");
        if relay.child.try_wait()?.is_some() || failures >= 2 {
            drop(cli.take());
            drop(relay);
            relay = reconnect(
                p,
                stop,
                refresh,
                report,
                if failures >= 2 {
                    "Прокси дважды не ответил."
                } else {
                    "SSH прерван."
                },
            )?;
            cli = start_cli(c);
            failures = 0;
            last.clear();
            last_result = None;
            next = Instant::now();
            started = next;
            while recv.try_recv().is_ok() {}
            running = false;
            report("SSH восстановлен. Проверка выхода…", cfg!(test));
        }
        if !cfg!(test) {
            let manual = refresh.swap(false, Ordering::AcqRel);
            let mut changed_sites = false;
            if crate::sites::take_changes() || manual {
                let mut updated = c.clone();
                match crate::sites::reload(&mut updated) {
                    Ok(true) => {
                        let mut after = updated.clean_domains();
                        let mut before = c.clean_domains();
                        before.sort_unstable();
                        after.sort_unstable();
                        changed_sites = after != before;
                        let changed_cli =
                            (updated.claude_code, updated.codex_cli, updated.gemini_cli)
                                != (c.claude_code, c.codex_cli, c.gemini_cli);
                        *c = updated;
                        if changed_cli {
                            drop(cli.take());
                            cli = start_cli(c);
                            wants_cli = c.codex_cli || c.gemini_cli || c.claude_code;
                        }
                    }
                    Ok(false) => (),
                    Err(e) => {
                        report(&format!("Не удалось обновить правила. {e}"), false);
                        continue;
                    }
                }
                next = Instant::now();
                poll = next;
                last_result = None;
                last.clear();
                report("SSH подключён. Проверяем выход и правила сайтов…", false);
            }
            if Instant::now() >= poll {
                cli_ok = !wants_cli || crate::terminal::active(c);
                applied = route.applied();
                // Recreate a previously working overlay after a network change.
                // Never loop on a cancelled prompt or overwrite another PAC.
                let now = Instant::now();
                if applied && !changed_sites {
                    last_applied = Some(now);
                } else if changed_sites
                    || (manual && (last_applied.is_some() || route.inactive()))
                    || (now >= allow_repair
                        && last_applied
                            .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(6)))
                {
                    report(
                        "Восстановление правил прокси. Проверьте запрос macOS.",
                        false,
                    );
                    configure_route(route, c, stop, refresh, report)?;
                    applied = route.applied();
                    last_applied = applied.then(Instant::now);
                    allow_repair = now + Duration::from_secs(60);
                    started = Instant::now();
                    next = started;
                    running = false;
                    last_result = None;
                    last.clear();
                }
                poll = Instant::now() + Duration::from_secs(if applied { 3 } else { 1 });
            }
            if !running && Instant::now() >= next {
                running = true;
                let tx = send.clone();
                let proxy = c.url();
                let url = route.url.clone();
                let expected = route.pac.read().unwrap().clone();
                let epoch = started;
                thread::spawn(move || {
                    let served = Command::new("/usr/bin/curl")
                        .args(["-q", "--noproxy", "*", "-fsS", "--max-time", "2", &url])
                        .output()
                        .is_ok_and(|o| o.status.success() && o.stdout == expected.as_bytes());
                    let (ok, info, answered) =
                        crate::routing::probe("https://claude.ai/cdn-cgi/trace", &proxy);
                    let _ = tx.send((epoch, served, ok, info, answered));
                });
            }
            if let Ok((epoch, served, ok, info, answered)) = recv.try_recv()
                && epoch == started
            {
                running = false;
                last_result = Some((served, ok, info));
                failures = if answered { 0 } else { failures + 1 };
                next = Instant::now() + Duration::from_secs(if answered { 30 } else { 5 });
            }
            if let Some((served, ok, info)) = &last_result {
                let ready = *served && *ok && applied && cli_ok;
                let detail = if !served {
                    "PAC недоступен.".to_owned()
                } else if applied && !cli_ok {
                    "PAC активен. Проверьте интеграцию Терминала в параметрах.".into()
                } else if applied {
                    format!(
                        "Сайтов в PAC: {} · Правила активны{}",
                        c.clean_domains().len(),
                        if wants_cli {
                            " · Терминал настроен"
                        } else {
                            ""
                        }
                    )
                } else if !route.problem.is_empty() {
                    route.problem.clone()
                } else if started.elapsed() < Duration::from_secs(15) {
                    "Подтвердите настройку PAC в macOS.".into()
                } else {
                    "Системный PAC не активен. Нажмите «Проверить сейчас».".into()
                };
                let summary = format!(
                    "{} · {info}\n{detail}",
                    if ready {
                        "Прокси работает"
                    } else {
                        "Частично подключён"
                    }
                );
                if last != summary {
                    report(&summary, ready);
                    last = summary;
                }
            }
        }
        thread::sleep(Duration::from_millis(150));
    }
    report("Восстановление настроек сети…", false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_approvals() -> Result<()> {
        let stop = AtomicBool::new(false);
        let first = authorization(&stop, &|_, _| panic!())?;
        let (tx, rx) = std::sync::mpsc::channel();
        thread::scope(|scope| -> Result<()> {
            let second = scope.spawn(|| -> Result<()> {
                let _guard = authorization(&stop, &|_, ready| {
                    assert!(!ready);
                    tx.send("queued").unwrap();
                })?;
                tx.send("acquired").unwrap();
                Ok(())
            });
            assert_eq!(rx.recv_timeout(Duration::from_secs(2))?, "queued");
            assert!(rx.recv_timeout(Duration::from_millis(220)).is_err());
            drop(first);
            assert_eq!(rx.recv_timeout(Duration::from_secs(2))?, "acquired");
            second.join().unwrap()
        })?;
        let _first = authorization(&stop, &|_, _| panic!())?;
        assert!(authorization(&stop, &|_, _| stop.store(true, Ordering::Release)).is_err());
        Ok(())
    }
    #[test]
    fn retry_policy() {
        let stop = AtomicBool::new(false);
        let refresh = AtomicBool::new(true);
        let mut tries = 0;
        let result = retry(&stop, &refresh, &|_, _| {}, || {
            tries += 1;
            if tries == 1 {
                bail!(NetworkError("timeout"));
            }
            Ok(42)
        });
        assert_eq!(result.unwrap(), 42);
        assert_eq!(tries, 2);
        assert!(!refresh.load(Ordering::Acquire));
        let bad: Result<()> = retry(&stop, &refresh, &|_, _| panic!(), || bail!("wrong key"));
        assert!(bad.is_err());
        let cancelled: Result<()> = retry(
            &stop,
            &refresh,
            &|_, _| stop.store(true, Ordering::Release),
            || bail!(NetworkError("timeout")),
        );
        assert!(cancelled.is_err());
    }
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
            "#!/bin/sh\ncat >/dev/null\nprintf ok >> {}\n",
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
                tmp.path().join("paused").to_str().unwrap(),
            ])
            .arg(&active)
            .arg(&test)
            .arg(&test)
            .arg(&h)
            .spawn()?;
        let paused = tmp.path().join("paused");
        thread::sleep(Duration::from_millis(1250));
        atomic_write(&paused, b"1")?;
        for _ in 0..50 {
            if marker.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(fs::read(&marker)?, b"ok");
        fs::remove_file(paused)?;
        thread::sleep(Duration::from_millis(1250));
        fs::remove_file(active)?;
        assert!(child.wait()?.success());
        assert_eq!(fs::read(marker)?, b"okok");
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
        let offline = root.join("offline");
        atomic_write(&offline, b"1")?;
        let job = scope.spawn(|| {
            run(
                &f,
                1,
                false,
                &flag,
                &AtomicBool::new(false),
                move |message, ok| {
                    if message.contains("Повтор через") && offline.is_file() {
                        fs::remove_file(&offline).unwrap();
                        let _ = tx.send(false);
                    }
                    if ok {
                        let _ = tx.send(true);
                    }
                },
            )
        });
        let res = (|| -> Result<()> {
            assert!(!rx.recv_timeout(Duration::from_secs(30))?);
            assert!(rx.recv_timeout(Duration::from_secs(20))?);
            echo(cfg.local_port, None)?;
            TcpStream::connect(("127.0.0.1", cfg.local_port))?.write_all(b"cut")?;
            assert!(rx.recv_timeout(Duration::from_secs(20))?);
            echo(cfg.local_port, None)?;
            let mut s = TcpStream::connect(("127.0.0.1", cfg.pac_port))?;
            s.set_read_timeout(Some(Duration::from_secs(4)))?;
            write!(
                s,
                "GET /proxy.pac?v=ee234012-4a1f-441e-ad45-4a008beef103 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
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
