//! Windows functions of the app: rights, single instance, folders.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::Globalization::GetLocaleInfoEx;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, OpenEventW, OpenMutexW,
    OpenProcessToken, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, HSTRING, PCWSTR, w};

const INSTANCE: PCWSTR = w!("Local\\TempMonitor.Instance");
const SHOW: PCWSTR = w!("Local\\TempMonitor.Show");
const QUIT: PCWSTR = w!("Local\\TempMonitor.Quit");

pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast::<c_void>()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        result.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Starts this program again with administrator rights. `false` if the user declines.
pub fn restart_elevated() -> bool {
    let Ok(program) = std::env::current_exe() else { return false };
    open(w!("runas"), &HSTRING::from(program.as_path()))
}

pub fn open_folder(folder: &Path) -> bool {
    std::fs::create_dir_all(folder).is_ok() && open(w!("open"), &HSTRING::from(folder))
}

fn open(operation: PCWSTR, target: &HSTRING) -> bool {
    let result = unsafe {
        ShellExecuteW(None, operation, target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    // Values up to 32 are error codes.
    result.0 as usize > 32
}

/// `false` if the app is already running. Then its window is brought to the front.
pub fn become_only_instance() -> bool {
    unsafe {
        // The handle stays open until the process ends.
        let mutex = CreateMutexW(None, false, INSTANCE);
        let exists = mutex.is_err() || GetLastError() == ERROR_ALREADY_EXISTS;
        if exists {
            signal(SHOW);
        }
        !exists
    }
}

/// Ends the running app and waits until it is gone, so that its files can be replaced.
pub fn quit_running_instance() {
    let is_running = || unsafe {
        let mutex = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE);
        mutex.is_ok_and(|mutex| CloseHandle(mutex).is_ok())
    };
    signal(QUIT);
    let start = Instant::now();
    while is_running() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn signal(name: PCWSTR) {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, name) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// Another start of the program wants something from the running one.
pub struct Request(Option<HANDLE>);

impl Request {
    pub fn show() -> Self {
        Self::new(SHOW)
    }

    pub fn quit() -> Self {
        Self::new(QUIT)
    }

    fn new(name: PCWSTR) -> Self {
        Self(unsafe { CreateEventW(None, false, false, name) }.ok())
    }

    /// Waits up to `milliseconds`. `true` if the request came.
    pub fn wait(&self, milliseconds: u32) -> bool {
        match self.0 {
            Some(event) => unsafe { WaitForSingleObject(event, milliseconds).0 == 0 },
            None => {
                std::thread::sleep(Duration::from_millis(milliseconds.into()));
                false
            }
        }
    }
}

/// One of the regional settings, such as the decimal sign.
pub fn locale_text(kind: u32) -> Option<String> {
    let mut text = [0u16; 16];
    // No name: the settings of the user, with changes made by hand.
    let length = unsafe { GetLocaleInfoEx(None, kind, Some(&mut text)) };
    // The length includes the final zero.
    let length = usize::try_from(length).ok()?.checked_sub(1)?;
    (length > 0).then(|| String::from_utf16_lossy(&text[..length]))
}

pub fn program_files() -> Option<PathBuf> {
    known_folder(&FOLDERID_ProgramFiles)
}

/// Folder of the CSV files.
pub fn log_folder() -> PathBuf {
    known_folder(&FOLDERID_Documents).unwrap_or_else(std::env::temp_dir).join("Temp Monitor")
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string();
        CoTaskMemFree(Some(text.0 as *const c_void));
        path.ok().map(PathBuf::from)
    }
}
