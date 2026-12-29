use crate::{
    config::*,
    session::{ADMIN, quote},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

fn query(key: &str) -> Result<String> {
    let mut cmd = Command::new("/usr/sbin/scutil");
    if key.is_empty() {
        cmd.arg("--proxy");
    }
    let mut proc = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    if !key.is_empty() {
        writeln!(proc.stdin.take().unwrap(), "show {key}")?;
    }
    let out = proc.wait_with_output()?;
    ensure!(out.status.success(), "Нет доступа к настройкам сети.");
    Ok(String::from_utf8(out.stdout)?)
}
fn value<'a>(dict: &'a str, name: &str) -> Option<&'a str> {
    dict.lines()
        .filter_map(|s| s.trim().split_once(" : "))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}
fn fallback(d: &str, proto: &str, c: &ProxyConfig) -> Result<String> {
    if value(d, &format!("{proto}Enable")) != Some("1") {
        return Ok("DIRECT".into());
    }
    let port = value(d, &format!("{proto}Port"))
        .and_then(|p| p.parse::<u16>().ok())
        .context("Нет порта системного прокси.")?;
    ensure!(
        matches!(
            value(d, &format!("{proto}Proxy")),
            Some("127.0.0.1" | "localhost")
        ) && port > 0
            && port != c.local_port
            && port != c.pac_port,
        "Системный прокси занят другим профилем."
    );
    Ok(format!("PROXY 127.0.0.1:{port}"))
}
fn rules(c: &ProxyConfig, d: &str) -> Result<String> {
    ensure!(
        [
            "ProxyAutoConfigEnable",
            "ProxyAutoDiscoveryEnable",
            "SOCKSEnable"
        ]
        .iter()
        .all(|k| value(d, k) != Some("1")),
        "Уже действует другой PAC или SOCKS."
    );
    let http = fallback(d, "HTTP", c)?;
    let https = fallback(d, "HTTPS", c)?;
    Ok(c.pac().replace("return \"DIRECT\";", &format!("if (url.indexOf(\"https:\") === 0) return \"{https}\";\n  if (url.indexOf(\"http:\") === 0) return \"{http}\";\n  return \"DIRECT\";")))
}
pub struct Route {
    pub pac: String,
    pub url: String,
    pub problem: String,
    child: Option<Child>,
    marker: PathBuf,
}
impl Route {
    pub fn start(c: &ProxyConfig, tmp: &std::path::Path) -> Self {
        let mut r = Self {
            pac: c.pac(),
            url: c.pac_url(),
            problem: String::new(),
            child: None,
            marker: tmp.join("route-active"),
        };
        if !cfg!(test)
            && let Err(e) = r.install(c)
        {
            r.problem = e.to_string();
        }
        r
    }
    fn install(&mut self, c: &ProxyConfig) -> Result<()> {
        let state = query("State:/Network/Global/IPv4")?;
        let id = value(&state, "PrimaryService").context("Нет активной сети IPv4.")?;
        ensure!(
            id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "Неизвестный сетевой интерфейс."
        );
        let token = String::from_utf8(Command::new("/usr/bin/uuidgen").output()?.stdout)?
            .trim()
            .to_owned();
        ensure!(
            token.len() == 36 && token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
            "Не удалось создать идентификатор PAC."
        );
        let dynamic = query(&format!("State:/Network/Service/{id}/Proxies"))?;
        let original = if dynamic.contains("No such key") {
            "absent".into()
        } else {
            hash(dynamic.as_bytes())
        };
        let system = query("")?;
        self.pac = rules(c, &system)?;
        self.url = format!("{}?v={token}", c.pac_url());
        atomic_write(&self.marker, b"1")?;
        let args = [
            std::process::id().to_string(),
            self.marker.display().to_string(),
            id.to_owned(),
            c.pac_port.to_string(),
            token,
            original,
        ];
        let command = format!(
            "/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root /bin/sh -c {} kk {}",
            quote(include_str!("route.sh")),
            args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
        );
        self.child = Some(
            Command::new("/usr/bin/osascript")
                .args(["-e", ADMIN, &command])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        Ok(())
    }
    pub fn applied(&mut self) -> bool {
        if self.child.is_none() {
            return false;
        }
        if self
            .child
            .as_mut()
            .unwrap()
            .try_wait()
            .ok()
            .flatten()
            .is_some()
        {
            self.problem = "macOS не применила PAC. Проверьте разрешение или другой VPN.".into();
            self.child = None;
            return false;
        }
        let d = query("").unwrap_or_default();
        value(&d, "ProxyAutoConfigEnable") == Some("1")
            && value(&d, "ProxyAutoConfigURLString") == Some(self.url.as_str())
            && value(&d, "HTTPEnable") != Some("1")
            && value(&d, "HTTPSEnable") != Some("1")
    }
}
impl Drop for Route {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.marker);
        if let Some(mut child) = self.child.take() {
            for _ in 0..30 {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

pub fn probe(url: &str, proxy: &str) -> (bool, String) {
    let out = Command::new("/usr/bin/curl")
        .args([
            "-q",
            "--noproxy",
            "",
            "--proxy",
            proxy,
            "-fsS",
            "--max-time",
            "8",
            "--max-filesize",
            "16384",
            url,
        ])
        .output();
    if let Ok(o) = out
        && o.status.success()
    {
        let body = String::from_utf8_lossy(&o.stdout);
        return trace(&body);
    }
    (false, "Не удалось проверить выход через SSH.".into())
}
fn trace(body: &str) -> (bool, String) {
    let ip = body
        .lines()
        .find_map(|s| s.strip_prefix("ip="))
        .and_then(|s| s.parse::<std::net::IpAddr>().ok());
    let country = body
        .lines()
        .find_map(|s| s.strip_prefix("loc="))
        .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase()));
    if let (Some(ip), Some(country)) = (ip, country) {
        return (
            country != "RU",
            format!(
                "Выход {ip}, {country}{}",
                if country == "RU" {
                    " · проверка региона не пройдена"
                } else {
                    ""
                }
            ),
        );
    }
    (false, "Не удалось проверить выход через SSH.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_requires_valid_address_and_region() {
        assert!(trace("ip=192.0.2.1\nloc=FI\n").0);
        assert!(!trace("ip=192.0.2.1\nloc=RU\n").0);
        assert!(!trace("ip=invalid\nloc=FI\n").0);
        assert!(!trace("ip=192.0.2.1").0);
    }
    #[test]
    fn preserves_existing_proxy() {
        let c = ProxyConfig::default();
        let other = "HTTPEnable : 1\nHTTPPort : 1082\nHTTPProxy : 127.0.0.1\nHTTPSEnable : 1\nHTTPSPort : 1082\nHTTPSProxy : 127.0.0.1";
        let pac = rules(&c, other).unwrap();
        assert_eq!(pac.matches("PROXY 127.0.0.1:1082").count(), 2);
        assert!(pac.contains("PROXY 127.0.0.1:8888"));
        assert!(rules(&c, "ProxyAutoConfigEnable : 1").is_err());
        assert!(rules(&c, &other.replace("1082", "8888")).is_err());
        assert!(rules(&c, &other.replace("127.0.0.1", "elsewhere")).is_err());
    }
}
