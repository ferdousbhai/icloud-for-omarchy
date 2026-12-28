//! The browser for the sign-in window, one of the Chromium family the owner
//! has ([`FAMILY`]): started with a profile of its own and spoken to over the
//! DevTools protocol on a pair of pipes only this process holds
//! (`--remote-debugging-pipe`), never a port.
//!
//! - The window is a private (incognito) one, so the browser keeps the web
//!   session in memory and writes none of it into the profile. The profile
//!   is a mode-700 directory under `$XDG_RUNTIME_DIR` holding one setting
//!   (below), removed when the window ends; one a killed window left is
//!   removed by the next.
//! - The owner's flags file is not read (`chromium-flags.conf`,
//!   `chrome-flags.conf`, `brave-flags.conf`, `brave-origin-flags.conf`,
//!   `microsoft-edge-stable-flags.conf`: each launcher finds its own through
//!   `$XDG_CONFIG_HOME`, which is the private directory's here), nor the
//!   variables the launchers take flags from ([`LAUNCHER_FLAGS`]): they may
//!   name extensions to load and a debugging port. A debugging port given
//!   before our arguments is taken back by an empty one, and
//!   [`Browser::refuse_listening`] refuses a browser that listens anyway.
//! - Apple's sign-in form is a frame of another site (idmsa.apple.com in
//!   www.icloud.com), whose cookies a private window refuses: the profile's
//!   one setting allows cookies under the window's own sites.
//! - Closing the pipes ends the browser, so it does not outlive a killed
//!   window.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long one protocol call may take to answer.
const CALL: Duration = Duration::from_secs(15);
/// The private directories' name, followed by the window's process id.
const DIR_PREFIX: &str = "icloud-session-signin-";

/// The browsers the window can be, as the commands Omarchy installs them under (`omarchy install browser`), in
/// the order they are looked for: Chromium, Omarchy's own, then Chrome, Brave, Brave Origin and Edge. All are
/// Chromium with a launcher in front that puts the flags of its own file before ours.
pub const FAMILY: [&str; 5] = [
    "chromium",
    "google-chrome-stable",
    "brave",
    "brave-origin",
    "microsoft-edge-stable",
];

/// The variables those launchers take flags from besides their file (Chromium's, Chrome's, Edge's, and the
/// arrays Brave's builds its arguments in).
const LAUNCHER_FLAGS: [&str; 5] = [
    "CHROMIUM_USER_FLAGS",
    "CHROME_USER_FLAGS",
    "EDGE_USER_FLAGS",
    "FLAG_LIST",
    "CONF_LIST",
];

/// The browser to start: `named` (`$ICLOUD_SESSION_BROWSER`, a command or a path), or the first of [`FAMILY`] on
/// `$PATH`.
pub fn find(named: Option<&Path>) -> Result<PathBuf, String> {
    find_on(&std::env::var_os("PATH").unwrap_or_default(), named)
}

fn find_on(path: &OsStr, named: Option<&Path>) -> Result<PathBuf, String> {
    match named {
        Some(program) => find_program(path, program).ok_or_else(|| {
            format!(
                "{} (ICLOUD_SESSION_BROWSER) is not installed; the sign-in window needs a Chromium-family browser",
                program.display()
            )
        }),
        None => FAMILY
            .iter()
            .find_map(|name| find_program(path, Path::new(name)))
            .ok_or_else(|| {
                format!(
                    "the sign-in window needs a Chromium-family browser and found none of {}: install one (omarchy \
                     install browser chromium) or name one in ICLOUD_SESSION_BROWSER",
                    FAMILY.join(", ")
                )
            }),
    }
}

/// Where the window is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// On the desktop.
    Window,
    /// Nowhere: the browser draws to no display at all (ozone's headless
    /// platform; the browser itself is the ordinary one).
    Hidden,
}

/// What a browser is started with.
pub struct Launch<'a> {
    /// The browser named (`$ICLOUD_SESSION_BROWSER`); `None` is the first of [`FAMILY`] found ([`find`]).
    pub program: Option<&'a Path>,
    /// The directory the private one is made in (`$XDG_RUNTIME_DIR`).
    pub runtime: &'a Path,
    pub display: Display,
    /// The sites (`icloud.com`) under which frames of other sites keep their cookies.
    pub first_parties: &'a [String],
    pub user_agent: Option<&'a str>,
    /// The window class asked for (`--class`).
    pub class: &'a str,
    /// The window's size.
    pub size: (u32, u32),
    /// Pass the browser's own stderr on (`ICLOUD_SESSION_SIGNIN_TRACE`).
    pub verbose: bool,
}

