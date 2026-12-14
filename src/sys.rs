//! The plain system calls Rust's standard library has no safe API for,
//! wrapped once so the rest of Bird has no `unsafe`. (The launchd socket
//! handover and the Linux capability drop stay in daemon.rs, next to their
//! only use, and mkdtemp in install.rs.)

/// Whether Bird runs as root (effective user id 0).
pub fn is_root() -> bool {
    // SAFETY: geteuid takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() == 0 }
}

/// The effective user id: who owns the files this process creates.
pub fn euid() -> u32 {
    // SAFETY: geteuid takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

/// The real user id.
pub fn uid() -> u32 {
    // SAFETY: getuid takes no arguments, cannot fail and touches no memory.
    unsafe { libc::getuid() }
}

/// Starts `command` in a session of its own, so without a terminal to take
/// over or read from.
pub fn start_in_new_session(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// Sends `signal` to the process `pid`, which need not be our child (std's
/// `Child::kill` only reaches our own children, and only with SIGKILL).
pub fn signal(pid: u32, signal: i32) -> std::io::Result<()> {
    // kill(0, …) signals our whole process group and kill(-1, …) every
    // process we may signal: never what a pid from a pid file should do.
    let pid = libc::pid_t::try_from(pid)
        .ok()
        .filter(|&pid| pid > 0)
        .ok_or_else(|| std::io::Error::other(format!("not a process id: {pid}")))?;
    // SAFETY: kill takes two integers and touches no memory.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Points stdout and stderr at `path` (appending; created if missing), for a
/// daemon whose service manager must not open the log itself: systemd opens
/// `StandardOutput=append:` files as root, and Bird's log is in the user's
/// ~/.bird. Opened here, a link planted there reaches only what the user
/// could write anyway.
pub fn redirect_output(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        // SAFETY: dup2 takes two file descriptors and touches no memory;
        // `file` stays open for the call and 1 and 2 are valid targets.
        if unsafe { libc::dup2(file.as_raw_fd(), fd) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Whether the next program this process turns into (exec) gets `fd` too.
pub fn keep_on_exec(fd: std::os::fd::BorrowedFd, keep: bool) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let flags = if keep { 0 } else { libc::FD_CLOEXEC };
    // SAFETY: F_SETFD takes an integer and touches no memory; fd is open.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Takes over a listening socket that the program before this one kept open
/// for it (see `keep_on_exec`). Anything else is refused.
pub fn inherited_listener(fd: std::os::fd::RawFd) -> std::io::Result<std::net::TcpListener> {
    use std::os::fd::{AsFd, FromRawFd};
    if fd <= libc::STDERR_FILENO {
        return Err(std::io::Error::other(format!("{fd} is not a listener")));
    }
    // macOS can't say whether a socket listens, but asking it to again
    // changes nothing for one that does, and fails for anything else.
    // SAFETY: listen takes two integers and touches no memory; a number that
    // is no open socket gives an error.
    if unsafe { libc::listen(fd, libc::SOMAXCONN) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd is an open listening socket. This runs once, at start, for
    // numbers the previous program gave: nothing else here owns them.
    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    keep_on_exec(listener.as_fd(), false)?;
    Ok(listener)
}

/// Raises the soft limit on open files to the hard limit (at most 10240,
/// the most macOS accepts even when the hard limit is "unlimited").
pub fn raise_open_files_limit() -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit only writes into `limit`, which we own.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let wanted = limit.rlim_max.min(10240);
    if wanted <= limit.rlim_cur {
        return Ok(());
    }
    limit.rlim_cur = wanted;
    // SAFETY: setrlimit only reads `limit`, which outlives the call.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Drops every capability (ambient, effective, permitted, inheritable) of
/// the calling thread. Capabilities are per thread, so this only covers the
/// thread that runs it; it is also safe to run between fork and exec (it only
/// makes system calls), which is how php-fpm gets started without them.
#[cfg(target_os = "linux")]
pub fn drop_capabilities() -> std::io::Result<()> {
    // SAFETY: prctl with PR_CAP_AMBIENT_CLEAR_ALL takes only integers and
    // touches no memory. Its result is ignored: kernels before 4.3 have no
    // ambient capabilities to clear.
    unsafe {
        libc::prctl(
            libc::PR_CAP_AMBIENT,
            libc::PR_CAP_AMBIENT_CLEAR_ALL,
            0,
            0,
            0,
        );
    }
    // capset with an empty set: drop effective/permitted capabilities too.
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    struct Data {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;
    let mut header = Header {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let empty = || Data {
        effective: 0,
        permitted: 0,
        inheritable: 0,
    };
    let data = [empty(), empty()];
    // SAFETY: header and data are #[repr(C)] in the kernel's layout for
    // version 3 (a header and two data structs), and both outlive the call.
    if unsafe { libc::syscall(libc::SYS_capset, &mut header, data.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_over_listeners_only() {
        use std::os::fd::{AsRawFd, IntoRawFd};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let taken = inherited_listener(listener.into_raw_fd()).unwrap();
        assert_eq!(taken.local_addr().unwrap(), addr);

        let connected = std::net::TcpStream::connect(addr).unwrap();
        assert!(inherited_listener(connected.as_raw_fd()).is_err());
        let file = std::fs::File::open("/dev/null").unwrap();
        assert!(inherited_listener(file.as_raw_fd()).is_err());
        assert!(inherited_listener(-1).is_err());
    }

    #[test]
    fn refuses_process_groups() {
        assert!(signal(0, 0).is_err());
        assert!(signal(u32::MAX, 0).is_err(), "-1 as an i32");
        // Signal 0 only checks that the process exists: this one does.
        signal(std::process::id(), 0).unwrap();
    }
}
