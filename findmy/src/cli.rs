//! The command line: `icloud findmy <verb>` runs one Find My action
//! without GTK, through the same [`FindMe`] client and [`History`] the app
//! uses. Output follows the shared product contract
//! ([`icloud_session::output`]): text on a terminal, the JSON envelope when
//! piped, `--json`/`--styled`/`--quiet`/`--ids-only`/`--count` to choose.
//!
//! Exit codes are Omarchy's, as in every iCloud tool (docs/CLI.md,
//! `icloud_session::cli`): 0 ok and 1 for any failure. The JSON `code`
//! tells the failures apart: `usage`, `ambiguous` (also an action without
//! `--yes` when nobody can be asked is `usage`); `sign_in_required`,
//! `find_my_auth_required` (Find My needs the Apple password, after
//! icloud-sessiond's own re-authorization with a stored password failed),
//! `find_my_unavailable`, `session_rejected` (HTTP 401/421 that persists);
//! `not_found`; `offline`, `network`, `session_service`,
//! `keyring_unavailable`, `bad_response`, `http`. A failure in a machine
//! mode is `{"ok":false,"error":{"code","message","hint"?}}` on one line of
//! stderr; in text mode `error:`/`hint:` lines on stderr. Stdout holds only
//! results.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Subcommand;
use icloud_app::cli::{confirm, fold, no_data_dir, other, session_failure, usage, warning};
use icloud_app::page::Paging;
use icloud_session::cli::EXIT_ERROR;
use icloud_session::output::{CliError, Mode, Response, SERVICE_TROUBLE_HINT};
use icloud_session::time::rfc3339;
use serde_json::{Value, json};

use crate::findme::{self, FindMe, SessionTransport, Transport};
use crate::history::{self, History, Point};
use crate::models::{self, Device, Fix};
use crate::seen::{self, Seen, SeenDevice};

/// The command's own name, and the app `open` runs.
const NAME: &str = "icloud-findmy";

/// How long `locate` waits for a fresh fix unless `--wait` says otherwise.
const DEFAULT_WAIT_SECS: u64 = 30;
/// How often `locate` asks again while it waits.
const POLL: Duration = Duration::from_secs(3);

const AFTER_HELP: &str = "\
NAME|ID matches a device name case-insensitively (a unique part of it is
enough); an ambiguous NAME lists the matches, use the ID then.

