use std::{
    ffi::{OsString, c_void},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use windows_sys::Win32::{
    Networking::WinInet::{
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
    },
    System::Environment::ExpandEnvironmentStringsW,
    UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    },
};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, REG_EXPAND_SZ},
};

use crate::{
    config::{self, Paths, ProxyConfig},
    platform::wide,
};

const INTERNET: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP: &str = "Kitsune Killer";
const TOOLS: [&str; 2] = ["codex", "gemini"];

fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

pub fn autostart() -> bool {
    hkcu()
        .open_subkey(RUN)
        .ok()
        .is_some_and(|key| key.get_raw_value(APP).is_ok())
}

pub fn set_autostart(enable: bool) -> Result<()> {
    let (key, _) = hkcu().create_subkey(RUN)?;
    if enable {
        key.set_value(APP, &format!("\"{}\"", std::env::current_exe()?.display()))?;
    } else {
        delete_value(&key, APP)?;
    }
    Ok(())
}

pub fn migrate_autostart() -> Result<()> {
    let Some(key) = hkcu().open_subkey(RUN).ok() else {
        return Ok(());
    };
    let legacy: Option<String> = key.get_value("Proxy Tunnel").ok();
    let ours = key.get_raw_value(APP).is_ok();
    let supported = legacy.as_deref().is_some_and(|path| {
        Path::new(path.trim_matches('"'))
            .file_name()
            .and_then(|file| file.to_str())
            .is_some_and(|file| file.eq_ignore_ascii_case("ProxyTunnel.exe"))
    });
    if ours || supported {
        set_autostart(true)?;
    }
    if supported {
        let (key, _) = hkcu().create_subkey(RUN)?;
        delete_value(&key, "Proxy Tunnel")?;
    }
    Ok(())
}

