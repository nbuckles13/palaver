//! The console window Windows opens for a program started without one.
//!
//! A program that can print is given a console by Windows when it is started from
//! somewhere that has none: by a double click, or by `start` in a batch file. For a
//! program that then opens a window of its own, that console is an empty black window
//! beside it. [`let_go_if_alone`] closes it, and leaves alone a console the program
//! shares with whoever started it (a command prompt), where what it prints is read.
//!
//! This is the one crate that talks to the Windows console, and so the one crate that
//! may use `unsafe` for it. On any other system it holds no unsafe code and does
//! nothing.
#![cfg_attr(
    windows,
    expect(
        unsafe_code,
        reason = "this crate is the wrapper over the Windows console, a C library"
    )
)]

/// Let go of this program's console if no other program is attached to it: if Windows
/// opened it for this program alone. Returns whether it was let go. What is printed
/// afterwards goes nowhere.
#[cfg(windows)]
#[must_use]
pub fn let_go_if_alone() -> bool {
    use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    let mut attached = [0u32; 2];
    // SAFETY: the list is a live array of the length the call is told; the call
    // writes at most that many ids into it and returns how many are attached.
    let count = unsafe { GetConsoleProcessList(&mut attached) };
    if count != 1 {
        // None (no console), or shared with whoever started this program.
        return false;
    }
    // SAFETY: takes no arguments; detaches this process from its console.
    unsafe { FreeConsole() }.is_ok()
}

/// Let go of this program's console if no other program is attached to it. Only
/// Windows opens one unasked: here there is nothing to let go.
#[cfg(not(windows))]
#[must_use]
pub const fn let_go_if_alone() -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_console_shared_with_whoever_started_the_tests_is_kept() {
        // Tests are run by a runner that is attached to the same console, if any.
        assert!(!super::let_go_if_alone());
    }
}