Output: human-readable text on a terminal, a JSON envelope
{\"ok\":true,\"data\",\"summary\",\"meta\"?} when piped. --json forces the
envelope, --styled text, --quiet prints only the data, --ids-only the device
ids (list, show, locate, sound, lost-mode), --count the number of results
(list; positions for history; deleted for prune). Flags combine:
ids-only > count > quiet > json > styled. A failure is
{\"ok\":false,\"error\":{\"code\",\"message\",\"hint\"?}} on one line of
stderr, or error:/hint: lines on stderr in text mode; stdout holds only
results.

Exit codes: 0 ok, 1 any failure. The error code tells failures apart:
  unsupported, no_fix, cancelled, io, error, http (a 5xx with a hint);
  usage (also sound/lost-mode without --yes when nobody can be asked),
    ambiguous, not_found, not_cached (list --cached before any device
    was heard of on this computer);
  sign_in_required (icloud auth sign-in), find_my_auth_required
    (icloud auth sign-in --find-my), find_my_unavailable (Find My is not
    on for this Apple ID), session_rejected (iCloud keeps refusing the
    session although icloud-sessiond still holds it: sign in again);
  offline, network, session_service (icloud-sessiond unreachable),
    keyring_unavailable, bad_response";

/// Apple Find My: the devices, where they are, a sound, Lost Mode, the history trail, and the window
#[derive(clap::Args)]
#[command(after_help = AFTER_HELP)]
pub struct Cli {
    /// Keep history.db in DIR (default ~/.local/share/icloud-findmy).
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Open the Find My window; with a device's id, at that device
    ///
    /// With no id: the window, icloud-findmy-app, in this command's place, as the
    /// desktop entry and the app launcher run it. It prints nothing and
    /// exits with the window; when the window cannot be started, the
    /// failure is reported as for any command (code error).
    ///
    /// With ID (as list gives it) the window opens, or the one already
    /// open comes forward, with that device selected and the map on it.
    /// The id is checked against the devices last heard of
    /// (list --cached), with no request to Apple: one not written as an
    /// id is refused (usage) and one no device heard of has is not_found;
    /// neither opens a window.
    ///
    /// Examples:
    ///   icloud findmy open
    ///   icloud findmy open aVBob25lMTUtZml4dHVyZS1kZXZpY2UtaWQ=
    #[command(after_help = AFTER_HELP, verbatim_doc_comment)]
    Open {
        /// The device to show, by the id list gives.
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
    /// List devices: model, battery, online, last fix.
    ///
    /// Every device on the Apple ID, as Apple last heard from it: name,
    /// model, battery, online, Lost Mode, what it can do, and the last fix
    /// (time, age, accuracy; coordinates only with --coords). Moved
    /// positions are stored in the history.
    ///
    /// With --cached nothing is asked of Apple: the devices are the ones
    /// last heard of on this computer (by this command or the window),
    /// each with as_of, when that was. None heard of yet is not_cached.
    ///
    /// JSON: [{id, name, model, class, battery_percent, charging, online,
    /// lost_mode, can_play_sound, can_lost_mode, last_fix: {time,
    /// timestamp_ms, age_secs, accuracy_m, is_old, lat?, lon?} | null,
    /// as_of?, as_of_unix?}] (as_of and as_of_unix with --cached only)
    #[command(after_help = AFTER_HELP)]
    List {
        /// Ask every device for a fresh fix first (wakes them, like Refresh in the app).
        #[arg(long)]
        locate: bool,
        /// Include coordinates.
        #[arg(long)]
        coords: bool,
        /// The devices as last heard of, from this computer alone: no request to Apple.
        #[arg(long, conflicts_with_all = ["locate", "coords"])]
        cached: bool,
        /// At most N devices on this page.
        #[arg(long, value_name = "N", default_value_t = PAGE)]
        limit: usize,
        #[command(flatten)]
        paging: Paging,
    },
    /// One device, as list gives it, with its coordinates.
    ///
    /// JSON: the device, as in `list --coords` (with --cached, as in `list --cached`).
    #[command(after_help = AFTER_HELP)]
    Show {
        /// The device: a unique part of its name, or its id.
        #[arg(value_name = "NAME|ID")]
        device: String,
        /// As last heard of, from this computer alone: no request to Apple.
        #[arg(long)]
        cached: bool,
    },
    /// Wait for one device's fresh fix and print it.
    ///
    /// Asks for fresh fixes (the request goes to every device on the Apple
    /// ID, as `list --locate` does, and wakes them) and waits for one
    /// from this device newer than its last; prints it with its
    /// coordinates. No fresh fix in time is an error (code no_fix).
    ///
    /// JSON: the device, as in `list --coords`.
    #[command(after_help = AFTER_HELP)]
    Locate {
        /// The device: a unique part of its name, or its id.
        #[arg(value_name = "NAME|ID")]
        device: String,
        /// How long to wait for the fix, in seconds.
        #[arg(long, value_name = "SECS", default_value_t = DEFAULT_WAIT_SECS)]
        wait: u64,
    },
    /// Play a sound on a device.
    ///
    /// Plays a sound on a device. Asks in text mode on a terminal (stdin and
    /// stdout); anywhere else --yes is required (a usage error otherwise).
    ///
    /// JSON: {action: "play_sound", device: {id, name}}
    #[command(after_help = AFTER_HELP)]
    Sound {
        /// The device: a unique part of its name, or its id.
        #[arg(value_name = "NAME|ID")]
        device: String,
        /// Do not ask; required when nobody can be asked (not a terminal, or a machine output mode).
        #[arg(long, short)]
        yes: bool,
        /// Say which device would ring, and ring none.
        #[arg(long)]
        dry_run: bool,
    },
    /// Turn on Lost Mode (locks the device).
    ///
    /// Turns on Lost Mode: the device locks and shows the message with a
    /// button to call the number. Asks in text mode on a terminal (stdin and
    /// stdout); anywhere else --yes is required.
    ///
    /// JSON: {action: "lost_mode", device: {id, name}}
    #[command(after_help = AFTER_HELP)]
    LostMode {
        /// The device: a unique part of its name, or its id.
        #[arg(value_name = "NAME|ID")]
        device: String,
        /// The number to call.
        #[arg(long, value_name = "P")]
        phone: String,
        /// The text shown.
        #[arg(long, value_name = "M")]
        message: String,
        /// Do not ask; required when nobody can be asked (not a terminal, or a machine output mode).
        #[arg(long, short)]
        yes: bool,
        /// Say which device would lock, and lock none.
        #[arg(long)]
        dry_run: bool,
    },
    /// Stored positions of one device, oldest first.
    ///
    /// The stored positions of one device, oldest first: the app's map
    /// trail. A device ID already in the history needs no network.
    ///
    /// JSON: {device: {id, name}, since, points: [{time, timestamp, lat,
    /// lon, accuracy_m, battery_percent}]}
    #[command(after_help = AFTER_HELP)]
    History {
        /// The device: a unique part of its name, or its id.
        #[arg(value_name = "NAME|ID")]
        device: String,
        /// How far back: e.g. 90m, 24h (the map's), 7d, 1w2d.
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "24h")]
        since: i64,
    },
    /// Delete positions older than 30 days.
    ///
    /// Deletes stored positions older than 30 days (opening the history
    /// does too).
    ///
    /// JSON: {deleted, remaining, retention_days}
    #[command(after_help = AFTER_HELP)]
    Prune {
        /// Say how many would go, and delete none.
        #[arg(long)]
        dry_run: bool,
    },
}

/// The page `list` prints when no --limit says.
const PAGE: usize = 50;

/// A failure: the contract's error object; its process exits 1.
type Failure = CliError;

type Outcome = Result<Response, Failure>;

/// A Find My failure as the contract's code, message and hint:
/// icloud-session's failures as every iCloud tool reports them, plus Find
/// My's own `find_my_unavailable`, `bad_response` for an answer it cannot
/// read, and `unsupported`.
fn find_error(e: findme::Error) -> Failure {
    use findme::Error as F;
    match e {
        F::Session(e) => session_failure(&e),
        F::NoService => CliError::new("find_my_unavailable", EXIT_ERROR, e.to_string())
            .hint("turn on Find My on one of this Apple ID's devices, or sign in with another Apple ID"),
        F::Parse(_) => CliError::new("bad_response", EXIT_ERROR, e.to_string()).hint(SERVICE_TROUBLE_HINT),
        F::Unsupported(m) => CliError::new("unsupported", EXIT_ERROR, m),
    }
}

/// "90m", "24h", "7d", "1w2d", "30s": whole units, summed. Seconds.
fn parse_duration(s: &str) -> Result<i64, String> {
    let bad = || format!("wants a duration like 30m, 24h or 7d, not \"{s}\"");
    let (mut total, mut num) = (0i64, String::new());
    for c in s.trim().chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            'w' => 7 * 86_400,
            _ => return Err(bad()),
        };
        let n: i64 = num.parse().map_err(|_| bad())?;
        total = n.checked_mul(unit).and_then(|v| total.checked_add(v)).ok_or_else(bad)?;
        num.clear();
    }
    if !num.is_empty() || total == 0 {
        return Err(bad());
    }
    Ok(total)
}

