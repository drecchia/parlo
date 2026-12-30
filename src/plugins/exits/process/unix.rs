//! A program and all it starts, as a process group. What makes a session of its
//! own leaves it, and a killed Parlo ends none of it.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Mutex, PoisonError};

pub struct Tree {
    /// The group, until its program is reaped: another may get the number then.
    group: Mutex<Option<libc::pid_t>>,
}

impl Tree {
    pub fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        let child = command.process_group(0).spawn()?;
        let group = Mutex::new(libc::pid_t::try_from(child.id()).ok());
        Ok((Self { group }, child))
    }

    pub fn end(&self) {
        let group = self.group.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(group) = *group {
            // SAFETY: a plain call.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }

    /// Waits for the program, then ends what it left behind.
    pub fn wait(&self, mut child: Child) -> io::Result<ExitStatus> {
        loop {
            // SAFETY: the zero value of a `siginfo_t` is one, and only the
            // system writes to it.
            let waited = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                // Left unreaped, so that its number stays its own.
                libc::waitid(
                    libc::P_PID,
                    child.id(),
                    &raw mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if waited == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        self.end();
        let mut group = self.group.lock().unwrap_or_else(PoisonError::into_inner);
        *group = None;
        child.wait()
    }
}