fn delete_value(key: &RegKey, name: &str) -> io::Result<()> {
    match key.delete_value(name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn pac_value() -> Result<Option<String>> {
    match hkcu()
        .open_subkey(INTERNET)
        .and_then(|key| key.get_value("AutoConfigURL"))
    {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn own_pac(value: &str, base: &str) -> bool {
    value == base
        || value
            .strip_prefix(base)
            .is_some_and(|tail| tail.starts_with('?'))
}

fn apply_pac(value: Option<&str>) -> Result<()> {
    let (key, _) = hkcu().create_subkey(INTERNET)?;
    match value {
        Some(value) => key.set_value("AutoConfigURL", &value)?,
        None => delete_value(&key, "AutoConfigURL")?,
    }
    unsafe {
        InternetSetOptionW(
            null(),
            INTERNET_OPTION_SETTINGS_CHANGED,
            null::<c_void>(),
            0,
        );
        InternetSetOptionW(null(), INTERNET_OPTION_REFRESH, null::<c_void>(), 0);
    }
    Ok(())
}

pub fn manual_proxy() -> bool {
    hkcu()
        .open_subkey(INTERNET)
        .ok()
        .and_then(|key| key.get_value::<u32, _>("ProxyEnable").ok())
        == Some(1)
}

#[derive(Serialize, Deserialize)]
struct ClaudeReceipt {
    proxy: String,
    bypass: String,
    original_proxy: Option<Value>,
    original_bypass: Option<Value>,
}

fn claude_path(paths: &Paths) -> PathBuf {
    paths.home.join(".claude").join("settings.json")
}

fn claude_doc(paths: &Paths) -> Result<Map<String, Value>> {
    Ok(config::load::<Map<String, Value>>(&claude_path(paths))?.unwrap_or_default())
}

fn claude_environment(doc: &mut Map<String, Value>) -> Result<&mut Map<String, Value>> {
    doc.entry("env")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .context("Поле env в настройках Claude Code не является объектом.")
}

fn write_claude(paths: &Paths, doc: &Map<String, Value>) -> Result<()> {
    let path = claude_path(paths);
    if path.exists() {
        let backup = path.with_extension("json.bak");
        config::atomic_write(&backup, &fs::read(&path)?)?;
    }
    config::save(&path, doc)
}

fn restore_claude(paths: &Paths, receipt: &ClaudeReceipt) -> Result<()> {
    let mut doc = claude_doc(paths)?;
    let Some(env) = doc.get_mut("env").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let mut changed = false;
    for (name, written, former) in [
        ("HTTPS_PROXY", &receipt.proxy, &receipt.original_proxy),
        ("NO_PROXY", &receipt.bypass, &receipt.original_bypass),
    ] {
        if env.get(name).and_then(Value::as_str) != Some(written.as_str()) {
            continue;
        }
        if let Some(former) = former {
            env.insert(name.into(), former.clone());
        } else {
            env.remove(name);
        }
        changed = true;
    }
    if env.is_empty() {
        doc.remove("env");
    }
    if changed {
        write_claude(paths, &doc)?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    pac: Option<String>,
    claude: Option<ClaudeReceipt>,
    cli_proxy: Option<String>,
}

fn receipt_path(paths: &Paths) -> PathBuf {
    paths.data.join("rust-routing.json")
}

pub fn recover(paths: &Paths) -> Result<()> {
    let Some(receipt) = config::load::<Receipt>(&receipt_path(paths))? else {
        return Ok(());
    };
    let pac = if let Some(url) = &receipt.pac {
        pac_value().and_then(|current| {
            if current.as_deref() == Some(url) {
                apply_pac(None)?;
            }
            Ok(())
        })
    } else {
        Ok(())
    };
    let claude = receipt
        .claude
        .as_ref()
        .map(|value| restore_claude(paths, value))
        .unwrap_or(Ok(()));
    let state = paths.data.join("cli-proxy");
    let cli = if receipt.cli_proxy.is_some() && fs::read_to_string(&state).ok() == receipt.cli_proxy
    {
        config::remove(&state)
    } else {
        Ok(())
    };
    pac.and(claude).and(cli)?;
    config::remove(&receipt_path(paths))
}

pub struct Routing {
    paths: Paths,
    pub foreign_pac: bool,
    receipt: Receipt,
}

impl Routing {
    pub fn enable(paths: &Paths, cfg: &ProxyConfig) -> Result<Self> {
        recover(paths)?;
        let base = cfg.pac_url();
        let current = pac_value()?;
        let foreign_pac = current
            .as_deref()
            .is_some_and(|value| !value.is_empty() && !own_pac(value, &base));
        let pac = (!foreign_pac).then(|| format!("{base}?v={}", uuid::Uuid::new_v4().simple()));
        let mut claude_after = None;
        let claude = if cfg.claude_code {
            let mut doc = claude_doc(paths)?;
            let env = claude_environment(&mut doc)?;
            let proxy = cfg.url();
            let bypass = format!("localhost,127.0.0.1,::1,.ru,.xn--p1ai,{}", cfg.host.trim());
            let receipt = ClaudeReceipt {
                original_proxy: env.insert("HTTPS_PROXY".into(), Value::String(proxy.clone())),
                original_bypass: env.insert("NO_PROXY".into(), Value::String(bypass.clone())),
                proxy,
                bypass,
            };
            claude_after = Some(doc);
            Some(receipt)
        } else {
            None
        };
        let cli_proxy = (cfg.codex_cli || cfg.gemini_cli).then(|| cfg.url());
        let receipt = Receipt {
            pac,
            claude,
            cli_proxy,
        };
        config::save(&receipt_path(paths), &receipt)?;
        let routing = Self {
            paths: paths.clone(),
            foreign_pac,
            receipt,
        };
        update_wrappers(paths, cfg)?;
        if let Some(doc) = claude_after {
            write_claude(paths, &doc)?;
        }
        if let Some(pac) = &routing.receipt.pac {
            apply_pac(Some(pac))?;
        }
        if let Some(proxy) = &routing.receipt.cli_proxy {
            config::atomic_write(&paths.data.join("cli-proxy"), proxy.as_bytes())?;
        }
        Ok(routing)
    }

    pub fn pac_applied(&self) -> bool {
        self.receipt.pac.is_some() && pac_value().ok().flatten() == self.receipt.pac
    }
}

impl Drop for Routing {
    fn drop(&mut self) {
        if let Err(error) = recover(&self.paths) {
            self.paths
                .log(format!("Восстановление маршрутизации: {error:#}"));
        }
    }
}

pub fn claude_applied(paths: &Paths, cfg: &ProxyConfig) -> bool {
    claude_doc(paths)
        .ok()
        .and_then(|doc| {
            doc.get("env")?
                .get("HTTPS_PROXY")?
                .as_str()
                .map(str::to_owned)
        })
        .as_deref()
        == Some(&cfg.url())
}

fn expanded_path(value: &str) -> PathBuf {
    let wide_value = wide(value.trim().trim_matches('"'));
    let needed = unsafe { ExpandEnvironmentStringsW(wide_value.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return value.into();
    }
    let mut output = vec![0; needed as usize];
    let actual =
        unsafe { ExpandEnvironmentStringsW(wide_value.as_ptr(), output.as_mut_ptr(), needed) };
    if actual == 0 || actual > needed {
        return value.into();
    }
    PathBuf::from(OsString::from_wide(&output[..actual as usize - 1]))
}

fn same_path(left: &str, right: &Path) -> bool {
    expanded_path(left)
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(right.to_string_lossy().trim_end_matches(['\\', '/']))
}

fn update_wrappers(paths: &Paths, cfg: &ProxyConfig) -> Result<()> {
    let bin = paths.data.join("bin");
    for (tool, enabled) in TOOLS.into_iter().zip([cfg.codex_cli, cfg.gemini_cli]) {
        let cmd = bin.join(format!("{tool}.cmd"));
        let sh = bin.join(tool);
        if enabled {
            let batch = include_str!("../templates/terminal.cmd")
                .replace("@TOOL@", tool)
                .replace('\n', "\r\n");
            let shell = include_str!("../templates/terminal.sh").replace("@TOOL@", tool);
            config::atomic_write(&cmd, batch.as_bytes())?;
            config::atomic_write(&sh, shell.as_bytes())?;
        } else {
            config::remove(&cmd)?;
            config::remove(&sh)?;
        }
    }

    let (key, _) = hkcu().create_subkey("Environment")?;
    let old: String = key.get_value("Path").unwrap_or_default();
    let mut entries: Vec<_> = old
        .split(';')
        .filter(|entry| !entry.trim().is_empty() && !same_path(entry, &bin))
        .map(str::to_owned)
        .collect();
    if cfg.codex_cli || cfg.gemini_cli {
        let value = bin
            .to_str()
            .context("Путь к обёрткам терминала недоступен.")?;
        ensure!(
            !value.contains(';'),
            "Путь к обёрткам терминала содержит точку с запятой."
        );
        entries.insert(0, value.to_owned());
    }
    let next = entries.join(";");
    if next == old {
        return Ok(());
    }
    if next.is_empty() {
        delete_value(&key, "Path")?;
    } else if key
        .get_raw_value("Path")
        .map_or(true, |v| v.vtype == REG_EXPAND_SZ)
    {
        let bytes = wide(&next).into_iter().flat_map(u16::to_le_bytes).collect();
        key.set_raw_value(
            "Path",
            &winreg::RegValue {
                bytes,
                vtype: REG_EXPAND_SZ,
            },
        )?;
    } else {
        key.set_value("Path", &next)?;
    }
    std::thread::spawn(|| {
        let value = wide("Environment");
        let mut result = 0;
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                value.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                &mut result,
            )
        };
    });
    Ok(())
}

pub fn cli_applied(paths: &Paths, cfg: &ProxyConfig) -> bool {
    let bin = paths.data.join("bin");
    let path: String = hkcu()
        .open_subkey("Environment")
        .and_then(|key| key.get_value("Path"))
        .unwrap_or_default();
    path.split(';')
        .find(|entry| !entry.trim().is_empty())
        .is_some_and(|entry| same_path(entry, &bin))
        && TOOLS
            .into_iter()
            .zip([cfg.codex_cli, cfg.gemini_cli])
            .filter(|(_, enabled)| *enabled)
            .all(|(tool, _)| bin.join(format!("{tool}.cmd")).is_file() && bin.join(tool).is_file())
        && fs::read_to_string(paths.data.join("cli-proxy"))
            .ok()
            .as_deref()
            == Some(&cfg.url())
}