/// Cached Find My devices (compact fields only) for `icloud bar`: reads
/// `seen.json` directly with zero SQLite, D-Bus, or network traffic.
pub fn bar_devices(limit: usize) -> Value {
    let Some(path) = seen::default_path() else {
        return json!([]);
    };
    let Ok(Some(seen)) = seen::load(&path) else {
        return json!([]);
    };
    let items: Vec<Value> = seen
        .devices
        .iter()
        .take(limit)
        .map(|d| {
            json!({
                "id": d.id,
                "name": d.name,
                "battery_percent": d.battery_percent,
                "charging": d.charging,
                "online": d.online,
                "as_of_unix": seen.at,
            })
        })
        .collect();
    Value::Array(items)
}

/// Runs `icloud findmy` as parsed, in the output mode `icloud` chose; returns the exit code.
pub fn run(args: Cli, mode: Mode) -> u8 {
    let mut cli = Ctx {
        mode,
        data_dir: args.data_dir,
        fm: FindMe::new(SessionTransport::default()),
        history: None,
    };
    let result = match args.command {
        Command::List {
            cached: true,
            limit,
            paging,
            ..
        } => cli.devices_cached(limit, &paging),
        Command::List {
            locate,
            coords,
            limit,
            paging,
            ..
        } => cli.devices(locate, coords, limit, &paging),
        Command::Show { device, cached } => cli.show(&device, cached),
        Command::Locate { device, wait } => cli.locate(&device, Duration::from_secs(wait)),
        Command::Sound { device, yes, dry_run } => cli.play_sound(&device, yes, dry_run),
        Command::LostMode {
            device,
            phone,
            message,
            yes,
            dry_run,
        } => cli.lost_mode(&device, &phone, &message, yes, dry_run),
        Command::History { device, since } => cli.history(&device, since),
        Command::Prune { dry_run } => cli.prune_history(dry_run),
        // Only returns when the window could not be started.
        Command::Open { id: None } => return icloud_app::cli::open_app(NAME).report(mode),
        Command::Open { id: Some(id) } => cli.open(&id),
    };
    match result {
        Ok(resp) => resp.print(mode),
        Err(e) => e.report(mode),
    }
}

struct Ctx<T: Transport> {
    mode: Mode,
    data_dir: Option<PathBuf>,
    fm: FindMe<T>,
    history: Option<History>,
}

