use crate::config::*;
use anyhow::{Context, Result, ensure};
use std::{fs, path::PathBuf};
const BLOCK: &str = include_str!("terminal.zsh");

fn rc() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("HOME").context("HOME")?).join(".zshrc"))
}
pub fn installed() -> bool {
    rc().ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .is_some_and(|s| s.contains(BLOCK))
}
pub fn toggle() -> Result<()> {
    let path = rc()?;
    ensure!(
        !path.is_symlink(),
        "~/.zshrc является ссылкой. Проверьте конфигурацию zsh."
    );
    let mut text = if path.exists() {
        fs::read_to_string(&path)?
    } else {
        String::new()
    };
    if text.contains(BLOCK) {
        text = text.replacen(BLOCK, "", 1);
    } else {
        ensure!(
            !text.contains(">>> Kitsune Killer SSH proxy"),
            "В ~/.zshrc уже есть изменённый блок Kitsune."
        );
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(BLOCK);
    }
    atomic_write(&path, text.as_bytes())
}

pub struct Session(PathBuf);
impl Session {
    pub fn start(c: &ProxyConfig) -> Result<Self> {
        let path = Files::path()?.with_file_name("terminal-session");
        let line = session_line(c);
        atomic_write(&path, line.as_bytes())?;
        Ok(Self(path))
    }
}
pub fn active(c: &ProxyConfig) -> bool {
    installed()
        && Files::path()
            .ok()
            .and_then(|p| fs::read_to_string(p.with_file_name("terminal-session")).ok())
            .is_some_and(|s| s == session_line(c))
}
fn session_line(c: &ProxyConfig) -> String {
    let commands = [
        ("claude", c.claude_code),
        ("codex", c.codex_cli),
        ("gemini", c.gemini_cli),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect::<Vec<_>>()
    .join(",");
    format!("{} {} {}\n", std::process::id(), c.local_port, commands)
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
