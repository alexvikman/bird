//! The user's login shell: which `php` a new terminal finds, and putting
//! Bird's bin directory first on its PATH (`bird add-to-path`).
//!
//! Bird.app is not started from a shell, so its own PATH says nothing about
//! the one in a terminal.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::paths::{paths, user_home};
use crate::ui;

/// Startup files can be slow (version managers, plugins), or wait for input.
const TIMEOUT: Duration = Duration::from_secs(10);
const BEGIN: &str = "__bird_begin__";
const END: &str = "__bird_end__";

fn shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map_or_else(|| "/bin/sh".into(), PathBuf::from)
}

fn shell_name(shell: &Path) -> String {
    shell
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// What `php` is in a new terminal: a path (or an alias), empty if there is
/// none.
pub fn which_php() -> Result<String> {
    which_php_in(&shell(), &user_home())
}

fn which_php_in(shell: &Path, home: &Path) -> Result<String> {
    let mut command = Command::new(shell);
    command
        .arg("-lic")
        .arg(format!("echo {BEGIN}; command -v php; echo {END}"))
        .env("HOME", home)
        // Not our own: run from a terminal, it may have Bird on it already.
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // An interactive shell takes over its terminal; leave it without one.
    crate::sys::start_in_new_session(&mut command);
    let name = shell_name(shell);
    let mut child = command
        .spawn()
        .with_context(|| format!("could not start {name}"))?;
    let out = child.stdout.take().context("no output")?;
    let (tx, rx) = mpsc::channel();
    // Up to the marker, not to the end: something a startup file left in the
    // background can hold the pipe open.
    std::thread::spawn(move || {
        let lines = BufReader::new(out).lines().map_while(|l| l.ok());
        let _ = tx.send(answer(lines));
    });
    let found = rx.recv_timeout(TIMEOUT);
    let _ = child.kill();
    let _ = child.wait();
    match found {
        Ok(Some(php)) => Ok(php),
        Ok(None) => bail!("{name} exited without an answer"),
        Err(_) => bail!("{name} did not answer in {} seconds", TIMEOUT.as_secs()),
    }
}

/// The line between the markers; startup files may print things around them.
fn answer(lines: impl Iterator<Item = String>) -> Option<String> {
    let mut lines = lines.skip_while(|l| !l.ends_with(BEGIN)).skip(1);
    let first = lines.next()?;
    Some(if first == END { String::new() } else { first })
}

/// The startup file that sets PATH for `shell`, and the line that puts `bin`
/// first in it.
fn startup_line(shell: &str, home: &Path, bin: &Path) -> Result<(PathBuf, String)> {
    let dir = match bin.strip_prefix(home) {
        Ok(rest) => format!("$HOME/{}", rest.display()),
        Err(_) => bin.display().to_string(),
    };
    if dir
        .trim_start_matches("$HOME")
        .contains(['"', '$', '`', '\\', '\n'])
    {
        bail!("{} can't be written in a startup file", bin.display());
    }
    let posix = format!("export PATH=\"{dir}:$PATH\"");
    match shell {
        "zsh" => {
            let dir = std::env::var_os("ZDOTDIR").map_or_else(|| home.into(), PathBuf::from);
            Ok((dir.join(".zshrc"), posix))
        }
        "bash" if cfg!(target_os = "linux") => Ok((home.join(".bashrc"), posix)),
        // A login shell reads only the first of these: creating another
        // before it would hide it.
        "bash" => {
            let files = [".bash_profile", ".bash_login", ".profile"].map(|f| home.join(f));
            let file = files.iter().find(|f| f.exists()).unwrap_or(&files[0]);
            Ok((file.clone(), posix))
        }
        "fish" => Ok((
            home.join(".config/fish/conf.d/bird.fish"),
            format!("set -gx PATH \"{dir}\" $PATH"),
        )),
        _ => bail!(
            "Bird does not know the startup file of {shell}; put {} first in PATH there",
            bin.display()
        ),
    }
}

/// What to do when `php` is not Bird's.
pub fn advice() -> String {
    match startup_line(&shell_name(&shell()), &user_home(), &paths().bin()) {
        Ok((file, _)) => format!(
            "`{} add-to-path` puts Bird first in PATH, with a line at the end of {}",
            paths().bird_binary().display(),
            file.display()
        ),
        Err(_) => format!("put {} first in PATH", paths().bin().display()),
    }
}

/// `bird add-to-path`
pub fn add_to_path() -> Result<()> {
    if crate::sys::is_root() {
        bail!("run `bird add-to-path` as your normal user");
    }
    let shell = shell();
    let file = add_to_path_in(&shell, &user_home(), &paths().bin())?;
    match file {
        Some(file) => ui::ok(format!("added Bird to PATH in {}", file.display())),
        None => ui::ok("Bird is already first in PATH"),
    }
    println!("Open a new terminal to use it; those already open keep their PATH.");
    Ok(())
}

/// The file that was changed, or `None` if nothing had to be.
fn add_to_path_in(shell: &Path, home: &Path, bin: &Path) -> Result<Option<PathBuf>> {
    let php = bin.join("php");
    let is_birds = |found: &str| Path::new(found) == php;
    if is_birds(&which_php_in(shell, home)?) {
        return Ok(None);
    }
    let (file, line) = startup_line(&shell_name(shell), home, bin)?;
    let before = match std::fs::read(&file) {
        Ok(before) => before,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", file.display())),
    };
    let before = String::from_utf8_lossy(&before);
    // At the end, after whatever else puts itself first; once is enough.
    if before.trim_end().lines().next_back() != Some(&line) {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let gap = match before.as_ref() {
            "" => "",
            b if b.ends_with('\n') => "\n",
            _ => "\n\n",
        };
        // Appended in place: the file may be a link into someone's dotfiles.
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .and_then(|mut f| f.write_all(format!("{gap}# Bird\n{line}\n").as_bytes()))
            .with_context(|| format!("could not write {}", file.display()))?;
    }
    let found = which_php_in(shell, home)?;
    if !is_birds(&found) {
        bail!(
            "{} has the line, but `php` in a new terminal is still {}",
            file.display(),
            if found.is_empty() { "missing" } else { &found }
        );
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_answer_among_other_output() {
        let answer = |s: &str| answer(s.lines().map(String::from));
        assert_eq!(
            answer("hello\n__bird_begin__\n/x/php\n__bird_end__\nbye").as_deref(),
            Some("/x/php")
        );
        // Without a line break before it, as after a prompt or an escape code.
        assert_eq!(
            answer("\x1b[0m__bird_begin__\n/x/php").as_deref(),
            Some("/x/php")
        );
        assert_eq!(answer("__bird_begin__\n__bird_end__").as_deref(), Some(""));
        assert_eq!(answer("command not found"), None);
    }

    #[test]
    fn knows_the_startup_files() {
        let home = Path::new("/nowhere/me");
        let line = |shell| startup_line(shell, home, &home.join(".bird/bin"));
        assert_eq!(
            line("bash").unwrap().1,
            "export PATH=\"$HOME/.bird/bin:$PATH\""
        );
        assert_eq!(
            line("fish").unwrap(),
            (
                home.join(".config/fish/conf.d/bird.fish"),
                "set -gx PATH \"$HOME/.bird/bin\" $PATH".into()
            )
        );
        assert!(line("tcsh").is_err());
        assert!(startup_line("bash", home, Path::new("/x/$(id)/bin")).is_err());
    }

    /// With the real shell and a home directory of its own.
    #[test]
    fn puts_bird_first_once() {
        use std::os::unix::fs::PermissionsExt;
        let bash = Path::new("/bin/bash");
        if !bash.exists() {
            return;
        }
        let home = std::env::temp_dir().join(format!("bird-shell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for dir in ["other", "bird"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
            let php = home.join(dir).join("php");
            std::fs::write(&php, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&php, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // A login shell reads .profile on both systems; on Linux it passes on
        // to .bashrc, as in Debian and Ubuntu.
        let file = if cfg!(target_os = "linux") {
            std::fs::write(home.join(".profile"), ". \"$HOME/.bashrc\"\n").unwrap();
            home.join(".bashrc")
        } else {
            home.join(".profile")
        };
        let before = "echo welcome\nexport PATH=\"$HOME/other:$PATH\"";
        std::fs::write(&file, before).unwrap();

        let php = |dir: &str| home.join(dir).join("php").display().to_string();
        assert_eq!(which_php_in(bash, &home).unwrap(), php("other"));
        let bin = home.join("bird");
        assert_eq!(
            add_to_path_in(bash, &home, &bin).unwrap(),
            Some(file.clone())
        );
        assert_eq!(which_php_in(bash, &home).unwrap(), php("bird"));
        let after = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            after,
            format!("{before}\n\n# Bird\nexport PATH=\"$HOME/bird:$PATH\"\n")
        );
        assert_eq!(add_to_path_in(bash, &home, &bin).unwrap(), None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
