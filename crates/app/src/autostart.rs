//! Windows task that starts the app at logon with administrator rights and without a prompt.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use crate::system;

const TASK: &str = "TempMonitor";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The task may only point to a file that needs administrator rights to be replaced. Otherwise
/// any program could put its own code there and have it started with full rights.
pub fn is_installed() -> bool {
    let folder = system::program_files().map(|folder| folder.join("TempMonitor"));
    let own = env::current_exe().ok().and_then(|path| path.parent().map(Path::to_owned));
    folder.is_some() && folder == own
}

pub fn is_enabled() -> bool {
    schtasks(&["/Query", "/TN", TASK]).is_ok()
}

/// Starts the app through the task, which needs no prompt.
pub fn run() -> bool {
    schtasks(&["/Run", "/TN", TASK]).is_ok()
}

pub fn disable() -> io::Result<()> {
    schtasks(&["/Delete", "/TN", TASK, "/F"])
}

pub fn enable() -> io::Result<()> {
    if !is_installed() {
        return Err(io::Error::other("only the installed program can start with Windows"));
    }
    let program = env::current_exe()?;
    let user = format!("{}\\{}", variable("USERDOMAIN")?, variable("USERNAME")?);
    // Next to the program and not in the temporary folder: there, another program could
    // exchange the file before the task scheduler reads it.
    let file = program.with_file_name("autostart.xml");
    let text = task(&program, &user);
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    fs::write(&file, [&[0xFF, 0xFE], bytes.as_slice()].concat())?;
    let result = schtasks(&["/Create", "/TN", TASK, "/XML", &file.to_string_lossy(), "/F"]);
    let _ = fs::remove_file(file);
    result
}

fn variable(name: &str) -> io::Result<String> {
    env::var(name).map_err(io::Error::other)
}

fn schtasks(arguments: &[&str]) -> io::Result<()> {
    let folder = env::var_os("SystemRoot").map(PathBuf::from).unwrap_or("C:\\Windows".into());
    let output = Command::new(folder.join("System32\\schtasks.exe"))
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_owned()))
    }
}

/// Without `PT0S` Windows ends the program after three days. `Parallel` lets a second start
/// reach the running instance, which then shows its window. Priority 5 is normal, the default
/// for tasks is below normal.
fn task(program: &Path, user: &str) -> String {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let (program, user) = (escape(&program.to_string_lossy()), escape(user));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts Temp Monitor at sign-in with the rights that the sensors need.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{program}</Command>
    </Exec>
  </Actions>
</Task>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_contains_program_and_user() {
        let text = task(Path::new("C:\\Program Files\\A & B\\app.exe"), "PC\\Name");
        assert!(text.contains("<Command>C:\\Program Files\\A &amp; B\\app.exe</Command>"));
        assert_eq!(text.matches("<UserId>PC\\Name</UserId>").count(), 2);
    }
}