/// What [`Browser::next`] found.
pub enum Next {
    Message(Value),
    /// Nothing within the wait.
    Idle,
    /// The browser has exited (its last window was closed, or it died).
    Gone,
}

pub struct Browser {
    child: Child,
    to: Option<ChildStdin>,
    from: Receiver<Value>,
    queue: VecDeque<Value>,
    next_id: u64,
    /// The private directory: the profile and the empty configuration.
    dir: PathBuf,
}

/// The program on `path` (`$PATH`), as the shell would find it.
fn find_program(path: &OsStr, program: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0));
    if program.components().count() > 1 {
        return is_exec(program).then(|| program.to_path_buf());
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|p| is_exec(p))
}

/// Removes the private directories of windows that no longer run.
fn sweep(runtime: &Path) {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(runtime) else {
        return;
    };
    // SAFETY: `geteuid` has no preconditions and never fails.
    let euid = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(DIR_PREFIX))
            .and_then(|rest| rest.split('-').next()?.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == std::process::id() || Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        let path = entry.path();
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_dir() && m.uid() == euid) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// A new directory only this user reads, with the profile's one setting in it.
fn private_dir(runtime: &Path, first_parties: &[String]) -> std::io::Result<PathBuf> {
    sweep(runtime);
    let mut made = None;
    for _ in 0..16 {
        let dir = runtime.join(format!(
            "{DIR_PREFIX}{}-{}",
            std::process::id(),
            icloud_session::uuid::Uuid::new_v4().simple()
        ));
        // Never an existing one: it would be somebody else's, or hold what is not ours.
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {
                made = Some(dir);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let dir = made.ok_or_else(|| std::io::Error::other("no free name for the sign-in window's profile"))?;
    let written = (|| {
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700).recursive(true);
        builder.create(dir.join("config"))?;
        builder.create(dir.join("profile/Default"))?;
        let exceptions: serde_json::Map<String, Value> = first_parties
            .iter()
            .map(|site| (format!("*,[*.]{site}"), json!({"setting": 1})))
            .collect();
        let preferences = json!({"profile": {"content_settings": {"exceptions": {"cookies": exceptions}}}});
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("profile/Default/Preferences"))?
            .write_all(preferences.to_string().as_bytes())
    })();
    match written {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

impl Browser {
    /// Starts the browser with one window on a blank page.
    pub fn launch(launch: &Launch) -> Result<Browser, String> {
        let program = find(launch.program)?;
        let dir = private_dir(launch.runtime, launch.first_parties).map_err(|e| {
            format!(
                "making the sign-in window's profile in {}: {e}",
                launch.runtime.display()
            )
        })?;
        let mut command = Command::new("/bin/sh");
        command
            // The protocol's pipes are the browser's descriptors 3 (it reads) and 4 (it writes).
            .args(["-c", r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#])
            .arg(&program)
            .arg(format!("--user-data-dir={}", dir.join("profile").display()))
            .args([
                "--remote-debugging-pipe",
                // No port, whatever a launcher added before these arguments.
                "--remote-debugging-port=",
                "--incognito",
                // Edge's name for the same; the others do not know it.
                "--inprivate",
                "--no-first-run",
                "--no-default-browser-check",
                // The profile lives minutes, in memory (the runtime directory): no components fetched into it.
                "--disable-component-update",
                // No keyring: nothing of this profile is worth one, and the owner's is not ours to open.
                "--password-store=basic",
            ])
            .arg(format!("--class={}", launch.class))
            .arg(format!("--window-size={},{}", launch.size.0, launch.size.1));
        if let Some(agent) = launch.user_agent {
            command.arg(format!("--user-agent={agent}"));
        }
        if launch.display == Display::Hidden {
            command.args(["--ozone-platform=headless", "--disable-gpu"]);
        }
        command
            .arg("--app=about:blank")
            .env("XDG_CONFIG_HOME", dir.join("config"));
        for name in LAUNCHER_FLAGS {
            command.env_remove(name);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if launch.verbose {
                Stdio::inherit()
            } else {
                Stdio::null()
            });
        let mut child = command.spawn().map_err(|e| {
            let _ = std::fs::remove_dir_all(&dir);
            format!("cannot start {}: {e}", program.display())
        })?;
        let to = child.stdin.take();
        let reader = child.stdout.take().expect("stdout is piped");
        let (tx, from) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut message = Vec::new();
            loop {
                message.clear();
                match reader.read_until(0, &mut message) {
                    Ok(n) if n > 0 => {}
                    _ => break,
                }
                if message.last() == Some(&0) {
                    message.pop();
                }
                let Ok(value) = serde_json::from_slice::<Value>(&message) else {
                    continue;
                };
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        Ok(Browser {
            child,
            to,
            from,
            queue: VecDeque::new(),
            next_id: 0,
            dir,
        })
    }

    /// The private directory (the profile is `profile` in it).
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Sends a command without waiting for its answer, which arrives as a
    /// message with the id returned. `None`: the browser is gone.
    pub fn send(&mut self, session: Option<&str>, method: &str, params: Value) -> Option<u64> {
        self.next_id += 1;
        let mut message = json!({"id": self.next_id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = Value::String(session.to_owned());
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        let to = self.to.as_mut()?;
        to.write_all(&bytes).and_then(|()| to.flush()).ok()?;
        Some(self.next_id)
    }

    /// Sends a command and waits for its result; what arrives meanwhile is
    /// kept for [`Browser::next`].
    pub fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value, String> {
        let gone = || format!("{method}: the browser is gone");
        let id = self.send(session, method, params).ok_or_else(gone)?;
        let end = Instant::now() + CALL;
        loop {
            let wait = end.saturating_duration_since(Instant::now());
            let message = match self.from.recv_timeout(wait) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => return Err(format!("{method}: no answer from the browser")),
                Err(RecvTimeoutError::Disconnected) => return Err(gone()),
            };
            if message["id"].as_u64() != Some(id) {
                self.queue.push_back(message);
                continue;
            }
            return match message.get("error") {
                Some(error) => Err(format!("{method}: {}", error["message"].as_str().unwrap_or("refused"))),
                None => Ok(message["result"].clone()),
            };
        }
    }

    /// The next message from the browser, waiting at most `wait` for one.
    pub fn next(&mut self, wait: Duration) -> Next {
        if let Some(message) = self.queue.pop_front() {
            return Next::Message(message);
        }
        match self.from.recv_timeout(wait) {
            Ok(message) => Next::Message(message),
            Err(RecvTimeoutError::Timeout) => Next::Idle,
            Err(RecvTimeoutError::Disconnected) => Next::Gone,
        }
    }

    /// Refuses a browser that listens on a TCP port: the DevTools protocol
    /// there would hand the session to anything on this computer that
    /// connects. The browser process listens on nothing else.
    pub fn refuse_listening(&self) -> Result<(), String> {
        let ports = listening_ports(self.child.id());
        if ports.is_empty() {
            return Ok(());
        }
        Err(format!(
            "the browser listens on TCP port {} (a debugging port its launcher added?); not signing in with it",
            ports.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")
        ))
    }
}

/// The TCP ports process `pid` listens on, read from `/proc`.
fn listening_ports(pid: u32) -> Vec<u16> {
    let mut inodes = Vec::new();
    if let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) {
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            if let Some(inode) = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:[")?.strip_suffix(']')?.parse::<u64>().ok())
            {
                inodes.push(inode);
            }
        }
    }
    if inodes.is_empty() {
        return Vec::new();
    }
    let mut ports = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(table) else {
            continue;
        };
        ports.extend(text.lines().skip(1).filter_map(|line| listening(line, &inodes)));
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// The port of a `/proc/net/tcp` line, if it is a listening socket among `inodes`.
fn listening(line: &str, inodes: &[u64]) -> Option<u16> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    // sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode ...
    let (local, state, inode) = (fields.get(1)?, fields.get(3)?, fields.get(9)?);
    if *state != "0A" || !inodes.contains(&inode.parse().ok()?) {
        return None;
    }
    u16::from_str_radix(local.rsplit(':').next()?, 16).ok()
}

impl Drop for Browser {
    /// Ends the browser (asked first, so it leaves cleanly), then removes its profile.
    fn drop(&mut self) {
        let _ = self.send(None, "Browser.close", json!({}));
        // Closing the pipe ends it too.
        self.to = None;
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        // Its helper processes let go of the profile a moment after it.
        for _ in 0..20 {
            match std::fs::remove_dir_all(&self.dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(100)),
                _ => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_first_of_the_family_installed_is_the_browser() {
        let bin = icloud_session::temp::tempdir().unwrap();
        let install = |name: &str| {
            let p = bin.path().join(name);
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let found = || find_on(bin.path().as_os_str(), None);
        let error = found().unwrap_err();
        assert!(
            error.contains("chromium, google-chrome-stable, brave, brave-origin, microsoft-edge-stable")
                && error.contains("omarchy install browser chromium")
                && error.contains("ICLOUD_SESSION_BROWSER"),
            "{error}"
        );
        // Non-executable files on PATH are ignored.
        std::fs::write(bin.path().join("chromium"), "").unwrap();
        assert!(found().is_err());
        std::fs::remove_file(bin.path().join("chromium")).unwrap();
        // Not of the family, whatever else is a browser.
        install("firefox");
        assert!(found().is_err());
        install("microsoft-edge-stable");
        install("google-chrome-stable");
        assert_eq!(found().unwrap(), bin.path().join("google-chrome-stable"));
        install("chromium");
        assert_eq!(found().unwrap(), bin.path().join("chromium"));
        // The one named is the one used, as a command or a path, and no other when it is missing.
        let named = |name: &str| find_on(bin.path().as_os_str(), Some(Path::new(name)));
        assert_eq!(
            named("microsoft-edge-stable").unwrap(),
            bin.path().join("microsoft-edge-stable")
        );
        assert!(
            named("vivaldi")
                .unwrap_err()
                .contains("vivaldi (ICLOUD_SESSION_BROWSER) is not installed")
        );
    }

    #[test]
    fn the_private_directory_is_this_user_s_alone_and_allows_the_frames_cookies() {
        let runtime = icloud_session::temp::tempdir().unwrap();
        let dir = private_dir(runtime.path(), &["icloud.com".into(), "apple.com".into()]).unwrap();
        assert_eq!(dir.parent(), Some(runtime.path()));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("profile/Default/Preferences")), 0o600);
        assert!(
            dir.join("config").is_dir(),
            "the launcher's flags file is looked for here, and is not there"
        );
        let preferences: Value =
            serde_json::from_slice(&std::fs::read(dir.join("profile/Default/Preferences")).unwrap()).unwrap();
        assert_eq!(
            preferences["profile"]["content_settings"]["exceptions"]["cookies"],
            json!({"*,[*.]icloud.com": {"setting": 1}, "*,[*.]apple.com": {"setting": 1}})
        );
        // A second window of this process gets a directory of its own.
        let second = private_dir(runtime.path(), &[]).unwrap();
        assert_ne!(second, dir);
    }

    #[test]
    fn a_dead_window_s_directory_is_swept_and_a_living_one_s_kept() {
        let runtime = icloud_session::temp::tempdir().unwrap();
        // No process has this id: above the kernel's largest.
        let dead = runtime.path().join(format!("{DIR_PREFIX}4194999-0"));
        let living = runtime.path().join(format!("{DIR_PREFIX}1-0"));
        let other = runtime.path().join("something-else-4194999");
        for dir in [&dead, &living, &other] {
            std::fs::create_dir_all(dir.join("profile")).unwrap();
        }
        // A symlink with a dead PID name must never be followed or deleted.
        let target = runtime.path().join("keep-target");
        std::fs::create_dir_all(&target).unwrap();
        let link = runtime.path().join(format!("{DIR_PREFIX}4194998-0"));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        sweep(runtime.path());
        assert!(!dead.exists());
        assert!(living.exists() && other.exists());
        assert!(target.exists() && link.symlink_metadata().is_ok());
    }

    #[test]
    fn only_listening_sockets_of_the_process_count() {
        let header_less = [
            "   0: 0100007F:2406 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 5555 1 0000000000000000 100 0 0 10 0",
            "   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 7777 1 0000000000000000 100 0 0 10 0",
            "   2: 0100007F:C350 0100007F:2406 01 00000000:00000000 00:00000000 00000000  1001        0 5556 1 0000000000000000 20 4 30 10 -1",
        ];
        let found: Vec<u16> = header_less.iter().filter_map(|l| listening(l, &[5555, 5556])).collect();
        assert_eq!(found, [9222], "its listening socket, not another's, not its connection");
        // This process listens on what it binds, and that is seen.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(listening_ports(std::process::id()).contains(&port));
        drop(listener);
        assert!(!listening_ports(std::process::id()).contains(&port));
    }

    #[test]
    fn a_missing_browser_is_said_so() {
        let runtime = icloud_session::temp::tempdir().unwrap();
        let launch = Launch {
            program: Some(Path::new("/nonexistent/chromium")),
            runtime: runtime.path(),
            display: Display::Hidden,
            first_parties: &[],
            user_agent: None,
            class: "icloud-session",
            size: (1000, 800),
            verbose: false,
        };
        let error = Browser::launch(&launch).err().unwrap();
        assert!(
            error.starts_with("/nonexistent/chromium (ICLOUD_SESSION_BROWSER) is not installed"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_dir(runtime.path()).unwrap().count(),
            0,
            "no profile is left"
        );
    }
}
