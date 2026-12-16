use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const LOOPBACK: &str = "127.0.0.1:18443";
const DEFAULT_DOMAINS: &[&str] = &[
    "claude.ai",
    "claude.com",
    "anthropic.com",
    "claudeusercontent.com",
    "claude.site",
    "threads.net",
    "threads.com",
    "gemini.google.com",
    "aistudio.google.com",
    "chatgpt.com",
    "openai.com",
    "oaistatic.com",
    "oaiusercontent.com",
];

#[derive(Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub home: PathBuf,
    pub roaming: PathBuf,
}

impl Paths {
    pub fn from_environment() -> Result<Self> {
        let roaming = PathBuf::from(env::var_os("APPDATA").context("Папка AppData недоступна.")?);
        let home =
            PathBuf::from(env::var_os("USERPROFILE").context("Папка пользователя недоступна.")?);
        let data = roaming.join("Proxy Tunnel");
        fs::create_dir_all(&data)?;
        Ok(Self {
            data,
            home,
            roaming,
        })
    }

    pub fn log(&self, message: impl AsRef<str>) {
        static LOCK: Mutex<()> = Mutex::new(());
        let Ok(_lock) = LOCK.lock() else { return };
        let Ok(mut file) = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.data.join("log.txt"))
        else {
            return;
        };
        let stamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        for line in message.as_ref().lines().filter(|line| !line.is_empty()) {
            let _ = writeln!(file, "{stamp} {line}");
        }
    }

    pub fn journal(&self) -> Result<Vec<String>> {
        let mut file = match File::open(self.data.join("log.txt")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let offset = file.metadata()?.len().saturating_sub(48 * 1024);
        file.seek(SeekFrom::Start(offset))?;
        let mut reader = BufReader::new(file);
        if offset > 0 {
            reader.read_until(b'\n', &mut Vec::new())?;
        }
        let mut bytes = Vec::new();
        reader.take(48 * 1024).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .rev()
            .take(100)
            .map(str::to_owned)
            .collect())
    }

    pub fn tunnel_key(&self) -> PathBuf {
        self.data.join("tunnel_rsa")
    }
    pub fn admin_key(&self) -> PathBuf {
        self.data.join("admin_rsa")
    }
    pub fn host_keys(&self) -> PathBuf {
        self.data.join("known_hosts.json")
    }
}

pub fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .with_context(|| format!("Не удалось прочитать {}.", path.display()))?,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn atomic_write(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = path.parent().context("У файла нет родительской папки.")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn save(path: &Path, data: &impl Serialize) -> Result<()> {
    atomic_write(path, &serde_json::to_vec_pretty(data)?)
}

pub fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProxyConfig {
    pub host: String,
    pub ssh_port: u16,
    pub user: String,
    pub admin_user: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub pac_port: u16,
    pub domains: Vec<String>,
    pub seen_defaults: Option<Vec<String>>,
    pub start_proxy_on_launch: bool,
    pub claude_code: bool,
    #[serde(rename = "CodexCLI")]
    pub codex_cli: bool,
    #[serde(rename = "GeminiCLI")]
    pub gemini_cli: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            ssh_port: 22,
            user: "tunnel".into(),
            admin_user: "root".into(),
            local_port: 8888,
            remote_port: 8888,
            pac_port: 8889,
            domains: DEFAULT_DOMAINS.iter().map(|name| (*name).into()).collect(),
            seen_defaults: None,
            start_proxy_on_launch: false,
            claude_code: true,
            codex_cli: true,
            gemini_cli: true,
        }
    }
}

impl ProxyConfig {
    pub fn load(paths: &Paths) -> Result<Self> {
        let existing: Option<Self> = load(&paths.data.join("config.json"))?;
        let from_disk = existing.is_some();
        let mut config = existing.unwrap_or_default();
        let mut seen = config.seen_defaults.take().unwrap_or_default();
        let mut changed = false;
        let mut domains = config.clean_domains();
        for domain in DEFAULT_DOMAINS {
            if seen.iter().any(|name| name == domain) {
                continue;
            }
            seen.push((*domain).into());
            changed = true;
            if !domains.iter().any(|name| name == domain) {
                domains.push((*domain).into());
                config.domains.push((*domain).into());
            }
        }
        config.seen_defaults = Some(seen);
        if changed && from_disk {
            config.save(paths)?;
        }
        Ok(config)
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        save(&paths.data.join("config.json"), self)
    }

    pub fn clean_domains(&self) -> Vec<String> {
        let mut result = Vec::new();
        for domain in &self.domains {
            let domain = domain.trim().trim_matches('.').to_lowercase();
            if !domain.is_empty()
                && domain
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
                && !result.contains(&domain)
            {
                result.push(domain);
            }
        }
        result
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            [
                self.ssh_port,
                self.local_port,
                self.remote_port,
                self.pac_port
            ]
            .iter()
            .all(|port| *port != 0),
            "Порты должны быть в диапазоне от 1 до 65535."
        );
        ensure!(
            self.local_port != self.pac_port && ![self.local_port, self.pac_port].contains(&18443),
            "Локальные порты прокси, PAC и Kitsune должны различаться."
        );
        for name in [&self.user, &self.admin_user] {
            ensure!(
                !name.trim().is_empty()
                    && !name.chars().any(|c| c.is_control() || c.is_whitespace()),
                "Укажите имя пользователя SSH без пробелов."
            );
        }
        Ok(())
    }

    pub fn configured(&self, paths: &Paths) -> bool {
        !self.host.trim().is_empty() && paths.tunnel_key().is_file()
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }
    pub fn pac_url(&self) -> String {
        format!("http://127.0.0.1:{}/proxy.pac", self.pac_port)
    }
    pub fn pac(&self) -> String {
        let domains = serde_json::to_string(&self.clean_domains()).expect("strings serialize");
        format!(
            r#"function FindProxyForURL(url, host) {{
  var domains = {domains};
  host = host.toLowerCase();
  for (var i = 0; i < domains.length; i++) {{
    if (host === domains[i] || dnsDomainIs(host, "." + domains[i])) {{
      return "PROXY 127.0.0.1:{}";
    }}
  }}
  return "DIRECT";
}}"#,
            self.local_port
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_and_pac() -> Result<()> {
        let sandbox = tempfile::tempdir()?;
        let path = sandbox.path().to_path_buf();
        let paths = Paths {
            data: path.clone(),
            home: path.clone(),
            roaming: path,
        };
        let original = r#"{"Host":"example.com","SshPort":2244,"CodexCLI":false,"GeminiCLI":true,"Domains":["example.com","bad\"script"],"SeenDefaults":["claude.ai"]}"#;
        fs::write(paths.data.join("config.json"), original)?;
        let mut first = ProxyConfig::load(&paths)?;
        assert_eq!(first.ssh_port, 2244);
        assert!(!first.start_proxy_on_launch);
        assert!(!first.codex_cli && first.gemini_cli);
        assert!(!first.domains.iter().any(|name| name == "claude.ai"));
        assert!(first.pac().contains("\"example.com\""));
        assert!(!first.pac().contains("bad"));
        first.start_proxy_on_launch = true;
        first.save(&paths)?;
        let second = ProxyConfig::load(&paths)?;
        assert!(second.start_proxy_on_launch);
        assert_eq!(first.domains, second.domains);
        Ok(())
    }
}
