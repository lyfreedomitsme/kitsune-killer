//! Mac-only preferences, scoped to the selected profile. The imported SSH
//! configuration and its credentials are never rewritten by this editor.
use crate::config::{Files, ProxyConfig, hash, read, save};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

use std::sync::atomic::{AtomicBool, Ordering};

// Saving rules during SSH backoff or a pending macOS dialog must not lose
// the request. The manual refresh flag may already be consumed by retry().
static DIRTY: AtomicBool = AtomicBool::new(false);
pub fn take_changes() -> bool {
    DIRTY.swap(false, Ordering::AcqRel)
}

pub const YOUTUBE: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "youtube-nocookie.com",
    "googlevideo.com",
    "ytimg.com",
    "youtubei.googleapis.com",
    "youtube.googleapis.com",
    "yt3.ggpht.com",
    "yt4.ggpht.com",
];
pub const GEMINI: &[&str] = &[
    "gemini.google.com",
    "aistudio.google.com",
    "generativelanguage.googleapis.com",
];
pub const GROUPS: [(&str, &[&str]); 6] = [
    ("YouTube", YOUTUBE),
    (
        "ChatGPT и OpenAI",
        &[
            "chatgpt.com",
            "openai.com",
            "oaistatic.com",
            "oaiusercontent.com",
        ],
    ),
    ("Gemini и AI Studio", GEMINI),
    ("Google", &["google.com", "google.ru"]),
    (
        "Claude",
        &[
            "claude.ai",
            "claude.com",
            "anthropic.com",
            "claudeusercontent.com",
            "claude.site",
        ],
    ),
    ("Threads", &["threads.com", "threads.net"]),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub groups: [bool; 6],
    pub custom: String,
    pub cli: [bool; 3],
}

fn normalize(line: &str) -> Result<String> {
    let line = line.trim().to_lowercase();
    let host = if let Some(url) = line
        .strip_prefix("https://")
        .or_else(|| line.strip_prefix("http://"))
    {
        url.split(['/', '?', '#']).next().unwrap_or_default()
    } else {
        line.as_str()
    };
    let host = host.trim_end_matches('.');
    let host = host.strip_prefix("*.").unwrap_or(host);
    let name =
        idna::domain_to_ascii_strict(host).map_err(|_| anyhow::anyhow!("Проверьте домен."))?;
    ensure!(name.contains('.') && name.parse::<std::net::IpAddr>().is_err()
        && !name.ends_with(".local") && !name.ends_with(".localhost")
        && name.split('.').all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c==b'-')),
        "Нужен домен сайта без порта.");
    Ok(name)
}

fn grouped(host: &str) -> bool {
    GROUPS.iter().any(|(_, domains)| domains.contains(&host))
}

impl Rules {
    pub fn from_proxy(c: &ProxyConfig) -> Self {
        let domains = c.clean_domains();
        let groups =
            GROUPS.map(|(_, names)| names.iter().any(|name| domains.iter().any(|d| d == name)));
        let custom = domains
            .into_iter()
            .filter(|d| !grouped(d))
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            groups,
            custom,
            cli: [c.claude_code, c.codex_cli, c.gemini_cli],
        }
    }
    pub fn validated(&self) -> Result<Self> {
        let mut names = Vec::new();
        for (i, line) in self.custom.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let name = normalize(line)
                .with_context(|| format!("Строка {}. Укажите домен или ссылку на сайт.", i + 1))?;
            ensure!(
                !grouped(&name),
                "Строка {}. Для этого домена есть переключатель выше.",
                i + 1
            );
            if !names.contains(&name) {
                names.push(name);
            }
            ensure!(names.len() <= 500, "Можно добавить до 500 сайтов.");
        }
        Ok(Self {
            custom: names.join("\n"),
            ..self.clone()
        })
    }
    pub fn save_for(&self, c: &ProxyConfig) -> Result<Self> {
        let next = self.validated()?;
        save(
            c.rules_path
                .as_deref()
                .context("Выберите профиль прокси.")?,
            &next,
        )?;
        DIRTY.store(true, Ordering::Release);
        Ok(next)
    }
    fn apply(&self, c: &mut ProxyConfig) {
        c.domains = self.custom.lines().map(str::to_owned).collect();
        for (enabled, (_, names)) in self.groups.iter().zip(GROUPS) {
            if *enabled {
                c.domains.extend(names.iter().map(|d| d.to_string()));
            }
        }
        [c.claude_code, c.codex_cli, c.gemini_cli] = self.cli;
    }
}

pub fn load(c: &mut ProxyConfig, profile: &Path) -> Result<()> {
    let mut id = profile.as_os_str().as_encoded_bytes().to_vec();
    id.extend(format!("\0{}\0{}\0{}", c.host, c.ssh_port, c.user).as_bytes());
    let path = Files::path()?.with_file_name(format!("sites-{}.json", hash(&id)));
    c.rules_path = Some(path);
    if !reload(c)? {
        for name in YOUTUBE {
            if !c.domains.iter().any(|d| d.eq_ignore_ascii_case(name)) {
                c.domains.push(name.to_string());
            }
        }
    }
    Ok(())
}

pub fn reload(c: &mut ProxyConfig) -> Result<bool> {
    let Some(path) = &c.rules_path else {
        return Ok(false);
    };
    if !path.try_exists()? {
        return Ok(false);
    }
    let rules: Rules =
        serde_json::from_slice(&read(path)?).context("Не удалось прочитать правила сайтов.")?;
    rules.validated()?.apply(c);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editor_accepts_only_sites() {
        assert_eq!(
            normalize("https://WWW.Example.org/path?q=hidden").unwrap(),
            "www.example.org"
        );
        assert_eq!(normalize("*.Example.org.").unwrap(), "example.org");
        assert_eq!(normalize("пример.рф").unwrap(), "xn--e1afmkfd.xn--p1ai");
        for bad in [
            "localhost",
            "*.com",
            "user@site.org",
            "127.0.0.1",
            "https://example.org:8080",
            "not a domain",
            "a.b/",
            "a.b;return",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn profile_rules_roundtrip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut c = ProxyConfig {
            rules_path: Some(dir.path().join("sites.json")),
            ..Default::default()
        };
        let mut r = Rules::from_proxy(&c);
        r.custom = "https://Example.org/path\nexample.org\n".into();
        r.groups = [true, false, false, true, true, false];
        r.cli = [false, true, false];
        let saved = r.save_for(&c)?;
        assert_eq!(saved.custom, "example.org");
        assert!(reload(&mut c)?);
        assert_eq!(Rules::from_proxy(&c), saved);
        for name in YOUTUBE {
            assert!(c.domains.iter().any(|n| n == name));
        }
        assert!(!c.pac().contains("chatgpt.com"));
        if let Some(dir) = std::env::var_os("KK_PREVIEWS") {
            std::fs::write(Path::new(&dir).join("google.pac"), c.pac())?;
        }
        r.groups[0] = false;
        r.save_for(&c)?;
        reload(&mut c)?;
        assert!(!c.pac().contains("googlevideo.com"));
        Ok(())
    }
}