impl<T: Transport> Ctx<T> {
    fn history_path(&self) -> Result<PathBuf, Failure> {
        match &self.data_dir {
            Some(dir) => Ok(dir.join("history.db")),
            None => history::default_path().ok_or_else(no_data_dir),
        }
    }

    fn open_history(&mut self) -> Result<&History, Failure> {
        if self.history.is_none() {
            let path = self.history_path()?;
            let h = History::open(&path).map_err(|e| other(format!("cannot open {}: {e}", path.display())))?;
            self.history = Some(h);
        }
        Ok(self.history.as_ref().expect("just opened"))
    }

    /// The devices last heard of on this computer ([`seen`]), beside the history.
    fn seen(&self) -> Result<Seen, Failure> {
        let path = seen::path_beside(&self.history_path()?);
        seen::load(&path)
            .map_err(|e| other(format!("cannot read {}: {e}", path.display())))?
            .ok_or_else(|| {
                CliError::new("not_cached", EXIT_ERROR, "no devices heard of on this computer yet")
                    .hint("run `icloud findmy list` once, or open Find My")
            })
    }

    /// `list --cached`: see [`Command::List`].
    fn devices_cached(&self, limit: usize, paging: &Paging) -> Outcome {
        let mut seen = self.seen()?;
        let total = seen.devices.len();
        let page = paging.page(std::mem::take(&mut seen.devices), limit)?;
        seen.devices = page.items;
        let now = icloud_session::time::now_ms();
        let data: Vec<Value> = seen.devices.iter().map(|d| seen_json(d, seen.at, now)).collect();
        let ids: Vec<String> = seen.devices.iter().map(|d| d.id.clone()).collect();
        let as_of = format!(
            "as of {} ({})",
            rfc3339(seen.at),
            models::last_seen(now, seen.at * 1000)
        );
        let mut human = if seen.devices.is_empty() {
            format!("No devices, {as_of}.")
        } else {
            let mut lines: Vec<String> = seen.devices.iter().map(seen_text).collect();
            lines.push(as_of.clone());
            lines.join("\n")
        };
        let summary = if let Some(next) = &page.next {
            human.push_str(&format!(
                "\nShowing {} of {total} devices (pass --page-token {next} for more)",
                seen.devices.len()
            ));
            format!("showing {} of {total} devices, {as_of}", seen.devices.len())
        } else {
            match total {
                1 => format!("1 device, {as_of}"),
                n => format!("{n} devices, {as_of}"),
            }
        };
        let response = Response::new(data, summary).human(human).ids(ids);
        Ok(icloud_app::page::next_meta(response, page.next.as_deref()))
    }

    /// `show`: one device, live with its coordinates, or as last heard of.
    fn show(&mut self, query: &str, cached: bool) -> Outcome {
        let now = icloud_session::time::now_ms();
        if cached {
            let seen = self.seen()?;
            let d = resolve_seen(&seen.devices, query)?;
            let text = format!("{}\nas of {}", seen_text(d), rfc3339(seen.at));
            return Ok(Response::new(seen_json(d, seen.at, now), d.name.clone())
                .human(text)
                .ids(vec![d.id.clone()]));
        }
        let devices = self.fetch(false)?;
        let d = resolve(&devices, query)?;
        Ok(Response::new(device_json(d, true, now), d.name.clone())
            .human(device_text(d, true, now).trim_end().to_string())
            .ids(vec![d.id.clone()]))
    }

    /// `open ID`: the window at that device, in this process's place
    /// ([`Command::Open`]). Returns only to say why not: an id that is none,
    /// a device not heard of, or a window that cannot be started.
    fn open(&self, id: &str) -> Outcome {
        const HINT: &str = "run `icloud findmy list` for the ids";
        if !seen::valid_id(id) {
            return Err(usage(format!("{id:?} is not a device's id")).hint(HINT));
        }
        let known = self.seen().is_ok_and(|seen| seen.devices.iter().any(|d| d.id == id));
        if !known {
            return Err(CliError::new("not_found", EXIT_ERROR, format!("no device {id} heard of")).hint(HINT));
        }
        Err(icloud_app::cli::open_app_at(NAME, id))
    }

    /// Stores moved positions, as the app does after every refresh, and the
    /// devices as they were heard of ([`seen`]). Neither that cannot be
    /// written is a failure: a warning.
    fn record(&mut self, devices: &[Device]) {
        let now = icloud_session::time::now_ms() / 1000;
        let kept = self.history_path().and_then(|history| {
            seen::save(&seen::path_beside(&history), devices, now).map_err(|e| other(e.to_string()))
        });
        if let Err(e) = kept {
            warning(&format!("could not save the devices: {}", e.message));
        }
        let result = self.open_history().and_then(|h| {
            h.record_devices(devices, icloud_session::time::now_ms() / 1000)
                .map_err(|e| other(e.to_string()))
        });
        if let Err(e) = result {
            warning(&format!("could not save history: {}", e.message));
        }
    }

