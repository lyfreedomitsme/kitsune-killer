//! Windows-compatible Proxy Tunnel JSON schema and PAC from desktop/src/config.rs.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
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
    #[serde(skip)]
    pub rules_path: Option<PathBuf>,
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
            domains: DEFAULT_DOMAINS
                .iter()
                .chain(crate::sites::YOUTUBE)
                .map(|name| (*name).into())
                .collect(),
            rules_path: None,
            seen_defaults: None,
            start_proxy_on_launch: false,
            claude_code: true,
            codex_cli: true,
            gemini_cli: true,
        }
    }
}

impl ProxyConfig {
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

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }
    pub fn pac_url(&self) -> String {
        format!("http://127.0.0.1:{}/proxy.pac", self.pac_port)
    }
    pub fn pac(&self) -> String {
        let names = self.clean_domains();
        let domains = serde_json::to_string(&names).expect("strings serialize");
        // A broad Google rule must not turn Gemini back on.
        let excluded = crate::sites::GEMINI
            .iter()
            .filter(|d| d.ends_with(".google.com") && !names.iter().any(|n| n == **d))
            .collect::<Vec<_>>();
        let excluded = serde_json::to_string(&excluded).expect("strings serialize");
        format!(
            r#"function FindProxyForURL(url, host) {{
  var domains = {domains};
  host = host.toLowerCase().replace(/\.$/, "");
  var excluded = {excluded};
  var skipGoogle = false;
  for (var j = 0; j < excluded.length; j++) {{
    if (host === excluded[j] || dnsDomainIs(host, "." + excluded[j])) skipGoogle = true;
  }}
  for (var i = 0; i < domains.length; i++) {{
    if (skipGoogle && domains[i] === "google.com") continue;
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

pub const PIN: &str = "5736ff165d3566ccf7140229d8b6f0be53678da822465f37405fec3703df3088";
pub const ITEMS: [(&str, &str); 7] = [
    ("Конфигурация SSH", ".conf с LocalForward"),
    ("Профиль Kitsune", "JSON с сервера"),
    ("Ключ SSH", "Из .conf или ssh-agent"),
    ("Известные узлы", "Из .conf или ~/.ssh/known_hosts"),
    ("Настройки прокси", "config.json"),
    ("Ключ туннеля", "tunnel_rsa"),
    ("Известные узлы", "known_hosts.json или known_hosts"),
];
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Files {
    pub paths: [PathBuf; 7],
}
impl Files {
    pub fn path() -> Result<PathBuf> {
        let root = PathBuf::from(std::env::var_os("HOME").context("HOME")?)
            .join("Library/Application Support/Kitsune Killer");
        fs::create_dir_all(&root)?;
        ensure!(!root.is_symlink(), "Недопустимый путь настроек.");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        Ok(root.join("paths.json"))
    }
    pub fn load() -> Result<Self> {
        let p = Self::path()?;
        if p.exists() {
            Ok(serde_json::from_slice(&fs::read(p)?)?)
        } else {
            Ok(Self::default())
        }
    }
    pub fn select(&mut self, slot: usize, p: PathBuf) -> Result<()> {
        let mut f = self.clone();
        if !p.as_os_str().is_empty() {
            ensure!(p.is_absolute() && p.is_file(), "Файл недоступен.")
        }
        f.paths[slot] = p;
        save(&Self::path()?, &f)?;
        *self = f;
        Ok(())
    }
    pub fn complete(&self, mode: usize) -> bool {
        let range = if mode == 0 { 0..2 } else { 4..7 };
        self.paths[range].iter().all(|p| p.is_file())
    }
    pub fn proxy(&self) -> Result<ProxyConfig> {
        let mut c = self.proxy_source()?;
        crate::sites::load(&mut c, &self.paths[4])?;
        Ok(c)
    }
    pub fn proxy_source(&self) -> Result<ProxyConfig> {
        let mut c: ProxyConfig = serde_json::from_slice(&read(&self.paths[4])?)
            .map_err(|_| anyhow::anyhow!("Проверьте config.json прокси."))?;
        c.host = c.host.trim().to_owned();
        c.user = c.user.trim().to_owned();
        ensure!(
            safe_name(&c.host) && safe_name(&c.user),
            "Проверьте адрес и пользователя SSH."
        );
        c.validate()?;
        ensure!(
            c.local_port >= 1024 && c.pac_port >= 1024,
            "Для локальных соединений нужны порты от 1024."
        );
        Ok(c)
    }
}
pub fn safe_name(s: &str) -> bool {
    s.len() <= 253
        && s.as_bytes()
            .first()
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}
pub fn read(p: &Path) -> Result<Vec<u8>> {
    ensure!(
        p.is_file() && p.metadata()?.len() <= 4 * 1024 * 1024,
        "Проверьте доступность и размер файла."
    );
    let mut b = fs::read(p)?;
    if b.starts_with(&[239, 187, 191]) {
        b.drain(..3);
    }
    ensure!(!b.is_empty(), "Пустой файл.");
    Ok(b)
}
pub fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
pub fn engine() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(p) = std::env::var_os("KK_TEST_ENGINE") {
        let p = PathBuf::from(p);
        ensure!(hash(&fs::read(&p)?) == PIN, "Privacy");
        return Ok(p);
    }
    let p = std::env::current_exe()?
        .parent()
        .context("Bundle")?
        .join("../Resources/kitsune");
    ensure!(
        p.is_file() && hash(&fs::read(&p)?) == PIN,
        "Проверка Privacy 1.3.2 не пройдена. Переустановите приложение."
    );
    Ok(p)
}
/// Build only the session copy. Keep the primary endpoint strict even when
/// importing Windows profiles with additional remote fallback addresses.
pub fn profile(b: &[u8]) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    struct Profile {
        server: String,
        #[serde(default)]
        servers: Option<Vec<String>>,
    }
    let profile: Profile =
        serde_json::from_slice(b).map_err(|_| anyhow::anyhow!("Проверьте JSON и поле server."))?;
    ensure!(
        profile.server == LOOPBACK,
        "В профиле нужен server = {LOOPBACK}."
    );
    let mut obj: serde_json::Value = serde_json::from_slice(b)?;
    for k in obj.as_object().context("JSON")?.keys() {
        if (k.eq_ignore_ascii_case("server") || k.eq_ignore_ascii_case("servers"))
            && k != &k.to_ascii_lowercase()
        {
            bail!("Проверьте регистр ключей server и servers.")
        }
    }
    if profile.servers.is_some() {
        obj.as_object_mut().context("JSON")?.remove("servers");
        return Ok(serde_json::to_vec(&obj)?);
    }
    Ok(b.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_profile() {
        for s in [
            r#"{"server":"example.com"}"#,
            r#"{"server":"127.0.0.1:18443","servers":"invalid"}"#,
            r#"{"server":"127.0.0.1:18443","Server":"x"}"#,
            r#"{"server":"x","server":"127.0.0.1:18443"}"#,
        ] {
            assert!(profile(s.as_bytes()).is_err());
        }
        assert!(profile(br#"{"server":"127.0.0.1:18443"}"#).is_ok());
    }
    #[test]
    fn fallback_only_removed_from_session() {
        let source =
            br#"{"server":"127.0.0.1:18443","servers":["remote:443"],"other":{"value":true}}"#;
        let result = profile(source).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&result).unwrap();
        assert_eq!(
            data,
            serde_json::json!({"server":LOOPBACK,"other":{"value":true}})
        );
        assert_eq!(profile(&result).unwrap(), result);
    }
    #[test]
    fn legacy_proxy() {
        let c: ProxyConfig = serde_json::from_str(
            r#"{"Host":"example.org","SshPort":2244,"Domains":["EXAMPLE.org","bad$script"]}"#,
        )
        .unwrap();
        assert_eq!(c.ssh_port, 2244);
        assert_eq!(c.clean_domains(), ["example.org"]);
        assert!(c.pac().contains("PROXY 127.0.0.1:8888"));
    }
}
