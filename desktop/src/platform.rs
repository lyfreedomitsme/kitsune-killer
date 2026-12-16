use std::{
    ffi::{OsStr, OsString},
    io, mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
};

use anyhow::{Context, Result, ensure};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    NetworkManagement::{
        IpHelper::{
            FreeMibTable, GetIfTable2, GetTcpTable, MIB_IF_TABLE2, MIB_TCP_STATE_ESTAB,
            MIB_TCPTABLE,
        },
        Ndis::IfOperStatusUp,
    },
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, CreateEventW, CreateMutexW, GetExitCodeProcess, OpenEventW,
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, SetEvent, WaitForSingleObject,
        },
    },
    UI::{
        Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_HIDE},
    },
};

const SYNCHRONIZE: u32 = 0x0010_0000;

pub fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn nul_trim(value: &[u16]) -> &[u16] {
    &value[..value.iter().position(|&n| n == 0).unwrap_or(value.len())]
}

pub fn system_exe(relative: &str) -> Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        length > 0 && length < buffer.len(),
        "Папка Windows System32 недоступна."
    );
    let path = PathBuf::from(OsString::from_wide(&buffer[..length])).join(relative);
    ensure!(
        path.is_file(),
        "Компонент Windows {} не установлен.",
        relative
    );
    Ok(path)
}

pub fn quiet_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub struct Handle(isize);
impl Handle {
    fn new(raw: HANDLE) -> io::Result<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw as isize))
    }
    fn raw(&self) -> HANDLE {
        self.0 as HANDLE
    }

    pub fn ended(&self) -> bool {
        self.wait(0)
    }

    pub fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.raw(), ms) == WAIT_OBJECT_0 }
    }

    pub fn exit_code(&self) -> u32 {
        let mut code = 0;
        unsafe { GetExitCodeProcess(self.raw(), &mut code) };
        code
    }

    pub fn legacy_mutex() -> Result<Self> {
        let name = wide("ProxyTunnel-single-instance");
        let raw = unsafe { CreateMutexW(null(), 1, name.as_ptr()) };
        let existing = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
        let handle = Self::new(raw)?;
        ensure!(
            !existing,
            "Старая версия уже запущена. Выйдите из неё через значок у часов."
        );
        Ok(handle)
    }

    pub fn stop_event(name: &str, create: bool) -> Result<Self> {
        let name = wide(name);
        let raw = if create {
            unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) }
        } else {
            unsafe { OpenEventW(SYNCHRONIZE, 0, name.as_ptr()) }
        };
        Ok(Self::new(raw)?)
    }

    pub fn signal(&self) {
        unsafe { SetEvent(self.raw()) };
    }

    pub fn checked_process(pid: u32, expected: &Path) -> Result<Self> {
        let handle = Self::new(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        })?;
        let mut buffer = vec![0; 32768];
        let mut length = buffer.len() as u32;
        let found = unsafe {
            QueryFullProcessImageNameW(handle.raw(), 0, buffer.as_mut_ptr(), &mut length)
        };
        ensure!(found != 0, "Исполняемый файл процесса недоступен.");
        let actual = PathBuf::from(OsString::from_wide(&buffer[..length as usize]));
        let expected = expected.canonicalize()?;
        let actual = actual.canonicalize()?;
        ensure!(
            actual
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.to_string_lossy()),
            "Не удалось подтвердить исполняемый файл процесса."
        );
        Ok(handle)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.raw()) };
    }
}

pub fn application_error(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("Kitsune Killer").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn quote_argument(argument: &OsStr, command: &mut Vec<u16>) {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    command.push(QUOTE);
    let mut backslashes = 0;
    for c in argument.encode_wide() {
        if c == SLASH {
            backslashes += 1;
            continue;
        }
        let count = if c == QUOTE {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        command.extend(std::iter::repeat_n(SLASH, count));
        backslashes = 0;
        command.push(c);
    }
    command.extend(std::iter::repeat_n(SLASH, backslashes * 2));
    command.push(QUOTE);
}

pub fn elevated(exe: &Path, args: &[OsString]) -> Result<Handle> {
    let executable = wide(exe);
    let verb = wide("runas");
    let mut command = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        if index != 0 {
            command.push(b' ' as u16);
        }
        quote_argument(arg, &mut command);
    }
    command.push(0);
    // ShellExecuteEx can call a shell extension on the worker thread.
    let com = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: command.as_ptr(),
        nShow: SW_HIDE,
        ..unsafe { mem::zeroed() }
    };
    let result = if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Handle::new(info.hProcess)
    } else {
        Err(io::Error::last_os_error())
    };
    if com >= 0 {
        unsafe { CoUninitialize() };
    }
    match result {
        Err(error) if error.raw_os_error() == Some(1223) => {
            anyhow::bail!("Запуск отменён в окне Windows.")
        }
        result => result.context("Windows не удалось запустить помощник Kitsune."),
    }
}

pub fn kitsune_process_exists() -> Result<bool> {
    let snapshot = Handle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    let mut entry: PROCESSENTRY32W = unsafe { mem::zeroed() };
    entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(snapshot.raw(), &mut entry) };
    while more != 0 {
        if String::from_utf16_lossy(nul_trim(&entry.szExeFile)).eq_ignore_ascii_case("kitsune.exe")
        {
            return Ok(true);
        }
        more = unsafe { Process32NextW(snapshot.raw(), &mut entry) };
    }
    Ok(false)
}

pub fn kitsune_adapter_up() -> Result<bool> {
    let mut table: *mut MIB_IF_TABLE2 = null_mut();
    let result = unsafe { GetIfTable2(&mut table) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32).into());
    }
    ensure!(!table.is_null(), "Таблица сетевых адаптеров недоступна.");
    let ready = unsafe {
        // This API allocates NumEntries rows in a trailing array and owns the allocation.
        let rows = std::slice::from_raw_parts(
            (&raw const (*table).Table).cast(),
            (*table).NumEntries as usize,
        );
        let ready = rows.iter().any(
            |row: &windows_sys::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2| {
                row.OperStatus == IfOperStatusUp
                    && String::from_utf16_lossy(nul_trim(&row.Alias))
                        .eq_ignore_ascii_case("Kitsune")
            },
        );
        FreeMibTable(table.cast());
        ready
    };
    Ok(ready)
}

pub fn relay_connected() -> Result<bool> {
    let mut size = 0;
    unsafe { GetTcpTable(null_mut(), &mut size, 0) };
    for _ in 0..3 {
        // A u32 buffer supplies the alignment of the Win32 table and rows.
        let mut buffer = vec![0_u32; (size as usize).div_ceil(4).max(1)];
        let table = buffer.as_mut_ptr().cast::<MIB_TCPTABLE>();
        let result = unsafe { GetTcpTable(table, &mut size, 0) };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32).into());
        }
        let ready = unsafe {
            let rows = std::slice::from_raw_parts(
                (&raw const (*table).table).cast(),
                (*table).dwNumEntries as usize,
            );
            rows.iter().any(
                |row: &windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_LH| {
                    row.Anonymous.dwState == MIB_TCP_STATE_ESTAB as u32
                        && row.dwRemoteAddr.to_ne_bytes() == [127, 0, 0, 1]
                        && u16::from_be(row.dwRemotePort as u16) == 18443
                },
            )
        };
        return Ok(ready);
    }
    anyhow::bail!("Таблица TCP изменилась во время проверки.")
}