    /// The device list (with `locate`, after asking every device to
    /// report), recorded in the history.
    fn fetch(&mut self, locate: bool) -> Result<Vec<Device>, Failure> {
        let devices = self.fm.refresh(locate).map_err(find_error)?;
        self.record(&devices);
        Ok(devices)
    }

    fn devices(&mut self, locate: bool, coords: bool, limit: usize, paging: &Paging) -> Outcome {
        let all = self.fetch(locate)?;
        let total = all.len();
        let page = paging.page(all, limit)?;
        let devices = page.items;
        let now = icloud_session::time::now_ms();
        let data: Vec<Value> = devices.iter().map(|d| device_json(d, coords, now)).collect();
        let ids: Vec<String> = devices.iter().map(|d| d.id.clone()).collect();
        let mut human = if devices.is_empty() {
            "No devices.".to_string()
        } else {
            devices
                .iter()
                .map(|d| device_text(d, coords, now).trim_end().to_string())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let summary = if let Some(next) = &page.next {
            human.push_str(&format!(
                "\nShowing {} of {total} devices (pass --page-token {next} for more)",
                devices.len()
            ));
            format!("showing {} of {total} devices", devices.len())
        } else {
            match total {
                1 => "1 device".to_string(),
                n => format!("{n} devices"),
            }
        };
        let response = Response::new(data, summary).human(human).ids(ids);
        Ok(icloud_app::page::next_meta(response, page.next.as_deref()))
    }

    fn locate(&mut self, query: &str, wait: Duration) -> Outcome {
        // Before anything is asked: a wait no clock can count to is a
        // mistake in the command, not a reason to wake the devices.
        let Some(deadline) = Instant::now().checked_add(wait) else {
            return Err(usage(format!("--wait {} is too long", wait.as_secs())));
        };
        let devices = self.fetch(false)?;
        let device = resolve(&devices, query)?.clone();
        let before = device.location.map_or(0, |f| f.ts_ms);
        let mut devices = self.fm.refresh(true).map_err(find_error)?;
        loop {
            self.record(&devices);
            let Some(now) = devices.iter().find(|d| d.id == device.id) else {
                return Err(CliError::new(
                    "not_found",
                    EXIT_ERROR,
                    format!("{} is no longer on this Apple ID", device.name),
                ));
            };
            // Newer than before, and not one Apple itself marks as old.
            if let Some(fix) = now.location.filter(|f| f.ts_ms > before && !f.is_old) {
                return Ok(self.fix_response(now, &fix));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let last = match now.location {
                    Some(f) => format!(
                        "last fix {} ({})",
                        rfc3339(f.ts_ms / 1000),
                        models::last_seen(icloud_session::time::now_ms(), f.ts_ms)
                    ),
                    None => "no fix at all".into(),
                };
                return Err(CliError::new(
                    "no_fix",
                    EXIT_ERROR,
                    format!("{} sent no fresh fix within {} s; {last}", now.name, wait.as_secs()),
                )
                .hint("try a longer --wait; the device may be off or out of reach"));
            }
            std::thread::sleep(POLL.min(left));
            devices = self.fm.refresh(false).map_err(find_error)?;
        }
    }

    fn fix_response(&self, d: &Device, fix: &Fix) -> Response {
        let now = icloud_session::time::now_ms();
        let human = format!(
            "{}\n  fix:      {} ({}), ±{:.0} m\n  coords:   {:.6}, {:.6}",
            d.name,
            rfc3339(fix.ts_ms / 1000),
            models::last_seen(now, fix.ts_ms),
            fix.accuracy,
            fix.lat,
            fix.lon
        );
        Response::new(device_json(d, true, now), format!("Located {}", d.name))
            .human(human)
            .ids(vec![d.id.clone()])
    }

    fn play_sound(&mut self, query: &str, yes: bool, dry_run: bool) -> Outcome {
        let devices = self.fetch(false)?;
        let device = resolve(&devices, query)?.clone();
        // Before asking: there is nothing to confirm on a device that cannot.
        device.check_play_sound().map_err(find_error)?;
        if dry_run {
            return self.would("play_sound", &device, &format!("Would play a sound on {}", device.name));
        }
        confirm(
            self.mode,
            "icloud findmy sound",
            yes,
            &format!("Play a sound on {}?", device.name),
        )?;
        self.fm.play_sound(&device).map_err(find_error)?;
        self.done("play_sound", &device, &format!("Playing a sound on {}", device.name))
    }

    fn lost_mode(&mut self, query: &str, phone: &str, message: &str, yes: bool, dry_run: bool) -> Outcome {
        if phone.trim().is_empty() || message.trim().is_empty() {
            return Err(usage("lost-mode needs --phone P and --message M"));
        }
        let devices = self.fetch(false)?;
        let device = resolve(&devices, query)?.clone();
        device.check_lost_mode().map_err(find_error)?;
        if device.lost_mode_enabled {
            return Err(other(format!("Lost Mode is already on for {}", device.name)));
        }
        if dry_run {
            return self.would(
                "lost_mode",
                &device,
                &format!("Would turn on Lost Mode for {}", device.name),
            );
        }
        confirm(
            self.mode,
            "icloud findmy lost-mode",
            yes,
            &format!(
                "Turn on Lost Mode for {}? It locks and shows \"{}\" with a button to call {}.",
                device.name,
                message.trim(),
                phone.trim()
            ),
        )?;
        self.fm
            .lost_mode(&device, phone.trim(), message.trim())
            .map_err(find_error)?;
        self.done("lost_mode", &device, &format!("Lost Mode is on for {}", device.name))
    }

    /// What `--dry-run` says: the device the action would reach, and nothing sent to it.
    fn would(&self, action: &str, d: &Device, text: &str) -> Outcome {
        let data = json!({"dry_run": true, "action": action, "device": {"id": d.id, "name": d.name}});
        Ok(Response::new(data, text.to_string())
            .human(text.to_string())
            .ids(vec![d.id.clone()]))
    }

    fn done(&self, action: &str, d: &Device, text: &str) -> Outcome {
        let data = json!({"action": action, "device": {"id": d.id, "name": d.name}});
        Ok(Response::new(data, text.to_string())
            .human(text.to_string())
            .ids(vec![d.id.clone()]))
    }

    fn history(&mut self, query: &str, since_secs: i64) -> Outcome {
        let since = icloud_session::time::now_ms() / 1000 - since_secs;
        // A device ID already in the history needs no network; a NAME is
        // resolved against the live list (which is recorded first).
        let (id, name) = if self.open_history()?.last(query).map_err(db)?.is_some() {
            (query.to_string(), None)
        } else {
            let devices = self.fetch(false)?;
            let d = resolve(&devices, query)?;
            (d.id.clone(), Some(d.name.clone()))
        };
        let points = self.open_history()?.trail(&id, since).map_err(db)?;
        let rows: Vec<Value> = points.iter().map(point_json).collect();
        let data = json!({
            "device": {"id": id, "name": name},
            "since": rfc3339(since),
            "points": rows,
        });
        let who = name.as_deref().unwrap_or(&id);
        let human = if points.is_empty() {
            format!("No positions for {who} since {}.", rfc3339(since))
        } else {
            let mut lines = vec![format!("{who}: {} since {}", positions(points.len()), rfc3339(since))];
            for p in &points {
                let battery = p.battery.map(|b| format!("  {:.0}%", b * 100.0)).unwrap_or_default();
                lines.push(format!(
                    "{}  {:.6}, {:.6}  ±{:.0} m{battery}",
                    rfc3339(p.ts),
                    p.lat,
                    p.lon,
                    p.accuracy
                ));
            }
            lines.join("\n")
        };
        Ok(Response::new(data, positions(points.len()))
            .human(human)
            .count(points.len()))
    }

    fn prune_history(&mut self, dry_run: bool) -> Outcome {
        let days = history::RETENTION_SECS / 86_400;
        if dry_run {
            let path = self.history_path()?;
            let (deleted, total) = History::count_expired(&path, icloud_session::time::now_ms() / 1000)
                .map_err(|e| other(format!("cannot open {}: {e}", path.display())))?;
            let remaining = total.saturating_sub(deleted);
            let data = json!({"deleted": deleted, "remaining": remaining, "retention_days": days, "dry_run": true});
            let human = format!(
                "Would delete {} older than {days} days; {remaining} would remain (dry run).",
                positions(deleted)
            );
            return Ok(
                Response::new(data, format!("Would delete {} (dry run)", positions(deleted)))
                    .human(human)
                    .count(deleted),
            );
        }
        let h = self.open_history()?;
        // Opening is what prunes.
        let deleted = h.pruned_on_open();
        let remaining = h.count().map_err(db)?;
        let data = json!({"deleted": deleted, "remaining": remaining, "retention_days": days});
        let human = format!(
            "Deleted {} older than {days} days; {remaining} remain.",
            positions(deleted)
        );
        Ok(Response::new(data, format!("Deleted {}", positions(deleted)))
            .human(human)
            .count(deleted))
    }
}

/// "1 position", "N positions".
fn positions(n: usize) -> String {
    match n {
        1 => "1 position".into(),
        n => format!("{n} positions"),
    }
}

fn db(e: rusqlite::Error) -> Failure {
    other(format!("history: {e}"))
}

/// Finds a device by exact ID, else by name ignoring case, else by a unique
/// part of the name.
fn resolve<'a>(devices: &'a [Device], query: &str) -> Result<&'a Device, Failure> {
    pick(devices, query, |d| (&d.id, &d.name))
}

