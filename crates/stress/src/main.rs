//! Puts load on the hardware for the app. Does nothing without valid arguments.

use std::io::{stdin, stdout};

use temp_monitor_stress::{Limits, Outcome, Plan, run};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

fn main() {
    let plan = Plan::parse(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("{error}\n{}", Plan::USAGE);
        std::process::exit(Outcome::Failed.exit_code());
    });
    // The process can be elevated. A DLL next to the program or in the current folder must not
    // take the place of one from Windows, not even when a driver asks for it.
    if let Err(error) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } {
        eprintln!("{error}");
        std::process::exit(Outcome::Failed.exit_code());
    }
    let outcome = run(&plan, &Limits::default(), stdin(), stdout());
    // Without waiting for the thread that still reads the input.
    std::process::exit(outcome.exit_code());
}
