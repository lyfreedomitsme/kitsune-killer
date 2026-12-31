// A loopback-only, launchd socket-activated bridge. Never terminate TLS or log traffic.
use std::{
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs},
    os::fd::FromRawFd,
    path::PathBuf,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
const LISTEN: u16 = 18888;

const TIMEOUT: Duration = Duration::from_secs(8);
const BAD: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

fn listener() -> io::Result<TcpListener> {
    unsafe extern "C" {
        fn launch_activate_socket(
            name: *const std::ffi::c_char,
            fds: *mut *mut i32,
            len: *mut usize,
        ) -> i32;
        fn free(p: *mut std::ffi::c_void);
    }
    let mut fds = std::ptr::null_mut();
    let mut len = 0;
    // launchd transfers ownership of the descriptors and their malloc'ed array.
    unsafe {
        let error = launch_activate_socket(c"Editor".as_ptr(), &mut fds, &mut len);
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        if len != 1 || fds.is_null() {
            return Err(io::Error::other("Expected one launchd socket"));
        }
        let sock = TcpListener::from_raw_fd(*fds);
        free(fds.cast());
        if sock.local_addr()? != ([127, 0, 0, 1], LISTEN).into() {
            return Err(io::Error::other("Unexpected bind address"));
        }
        Ok(sock)
    }
}
fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
fn session() -> Option<(u32, u16)> {
    let path = PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Application Support/Kitsune Killer/terminal-session");
    let txt = fs::read_to_string(path).ok()?;
    let mut fields = txt.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let port = fields.next()?.parse().ok()?;
    (pid > 1 && port >= 1024 && port != LISTEN).then_some((pid, port))
}
// Darwin lsof returns status 1 when even one requested endpoint is absent.
// Query each listener independently so one disabled VPN cannot hide the other.
fn listeners(port: u16) -> String {
    output(
        "/usr/sbin/lsof",
        &[
            "-nP",
            &format!("-iTCP@127.0.0.1:{port}"),
            "-sTCP:LISTEN",
            "-FpcRn",
        ],
    )
    .unwrap_or_default()
}

fn local_routes(session: Option<(u32, u16)>) -> (Option<u16>, bool) {
    let port = session.map(|s| s.1).unwrap_or(8888);
    let list = format!("{}\n{}", listeners(port), listeners(1082));
    let (mut name, mut parent, mut pid) = ("", "", "");
    let (mut ssh, mut shadow) = (None, false);
    for line in list.lines().filter(|l| !l.is_empty()) {
        let (kind, data) = line.split_at(1);
        match kind {
            "p" => {
                pid = data;
                name = "";
                parent = "";
            }
            "R" => parent = data,
            "c" => name = data,
            "n" if name == "ssh" && data == format!("127.0.0.1:{port}") => {
                if let Some((owner, _)) = session
                    && output("/bin/ps", &["-p", parent, "-o", "ppid="])
                        .is_some_and(|s| s.trim() == owner.to_string())
                    && output("/bin/ps", &["-p", &owner.to_string(), "-o", "comm="])
                        .is_some_and(|s| s.trim().ends_with("/KitsuneKiller"))
                {
                    ssh = Some(port);
                }
            }
            "n" if name == "MacPacketTunnel" && data == "127.0.0.1:1082" => {
                shadow = output("/bin/ps", &["-p", pid, "-o", "comm="]).is_some_and(|s| {
                    s.contains("/Shadowrocket.app/Contents/PlugIns/MacPacketTunnel.appex/")
                });
            }
            _ => (),
        }
    }
    (ssh, shadow)
}