/// [`resolve`] among the devices last heard of.
fn resolve_seen<'a>(devices: &'a [SeenDevice], query: &str) -> Result<&'a SeenDevice, Failure> {
    pick(devices, query, |d| (&d.id, &d.name))
}

/// The one item whose id is `query`, else whose name is it (folded), else whose name holds it.
fn pick<'a, D>(devices: &'a [D], query: &str, key: impl Fn(&D) -> (&str, &str)) -> Result<&'a D, Failure> {
    if let Some(d) = devices.iter().find(|d| key(d).0 == query) {
        return Ok(d);
    }
    let q = fold(query.trim());
    let exact: Vec<&D> = devices.iter().filter(|d| fold(key(d).1) == q).collect();
    let matches = if exact.is_empty() && !q.is_empty() {
        devices.iter().filter(|d| fold(key(d).1).contains(&q)).collect()
    } else {
        exact
    };
    let list = |ds: &[&D]| {
        ds.iter()
            .map(|d| format!("\n  {}  ({})", key(d).1, key(d).0))
            .collect::<String>()
    };
    match matches.as_slice() {
        [d] => Ok(d),
        [] => Err(
            CliError::new("not_found", EXIT_ERROR, format!("no device matches \"{query}\"")).hint(format!(
                "name one of these devices or use its ID:{}",
                list(&devices.iter().collect::<Vec<_>>())
            )),
        ),
        many => Err(CliError::new(
            "ambiguous",
            EXIT_ERROR,
            format!("\"{query}\" matches {} devices", many.len()),
        )
        .hint(format!("name one exactly or use its ID:{}", list(many)))),
    }
}

