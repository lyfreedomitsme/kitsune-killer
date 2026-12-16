use std::{
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{ChildStdin, Command as Process, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
};

use cpui::Waker;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vpn {
    pub active: bool,
    pub ready: bool,
    pub busy: bool,
    pub complete: bool,
    pub title: String,
    pub detail: String,
    pub warning: String,
    pub files: [String; 3],
}

#[derive(Clone, Deserialize)]
pub struct Proxy {
    pub configured: bool,
    pub active: bool,
    pub ready: bool,
    pub busy: bool,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Deserialize)]
pub struct State {
    pub vpn: Vpn,
    pub proxy: Proxy,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    State {
        state: State,
    },
    Journal {
        entries: Vec<String>,
    },
    Error {
        message: String,
    },
    Show,
    Closing,
    #[serde(skip)]
    Exited,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command<'a> {
    VpnToggle,
    SelectFile { slot: usize, path: &'a Path },
    ProxyToggle,
    ProxySettings,
    ProxyStatus,
    Journal,
    Quit,
}

pub struct Engine {
    pid: u32,
    input: ChildStdin,
    pub events: Receiver<Event>,
}

impl Engine {
    pub fn spawn(waker: Waker) -> io::Result<Self> {
        let path = std::env::current_exe()?.with_file_name("KitsuneKiller.Engine.exe");
        let mut child = Process::new(path)
            .arg("--desktop")
            .arg(std::process::id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pid = child.id();
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let (sender, events) = mpsc::channel();

        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let event = serde_json::from_str(&line).unwrap_or_else(|_| Event::Error {
                    message: "Служба подключений прислала некорректный ответ.".into(),
                });
                if sender.send(event).is_err() {
                    break;
                }
                waker.wake();
            }
            let _ = sender.send(Event::Exited);
            waker.wake();
            let _ = child.wait();
        });
        Ok(Self { pid, input, events })
    }

    pub fn send(&mut self, command: Command<'_>) -> io::Result<()> {
        if matches!(
            command,
            Command::ProxySettings | Command::ProxyToggle | Command::ProxyStatus
        ) {
            allow_foreground(self.pid);
        }
        let mut line = serde_json::to_vec(&command)?;
        line.push(b'\n');
        self.input.write_all(&line)
    }
}

#[cfg(windows)]
fn allow_foreground(pid: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }
    // A settings command opens a dialog in the companion process.
    unsafe { AllowSetForegroundWindow(pid) };
}

#[cfg(not(windows))]
fn allow_foreground(_: u32) {}