fn system_proxy(config: &str, https: bool) -> Option<u16> {
    let proto = if https { "HTTPS" } else { "HTTP" };
    let field = |suffix: &str| {
        let key = format!("{proto}{suffix}");
        config
            .lines()
            .filter_map(|line| line.trim().split_once(" : "))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    };
    if field("Enable") != Some("1") || !matches!(field("Proxy"), Some("localhost" | "127.0.0.1")) {
        return None;
    }
    field("Port")?
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0 && *p != LISTEN)
}
fn local(port: u16) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1))
}
fn header(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut buf = [0; 4096];
    while data.len() < 65536 {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let prev = data.len();
        data.extend_from_slice(&buf[..n]);
        if data[prev.saturating_sub(3)..]
            .windows(4)
            .any(|s| s == b"\r\n\r\n")
        {
            return Ok(data);
        }
    }
    Err(io::Error::other("Missing proxy headers"))
}
fn authority(s: &str, default: Option<u16>) -> Option<(&str, u16)> {
    let (host, port) = if let Some(h) = s.strip_prefix('[') {
        let (v, rest) = h.split_once(']')?;
        v.parse::<std::net::Ipv6Addr>().ok()?;
        (
            v,
            if rest.is_empty() {
                default?
            } else {
                rest.strip_prefix(':')?.parse().ok()?
            },
        )
    } else if let Some((h, p)) = s.rsplit_once(':') {
        (h, p.parse().ok()?)
    } else {
        (s, default?)
    };
    if host.is_empty()
        || port == 0
        || port == LISTEN
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_:".contains(&c))
    {
        return None;
    }
    Some((host, port))
}
fn direct(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut addrs = (host, port).to_socket_addrs()?;
    let start = Instant::now();
    for addr in &mut addrs {
        if start.elapsed() >= TIMEOUT {
            break;
        }
        if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(4)) {
            return Ok(stream);
        }
    }
    Err(io::Error::other("Destination unavailable"))
}
fn routes(session: Option<(u32, u16)>, connect: bool) -> [Option<u16>; 2] {
    let (ssh, shadow) = local_routes(session);
    let sys = output("/usr/sbin/scutil", &["--proxy"]).unwrap_or_default();
    [ssh, system_proxy(&sys, connect).or(shadow.then_some(1082))]
}
fn open(
    client: &mut TcpStream,
    choose: impl FnOnce(bool) -> [Option<u16>; 2],
) -> io::Result<TcpStream> {
    let data = header(client)?;
    let end = data.windows(4).position(|s| s == b"\r\n\r\n").unwrap();
    let text = std::str::from_utf8(&data[..end]).map_err(io::Error::other)?;
    let invalid = || io::Error::other("Invalid proxy request");
    let mut lines = text.split("\r\n");
    let mut fields = lines.next().ok_or_else(invalid)?.split_whitespace();
    let method = fields.next().ok_or_else(invalid)?;
    let dest = fields.next().ok_or_else(invalid)?;
    let connect = method == "CONNECT";
    if connect {
        authority(dest, None).ok_or_else(invalid)?;
    } else if !dest.starts_with("http://") {
        return Err(invalid());
    }
    for port in choose(connect).into_iter().flatten() {
        if let Ok(mut upstream) = local(port) {
            upstream.set_write_timeout(Some(TIMEOUT))?;
            if !connect {
                upstream.write_all(&data)?;
                return Ok(upstream);
            }
            // Only retry CONNECT before the TLS stream starts. Never replay payloads.
            upstream.set_read_timeout(Some(TIMEOUT))?;
            if upstream.write_all(&data[..end + 4]).is_err() {
                continue;
            }
            let Ok(response) = header(&mut upstream) else {
                continue;
            };
            let code = response.split(|b| *b == b' ').nth(1);
            match code {
                Some(b"200") => (),
                Some(b"502" | b"503" | b"504") => continue,
                _ => return Err(invalid()),
            }
            upstream.write_all(&data[end + 4..])?;
            client.write_all(&response)?;
            return Ok(upstream);
        }
    }
    // A normal TCP socket follows macOS routing, including system VPNs.
    if connect {
        let (host, port) = authority(dest, None).ok_or_else(invalid)?;
        let mut upstream = direct(host, port)?;
        upstream.write_all(&data[end + 4..])?;
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        Ok(upstream)
    } else {
        let url = dest.strip_prefix("http://").ok_or_else(invalid)?;
        let (addr, path) = url.split_once('/').unwrap_or((url, ""));
        let (host, port) = authority(addr, Some(80)).ok_or_else(invalid)?;
        let mut upstream = direct(host, port)?;
        upstream.set_write_timeout(Some(TIMEOUT))?;
        write!(
            upstream,
            "{method} /{path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n"
        )?;
        for line in lines {
            let key = line
                .split_once(':')
                .ok_or_else(invalid)?
                .0
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                key.as_str(),
                "host" | "proxy-connection" | "proxy-authorization" | "connection"
            ) {
                write!(upstream, "{line}\r\n")?
            }
        }
        upstream.write_all(b"\r\n")?;
        upstream.write_all(&data[end + 4..])?;
        Ok(upstream)
    }
}
fn serve(mut client: TcpStream, choose: impl FnOnce(bool) -> [Option<u16>; 2]) -> io::Result<()> {
    // BSD accepts can inherit O_NONBLOCK from the launchd listener.
    client.set_nonblocking(false)?;
    client.set_read_timeout(Some(Duration::from_secs(15)))?;
    client.set_write_timeout(Some(TIMEOUT))?;
    let Ok(mut remote) = open(&mut client, choose) else {
        let _ = client.write_all(BAD);
        return Ok(());
    };
    client.set_read_timeout(None)?;
    remote.set_read_timeout(None)?;
    let mut from = client.try_clone()?;
    let mut to = remote.try_clone()?;
    thread::scope(|scope| {
        scope.spawn(move || {
            let _ = io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Write);
        });
        let _ = io::copy(&mut remote, &mut client);
        let _ = client.shutdown(Shutdown::Both);
    });
    Ok(())
}
fn main() -> io::Result<()> {
    let sock = listener()?;
    sock.set_nonblocking(true)?;
    let active = Arc::new(());
    let mut idle = Instant::now();
    loop {
        match sock.accept() {
            Ok((client, peer)) => {
                if !peer.ip().is_loopback() || Arc::strong_count(&active) > 96 {
                    continue;
                }
                let ticket = active.clone();
                thread::spawn(move || {
                    let _ = serve(client, |https| routes(session(), https));
                    drop(ticket);
                });
                idle = Instant::now();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Arc::strong_count(&active) == 1 && idle.elapsed() > Duration::from_secs(60) {
                    return Ok(());
                }
                use std::os::fd::AsRawFd;
                #[repr(C)]
                struct PollFd {
                    fd: i32,
                    events: i16,
                    revents: i16,
                }
                unsafe extern "C" {
                    fn poll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
                }
                let mut fd = PollFd {
                    fd: sock.as_raw_fd(),
                    events: 1,
                    revents: 0,
                };
                // Wait for a new client without polling the system proxy in the background.
                unsafe {
                    poll(&mut fd, 1, 10000);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn socket() -> TcpListener {
        TcpListener::bind(("127.0.0.1", 0)).unwrap()
    }
    #[test]
    fn single_listener_visible() {
        let active = socket();
        let other = socket();
        let port = active.local_addr().unwrap().port();
        let missing = other.local_addr().unwrap().port();
        drop(other);
        assert!(listeners(missing).is_empty());
        assert!(
            listeners(port)
                .lines()
                .any(|l| l == format!("n127.0.0.1:{port}"))
        );
    }
    #[test]
    fn system_loopback() {
        assert_eq!(
            system_proxy(
                "HTTPSEnable : 1\nHTTPSProxy : 127.0.0.1\nHTTPSPort : 12345",
                true
            ),
            Some(12345)
        );
        assert_eq!(
            system_proxy(
                "HTTPSEnable : 1\nHTTPSProxy : 127.0.0.1\nHTTPSPort : 18888",
                true
            ),
            None
        );
        assert!(authority("user@example.com:443", None).is_none());
    }
    #[test]
    fn default_route() {
        let target = socket();
        let bridge = socket();
        let mut browser = TcpStream::connect(bridge.local_addr().unwrap()).unwrap();
        let (mut client, _) = bridge.accept().unwrap();
        write!(
            browser,
            "CONNECT {} HTTP/1.1\r\n\r\n",
            target.local_addr().unwrap()
        )
        .unwrap();
        let _up = open(&mut client, |_| [None, None]).unwrap();
        assert!(header(&mut browser).unwrap().starts_with(b"HTTP/1.1 200"));
        target.set_nonblocking(true).unwrap();
        assert!(target.accept().is_ok());
    }
    #[test]
    fn failover_connect() {
        let proxy = socket();
        let fallback = socket();
        let bridge = socket();
        let mut browser = TcpStream::connect(bridge.local_addr().unwrap()).unwrap();
        let (mut client, _) = bridge.accept().unwrap();
        let ports = [
            Some(proxy.local_addr().unwrap().port()),
            Some(fallback.local_addr().unwrap().port()),
        ];
        thread::scope(|s| {
            for (srv, status) in [(proxy, "503 Failure"), (fallback, "200 OK")] {
                s.spawn(move || {
                    let (mut remote, _) = srv.accept().unwrap();
                    assert_eq!(
                        header(&mut remote).unwrap(),
                        b"CONNECT example.invalid:443 HTTP/1.1\r\n\r\n"
                    );
                    write!(remote, "HTTP/1.1 {status}\r\n\r\n").unwrap();
                });
            }
            browser
                .write_all(b"CONNECT example.invalid:443 HTTP/1.1\r\n\r\n")
                .unwrap();
            let _up = open(&mut client, |_| ports).unwrap();
            assert!(header(&mut browser).unwrap().starts_with(b"HTTP/1.1 200"));
        });
    }
    #[test]
    #[ignore = "Uses live public HTTPS through local proxy services"]
    fn live() {
        for (name, ports) in [
            ("Preferred", routes(session(), true)),
            ("Without Kitsune", routes(None, true)),
            ("System network", [None, None]),
        ] {
            let sock = socket();
            let addr = sock.local_addr().unwrap();
            sock.set_nonblocking(true).unwrap();
            let job = thread::spawn(move || {
                loop {
                    match sock.accept() {
                        Ok((client, _)) => break serve(client, |_| ports),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10))
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
            });
            let out = output(
                "/usr/bin/curl",
                &[
                    "-q",
                    "--noproxy",
                    "",
                    "--proxy",
                    &format!("http://{addr}"),
                    "--max-time",
                    "15",
                    "-fsS",
                    "https://claude.ai/cdn-cgi/trace",
                ],
            )
            .unwrap();
            let loc = out.lines().find(|line| line.starts_with("loc=")).unwrap();
            println!("{name}: {ports:?}, {loc}");
            job.join().unwrap().unwrap();
        }
    }
}