fn device_json(d: &Device, coords: bool, now_ms: i64) -> Value {
    let fix = d.location.map(|f| {
        let mut v = json!({
            "time": rfc3339(f.ts_ms / 1000),
            "timestamp_ms": f.ts_ms,
            "age_secs": (now_ms - f.ts_ms).max(0) / 1000,
            "accuracy_m": f.accuracy,
            "is_old": f.is_old,
        });
        if coords {
            v["lat"] = json!(f.lat);
            v["lon"] = json!(f.lon);
        }
        v
    });
    json!({
        "id": d.id,
        "name": d.name,
        "model": d.model_name,
        "class": d.class.as_str(),
        "battery_percent": d.battery.map(|b| (b * 100.0).round() as i64),
        "charging": d.charging,
        "online": d.online,
        "lost_mode": d.lost_mode_enabled,
        "can_play_sound": d.can_play_sound,
        "can_lost_mode": d.can_lost_mode,
        "last_fix": fix,
    })
}

/// A device last heard of at `at` (Unix seconds), as `devices` prints one,
/// with when that was; its fix's age is as of now.
fn seen_json(d: &SeenDevice, at: i64, now_ms: i64) -> Value {
    let fix = d.last_fix.map(|f| {
        json!({
            "time": rfc3339(f.timestamp_ms / 1000),
            "timestamp_ms": f.timestamp_ms,
            "age_secs": (now_ms - f.timestamp_ms).max(0) / 1000,
            "accuracy_m": f.accuracy_m,
            "is_old": f.is_old,
        })
    });
    json!({
        "id": d.id,
        "name": d.name,
        "model": d.model,
        "class": d.class,
        "battery_percent": d.battery_percent,
        "charging": d.charging,
        "online": d.online,
        "lost_mode": d.lost_mode,
        "can_play_sound": d.can_play_sound,
        "can_lost_mode": d.can_lost_mode,
        "last_fix": fix,
        "as_of": rfc3339(at),
        "as_of_unix": at,
    })
}

/// One line for a terminal: the id, the name, the battery, whether it was online.
fn seen_text(d: &SeenDevice) -> String {
    let battery = match d.battery_percent {
        Some(b) if d.charging => format!("{b}%, charging"),
        Some(b) => format!("{b}%"),
        None => "battery unknown".into(),
    };
    format!(
        "{}\t{}\t{battery}\t{}",
        d.id,
        d.name,
        if d.online { "online" } else { "offline" }
    )
}

fn device_text(d: &Device, coords: bool, now_ms: i64) -> String {
    let mut out = format!("{}\n", d.name);
    let model = if d.model_name.is_empty() {
        d.class.as_str().to_string()
    } else {
        format!("{} ({})", d.model_name, d.class.as_str())
    };
    out += &format!("  model:    {model}\n");
    out += &format!("  id:       {}\n", d.id);
    let battery = match d.battery {
        Some(b) if d.charging => format!("{:.0}%, charging", b * 100.0),
        Some(b) => format!("{:.0}%", b * 100.0),
        None => "unknown".into(),
    };
    out += &format!("  battery:  {battery}\n");
    let mut status = vec![if d.online { "online" } else { "offline" }];
    if d.lost_mode_enabled {
        status.push("Lost Mode on");
    }
    out += &format!("  status:   {}\n", status.join(", "));
    match d.location {
        Some(f) => {
            let old = if f.is_old { ", old" } else { "" };
            out += &format!(
                "  last fix: {} ({}), ±{:.0} m{old}\n",
                rfc3339(f.ts_ms / 1000),
                models::last_seen(now_ms, f.ts_ms),
                f.accuracy
            );
            if coords {
                out += &format!("  coords:   {:.6}, {:.6}\n", f.lat, f.lon);
            }
        }
        None => out += "  last fix: none\n",
    }
    out
}

fn point_json(p: &Point) -> Value {
    json!({
        "time": rfc3339(p.ts),
        "timestamp": p.ts,
        "lat": p.lat,
        "lon": p.lon,
        "accuracy_m": p.accuracy,
        "battery_percent": p.battery.map(|b| (b * 100.0).round() as i64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_definition_is_consistent() {
        use clap::Args as _;
        Cli::augment_args(clap::Command::new("findmy")).debug_assert();
    }

    #[test]
    fn failures_use_the_shared_codes_and_hints_and_all_exit_1() {
        use findme::Error as F;
        use icloud_session::Error as S;
        let code = |e: F| {
            let f = find_error(e);
            assert_eq!(f.exit, 1, "{}", f.code);
            (f.code, f.hint.is_some())
        };
        // icloud-session's failures read as in every iCloud tool.
        assert_eq!(code(S::Offline("x".into()).into()), ("offline".into(), true));
        assert_eq!(
            code(S::FindMyAuthRequired.into()),
            ("find_my_auth_required".into(), true)
        );
        let rejected = find_error(F::from(S::Http {
            status: 421,
            body: String::new(),
        }));
        assert_eq!((rejected.code.as_str(), rejected.exit), ("session_rejected", 1));
        assert_eq!(rejected.hint, Some(icloud_app::cli::sign_in_hint()));
        // Find My's own.
        assert_eq!(code(F::NoService), ("find_my_unavailable".into(), true));
        assert_eq!(code(F::Parse("x".into())), ("bad_response".into(), true));
        assert_eq!(code(F::Unsupported("x")), ("unsupported".into(), false));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90s").ok(), Some(90));
        assert_eq!(parse_duration("24h").ok(), Some(86_400));
        assert_eq!(parse_duration("1w2d").ok(), Some(9 * 86_400));
        for bad in ["", "24", "h", "5y", "0m", "-1h"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    fn named(id: &str, name: &str) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            model_name: String::new(),
            class: models::DeviceClass::Other,
            battery: None,
            charging: false,
            online: true,
            location: None,
            can_play_sound: true,
            can_lost_mode: true,
            lost_mode_enabled: false,
        }
    }

    #[test]
    fn resolves_id_name_and_part() {
        let ds = [
            named("a1", "Dous’s iPhone"),
            named("b2", "Dous’s iPad"),
            named("c3", "iPhone"),
        ];
        assert_eq!(resolve(&ds, "b2").ok().unwrap().id, "b2");
        assert_eq!(resolve(&ds, "IPHONE").ok().unwrap().id, "c3");
        assert_eq!(resolve(&ds, "dous's iphone").ok().unwrap().id, "a1");
        assert_eq!(resolve(&ds, "ipad").ok().unwrap().id, "b2");
        let Err(e) = resolve(&ds, "dous") else {
            panic!("ambiguous")
        };
        assert_eq!((e.code.as_str(), e.exit), ("ambiguous", 1));
        let hint = e.hint.unwrap();
        assert!(hint.contains("a1") && hint.contains("b2"), "{hint}");
        let Err(e) = resolve(&ds, "watch") else {
            panic!("not found")
        };
        assert_eq!((e.code.as_str(), e.exit), ("not_found", 1));
    }
}
