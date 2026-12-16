//! The main window: device list beside the map, a header with refresh and
//! the device actions popover, and the sign-in (and Find My password)
//! banner. Refreshes every [`REFRESH_SECS`] while the window is on screen.
//!
//! Every text of the window is in the language of the moment and follows a
//! switch, but what is the user's own (the devices' names) and Apple's (the
//! models', "Find My"). The refresh timer holds the window only weakly and
//! never the application: closing the window ends the app once the work it
//! has started ([`background`], which holds the application) is done, a
//! Play Sound or Lost Mode on its way included.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use omui::icons::name;
use omui::{background, i18n, tr};

use super::devices::DeviceList;
use super::map::DeviceMap;
use icloud_app_ui::SignInBanner;
use icloud_findmy::findme::{self, FindMe, SessionTransport};
use icloud_findmy::history::{History, LazyHistory, Point};
use icloud_findmy::models::{Device, Fix};

const REFRESH_SECS: u32 = 60;
/// How much history the trail shows.
const TRAIL_SECS: i64 = 24 * 3600;
/// How old a shown trail may get before a refresh reloads it although the
/// device has not moved, so points leave the 24 h window.
const TRAIL_RELOAD: Duration = Duration::from_secs(10 * 60);

/// Which trail is on the map: whose, up to which fix, loaded when.
struct TrailShown {
    id: String,
    fix: Option<Fix>,
    at: Instant,
}

type SharedHistory = Arc<Mutex<LazyHistory>>;

/// The Find My client, shared with the worker threads. Workers hold the
/// lock across blocking HTTP, so the main loop never takes it: it asks for
/// a reset through `reset_pending`, which the next worker applies.
struct Client {
    findme: Mutex<FindMe<SessionTransport>>,
    reset_pending: AtomicBool,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            findme: Mutex::new(FindMe::new(SessionTransport::default())),
            reset_pending: AtomicBool::new(false),
        }
    }
}

impl Client {
    /// Worker threads only. Applies a pending reset; a client left behind
    /// by a panicked worker is reset rather than trusted.
    fn lock(&self) -> MutexGuard<'_, FindMe<SessionTransport>> {
        let mut findme = self.findme.lock().unwrap_or_else(|poisoned| {
            self.findme.clear_poison();
            let mut findme = poisoned.into_inner();
            findme.reset();
            findme
        });
        if self.reset_pending.swap(false, Ordering::SeqCst) {
            findme.reset();
        }
        findme
    }
}

/// Locks `m` even if a worker panicked while holding it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        m.clear_poison();
        poisoned.into_inner()
    })
}

pub struct Window {
    window: gtk::ApplicationWindow,
    shell: Rc<omui::Shell>,
    title: omui::Title,
    split: omui::Split,
    banner: SignInBanner,
    list: Rc<DeviceList>,
    map: Rc<DeviceMap>,
    client: Arc<Client>,
    history: SharedHistory,
    devices: RefCell<Vec<Device>>,
    selected: RefCell<Option<String>>,
    /// The device `open ID` asked for before the first devices arrived.
    asked: RefCell<Option<String>>,
    /// The selected device's name, shown while it is unavailable.
    selected_name: RefCell<String>,
    /// A refresh is in flight.
    busy: Cell<bool>,
    /// A refresh asked for while one was in flight, and whether it should
    /// locate; runs when the current one finishes.
    refresh_queued: Cell<Option<bool>>,
    /// Play Sound or Lost Mode is in flight.
    acting: Cell<bool>,
    /// Bumped on every sign-in and Find My authorization: a
    /// `SignInRequired` or `FindMyAuthRequired` from a request started
    /// before the latest one is stale and ignored.
    sign_in_gen: Cell<u64>,
    /// Devices this app turned Lost Mode on for, until a refresh reports it.
    lost_sent: RefCell<HashSet<String>>,
    last_refresh: Cell<Option<Instant>>,
    last_error: RefCell<Option<String>>,
    centered: Cell<bool>,
    trail_shown: RefCell<Option<TrailShown>>,
}

impl Window {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let this = Rc::new_cyclic(|weak: &Weak<Window>| {
            let w = weak.clone();
            let w2 = weak.clone();
            let list = DeviceList::new(
                move |id| {
                    if let Some(this) = w.upgrade() {
                        this.select(id);
                    }
                },
                move |id| {
                    if let Some(this) = w2.upgrade() {
                        this.activate(id);
                    }
                },
            );
            let w = weak.clone();
            let map = DeviceMap::new(move |id| {
                if let Some(this) = w.upgrade() {
                    this.select(id);
                    this.hide_sidebar_if_overlaid();
                }
            });
            let (w1, w2) = (weak.clone(), weak.clone());
            let banner = SignInBanner::with_find_my(
                icloud_app_ui::sign_in_ask("Sign in to iCloud to see your devices"),
                move || {
                    if let Some(this) = w1.upgrade() {
                        this.signed_in();
                    }
                },
                move |msg| {
                    if let Some(this) = w2.upgrade() {
                        this.toast(&msg);
                    }
                },
            );
            build(app, list, map, banner)
        });
        // Callbacks hold only weak refs; the window itself keeps this state
        // alive until it closes.
        let keep_alive = RefCell::new(Some(this.clone()));
        this.window.connect_close_request(move |_| {
            keep_alive.borrow_mut().take();
            glib::Propagation::Proceed
        });
        this.install_actions();
        // What was written once from the state (the header's subtitle), in
        // the new language; the list, the map and the banner follow by
        // themselves.
        let weak = Rc::downgrade(&this);
        i18n::on_change(&this.window, move || {
            if let Some(this) = weak.upgrade() {
                this.show_subtitle();
            }
        });
        this.start_refresh_loop();
        this.refresh(true);
        this
    }

    pub fn present(&self) {
        self.window.present();
    }

    fn toast(&self, msg: &str) {
        self.shell.toast(msg);
    }

    /// The account just signed in (maybe a different one), or Find My was
    /// just authorized with a fresh session: start the Find My session over
    /// and locate the devices, after any refresh in flight.
    fn signed_in(self: &Rc<Self>) {
        self.sign_in_gen.set(self.sign_in_gen.get() + 1);
        self.client.reset_pending.store(true, Ordering::SeqCst);
        *self.last_error.borrow_mut() = None;
        self.refresh(true);
    }

    /// Whether a `SignInRequired` from a request started at `sign_in_gen`
    /// still means what it says.
    fn sign_in_is_current(&self, sign_in_gen: u64) -> bool {
        sign_in_gen == self.sign_in_gen.get()
    }

    fn selected_device(&self) -> Option<Device> {
        let id = self.selected.borrow().clone()?;
        self.devices.borrow().iter().find(|d| d.id == id).cloned()
    }

    fn install_actions(self: &Rc<Self>) {
        let add = |name: &str, run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(this) = weak.upgrade() {
                    run(&this);
                }
            });
            self.window.add_action(&action);
        };
        add("refresh", |this| {
            *this.last_error.borrow_mut() = None;
            this.refresh(true);
        });
        add("play-sound", Self::play_sound);
        add("lost-mode", Self::ask_lost_mode);
        self.update_actions();
    }

    fn set_action_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
            action.set_enabled(enabled);
        }
    }

    fn update_actions(&self) {
        let d = self.selected_device().filter(|_| !self.acting.get());
        self.set_action_enabled("play-sound", d.as_ref().is_some_and(|d| d.can_play_sound));
        self.set_action_enabled(
            "lost-mode",
            d.as_ref().is_some_and(|d| d.can_lost_mode && !d.lost_mode_enabled),
        );
        self.set_action_enabled("refresh", !self.busy.get());
    }

    /// Ticks every [`REFRESH_SECS`]; refreshes only while the window is
    /// shown and not suspended (minimised, on another workspace), and
    /// catches up as soon as it comes back.
    fn start_refresh_loop(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(REFRESH_SECS, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if this.window.is_visible() && !this.window.is_suspended() {
                this.refresh(false);
            }
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        self.window.connect_suspended_notify(move |win| {
            let Some(this) = weak.upgrade() else { return };
            let stale = this
                .last_refresh
                .get()
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(REFRESH_SECS.into()));
            if !win.is_suspended() && stale {
                this.refresh(false);
            }
        });
    }

    /// Fetches devices on a worker thread, stores moved positions in the
    /// history, and updates the list and map. `locate` asks every device to
    /// report its position: only on first load and when the user asks, not
    /// on timer ticks, so the devices are not woken every minute.
    /// While one is in flight, the next is queued (a queued `locate` wins).
    pub fn refresh(self: &Rc<Self>, locate: bool) {
        if self.busy.replace(true) {
            let queued = self.refresh_queued.get().unwrap_or(false);
            self.refresh_queued.set(Some(queued || locate));
            return;
        }
        self.update_actions();
        let (client, history) = (self.client.clone(), self.history.clone());
        let sign_in_gen = self.sign_in_gen.get();
        let weak = Rc::downgrade(self);
        background(
            move || {
                let devices = client.lock().refresh(locate)?;
                let mut history = lock(&history);
                if let Some(h) = history.get_or_open(History::open_default)
                    && let Err(e) = h.record_devices(&devices, icloud_session::time::now_ms() / 1000)
                {
                    eprintln!("icloud-findmy: could not save history: {e}");
                }
                // The devices as heard of now, for `devices --cached` and the bar widget's card.
                if let Some(path) = icloud_findmy::seen::default_path()
                    && let Err(e) = icloud_findmy::seen::save(&path, &devices, icloud_session::time::now_ms() / 1000)
                {
                    eprintln!("icloud-findmy: could not save the devices: {e}");
                }
                Ok::<_, findme::Error>(devices)
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                this.busy.set(false);
                this.last_refresh.set(Some(Instant::now()));
                match result {
                    Ok(Ok(devices)) => this.show_devices(devices),
                    // Started before the latest sign-in; the refresh queued
                    // by the sign-in answers for the new session.
                    Ok(Err(e)) if (e.is_sign_in() || e.is_find_my_auth()) && !this.sign_in_is_current(sign_in_gen) => {}
                    Ok(Err(e)) if e.is_sign_in() => {
                        this.banner.show();
                        if this.devices.borrow().is_empty() {
                            this.list.set_placeholder(|| {
                                (tr("Sign in required"), tr("Sign in to iCloud with the button above."))
                            });
                        }
                    }
                    Ok(Err(e)) if e.is_find_my_auth() => {
                        this.banner.show_find_my();
                        if this.devices.borrow().is_empty() {
                            this.list.set_placeholder(|| {
                                (
                                    tr("Find My needs your Apple password"),
                                    tr("Enter it with the button above."),
                                )
                            });
                        }
                    }
                    Ok(Err(e)) => this.show_error(&e.to_string()),
                    Err(e) => this.show_error(&e),
                }
                this.update_actions();
                if let Some(locate) = this.refresh_queued.take() {
                    this.refresh(locate);
                }
            },
        );
    }

    /// Toasts an error once, not on every 60 s tick while it persists. The
    /// message is the library's, in English.
    fn show_error(&self, msg: &str) {
        if self.devices.borrow().is_empty() {
            let detail = msg.to_owned();
            self.list
                .set_placeholder(move || (tr("Could not load devices"), detail.clone()));
        }
        if self.last_error.borrow().as_deref() != Some(msg) {
            self.toast(msg);
            *self.last_error.borrow_mut() = Some(msg.to_string());
        }
    }

    fn show_devices(self: &Rc<Self>, mut devices: Vec<Device>) {
        self.banner.hide();
        // Lost Mode this app turned on shows as on until Apple reports it,
        // so a refresh that started earlier does not re-offer it.
        {
            let mut sent = self.lost_sent.borrow_mut();
            for d in &mut devices {
                if d.lost_mode_enabled {
                    sent.remove(&d.id);
                } else if sent.contains(&d.id) {
                    d.lost_mode_enabled = true;
                }
            }
        }
        *self.last_error.borrow_mut() = None;
        if devices.is_empty() {
            self.list
                .set_placeholder(|| (tr("No devices"), tr("Find My has no devices for this Apple ID.")));
        }
        // Keep the selection even if the device left the list (it shows as
        // unavailable, and comes back if the device does); with nothing
        // selected yet, pick the first located device.
        if let Some(asked) = self.asked.take().filter(|id| devices.iter().any(|d| &d.id == id)) {
            *self.selected.borrow_mut() = Some(asked);
        }
        let kept = self.selected.borrow().clone();
        let vanished = kept.as_ref().is_some_and(|id| {
            self.devices.borrow().iter().any(|d| &d.id == id) && !devices.iter().any(|d| &d.id == id)
        });
        let selected = kept.or_else(|| devices.iter().find(|d| d.location.is_some()).map(|d| d.id.clone()));
        *self.selected.borrow_mut() = selected.clone();
        self.list.set_devices(&devices, selected.as_deref());
        self.map.set_devices(&devices, selected.as_deref());
        *self.devices.borrow_mut() = devices;

        match (self.selected_device(), selected) {
            (Some(d), _) => {
                self.show_selected(&d);
                if !self.centered.get()
                    && let Some(fix) = d.location
                {
                    self.centered.set(true);
                    self.map.show_initial(&fix);
                }
                self.load_trail_if_needed(&d);
            }
            (None, Some(_)) => {
                self.show_subtitle();
                self.clear_trail();
                if vanished {
                    let name = self.selected_name.borrow().clone();
                    self.toast(&tr!("{} is no longer in Find My", name));
                }
            }
            (None, None) => {
                self.show_subtitle();
                self.clear_trail();
            }
        }
        self.update_actions();
    }

    /// Names the selected device in the header, and remembers the name in
    /// case the device later leaves the list.
    fn show_selected(&self, d: &Device) {
        self.selected_name.replace(d.name.clone());
        self.show_subtitle();
    }

    /// The header's subtitle: the selected device's name, said to be
    /// unavailable while it is not in the list, or nothing.
    fn show_subtitle(&self) {
        let subtitle = match (self.selected_device(), self.selected.borrow().is_some()) {
            (Some(d), _) => d.name,
            (None, true) => tr!("{} (unavailable)", self.selected_name.borrow()),
            (None, false) => String::new(),
        };
        self.title.set_subtitle(&subtitle);
    }

    /// Selects a device (from the list, by mouse or keyboard, or a marker):
    /// highlight, center, trail.
    fn select(self: &Rc<Self>, id: &str) {
        *self.selected.borrow_mut() = Some(id.to_string());
        self.list.select(id);
        self.map.set_selected(Some(id));
        let Some(d) = self.selected_device() else {
            return;
        };
        self.show_selected(&d);
        match d.location {
            Some(fix) => self.map.center_on(&fix),
            None => self.toast(&tr!("No location for {}", d.name)),
        }
        self.load_trail_if_needed(&d);
        self.update_actions();
    }

    /// `icloud findmy open ID`: the device selected, as a click on its row
    /// selects it. Before the first answer the list is empty: the id is
    /// kept, and the devices that arrive are shown with it selected and the
    /// map on it ([`Window::show_devices`]). One no device has selects
    /// nothing.
    pub fn show_device(self: &Rc<Self>, id: &str) {
        if self.devices.borrow().iter().any(|d| d.id == id) {
            self.select(id);
        } else if self.devices.borrow().is_empty() {
            *self.asked.borrow_mut() = Some(id.to_owned());
        }
    }

    /// A list row was clicked or had Enter pressed: it is already selected
    /// (row selection comes first), so re-center on it and, when the sidebar
    /// covers the map, get it out of the way.
    fn activate(&self, id: &str) {
        if self.selected.borrow().as_deref() != Some(id) {
            return;
        }
        if let Some(fix) = self.selected_device().and_then(|d| d.location) {
            self.map.center_on(&fix);
        }
        self.hide_sidebar_if_overlaid();
    }

    fn hide_sidebar_if_overlaid(&self) {
        if self.split.is_collapsed() {
            self.split.set_show_sidebar(false);
        }
    }

    /// Loads the trail when it would differ from the one shown: another
    /// device, a new fix (which the refresh just stored), or a trail loaded
    /// [`TRAIL_RELOAD`] ago (the 24 h window has moved). Not on every tick.
    fn load_trail_if_needed(self: &Rc<Self>, device: &Device) {
        let shown = self
            .trail_shown
            .borrow()
            .as_ref()
            .is_some_and(|t| t.id == device.id && t.fix == device.location && t.at.elapsed() < TRAIL_RELOAD);
        if !shown {
            *self.trail_shown.borrow_mut() = Some(TrailShown {
                id: device.id.clone(),
                fix: device.location,
                at: Instant::now(),
            });
            self.load_trail(device);
        }
    }

    fn clear_trail(&self) {
        self.trail_shown.take();
        self.map.clear_trail();
    }

    fn load_trail(self: &Rc<Self>, device: &Device) {
        let (history, id) = (self.history.clone(), device.id.clone());
        let since = icloud_session::time::now_ms() / 1000 - TRAIL_SECS;
        let weak = Rc::downgrade(self);
        let for_id = id.clone();
        background(
            move || -> Vec<Point> {
                let history = lock(&history);
                history.get().and_then(|h| h.trail(&id, since).ok()).unwrap_or_default()
            },
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                // The user may have picked another device meanwhile.
                if this.selected.borrow().as_deref() != Some(for_id.as_str()) {
                    return;
                }
                let Some(device) = this.selected_device() else {
                    // It left the list meanwhile.
                    this.clear_trail();
                    return;
                };
                let current = device.location;
                match result {
                    Ok(points) if points.len() + usize::from(current.is_some()) >= 2 => {
                        this.map.set_trail(&points, current.as_ref());
                    }
                    _ => this.map.clear_trail(),
                }
            },
        );
    }

    /// Marks a device action in flight, disabling Play Sound and Lost Mode
    /// until [`Self::end_action`]. False if one already is.
    fn begin_action(&self) -> bool {
        if self.acting.replace(true) {
            return false;
        }
        self.update_actions();
        true
    }

    fn end_action(&self) {
        self.acting.set(false);
        self.update_actions();
    }

    fn play_sound(self: &Rc<Self>) {
        let Some(device) = self.selected_device() else {
            return;
        };
        if !self.begin_action() {
            return;
        }
        let client = self.client.clone();
        let sign_in_gen = self.sign_in_gen.get();
        let weak = Rc::downgrade(self);
        let name = device.name.clone();
        background(
            move || client.lock().play_sound(&device),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                this.end_action();
                match result {
                    Ok(Ok(())) => this.toast(&tr!("Playing a sound on {}", name)),
                    Ok(Err(e)) => this.action_failed(e, sign_in_gen),
                    Err(e) => this.toast(&e),
                }
            },
        );
    }

    /// A device action (Play Sound, Lost Mode) failed: a lapsed sign-in or
    /// Find My authorization shows its banner, unless it was renewed since
    /// the request started; anything else is a toast.
    fn action_failed(&self, e: findme::Error, sign_in_gen: u64) {
        match (
            e.is_sign_in(),
            e.is_find_my_auth(),
            self.sign_in_is_current(sign_in_gen),
        ) {
            (true, _, false) => self.toast(&tr("Signed in again: try once more")),
            (true, _, true) => self.banner.show(),
            (_, true, false) => self.toast(&tr("Find My was authorized again: try once more")),
            (_, true, true) => self.banner.show_find_my(),
            _ => self.toast(&e.to_string()),
        }
    }

    fn ask_lost_mode(self: &Rc<Self>) {
        let Some(device) = self.selected_device() else {
            return;
        };
        if self.acting.get() {
            return;
        }
        let dialog = omui::Dialog::new(Some(""), Some(""));
        // In the language of the moment, as long as it is open.
        let name = device.name.clone();
        dialog.bind(move |dialog| dialog.set_heading(&tr!("Turn On Lost Mode for {}?", name)));
        dialog
            .set_body_translated("The device locks and shows your message, with a button to call the number you give.");
        let fields = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let (phone_row, phone) = omui::entry_row(&tr("Phone number"), "");
        phone.set_input_purpose(gtk::InputPurpose::Phone);
        // The message the locked device shows, in the user's language: it is
        // theirs to change before it is sent.
        let (message_row, message) = omui::entry_row(&tr("Message"), &tr("This device has been lost. Please call me."));
        fields.append(&phone_row.widget);
        fields.append(&message_row.widget);
        dialog.set_extra_child(Some(fields.upcast_ref()));
        // As wide as the message field needs for the default message, which
        // omui's 420-pixel width for a dialog with a heading would cut off.
        dialog.set_content_size(374, -1);
        dialog.add_response("cancel", "");
        dialog.set_response_translated("cancel", "_Cancel");
        dialog.add_response("lost", "");
        dialog.set_response_translated("lost", "_Turn On");
        dialog.set_response_appearance("lost", omui::Appearance::Destructive);
        dialog.set_default_response("cancel");
        dialog.set_close_response("cancel");
        // Escape, the close button or the window closing under it turn
        // nothing on: only "lost" acts, any other answer is a dismissal.
        // Both are needed, as on the command line: a locked device with
        // nothing to say or no number to call helps nobody.
        let complete = {
            let (dialog, phone, message) = (dialog.downgrade(), phone.downgrade(), message.downgrade());
            move || {
                if let (Some(dialog), Some(phone), Some(message)) =
                    (dialog.upgrade(), phone.upgrade(), message.upgrade())
                {
                    let filled = !phone.text().trim().is_empty() && !message.text().trim().is_empty();
                    dialog.set_response_enabled("lost", filled);
                }
            }
        };
        complete();
        phone.connect_changed({
            let complete = complete.clone();
            move |_| complete()
        });
        message.connect_changed(move |_| complete());

        let weak = Rc::downgrade(self);
        dialog.connect_response(move |_, response| {
            let Some(this) = weak.upgrade() else { return };
            if response == "lost" {
                let (phone, message) = (phone.text().to_string(), message.text().to_string());
                this.lost_mode(device.clone(), phone, message);
            }
        });
        dialog.present(&self.window);
    }

    fn lost_mode(self: &Rc<Self>, device: Device, phone: String, message: String) {
        if !self.begin_action() {
            return;
        }
        let client = self.client.clone();
        let sign_in_gen = self.sign_in_gen.get();
        let weak = Rc::downgrade(self);
        let (id, name) = (device.id.clone(), device.name.clone());
        background(
            move || client.lock().lost_mode(&device, phone.trim(), message.trim()),
            move |result| {
                let Some(this) = weak.upgrade() else { return };
                this.acting.set(false);
                match result {
                    Ok(Ok(())) => {
                        this.toast(&tr!("Lost Mode is on for {}", name));
                        this.lost_mode_sent(&id);
                        this.refresh(false);
                    }
                    Ok(Err(e)) => this.action_failed(e, sign_in_gen),
                    Err(e) => this.toast(&e),
                }
                this.update_actions();
            },
        );
    }

    /// Lost Mode was turned on: show it right away rather than waiting for
    /// Apple to report it.
    fn lost_mode_sent(&self, id: &str) {
        self.lost_sent.borrow_mut().insert(id.to_string());
        let devices = {
            let mut devices = self.devices.borrow_mut();
            if let Some(d) = devices.iter_mut().find(|d| d.id == id) {
                d.lost_mode_enabled = true;
            }
            devices.clone()
        };
        let selected = self.selected.borrow().clone();
        self.list.set_devices(&devices, selected.as_deref());
    }
}

fn build(app: &gtk::Application, list: Rc<DeviceList>, map: Rc<DeviceMap>, banner: SignInBanner) -> Window {
    let title = omui::Title::new("Find My", "");
    let header = omui::header(Some(title.widget.upcast_ref()));

    let sidebar_toggle = gtk::ToggleButton::builder()
        .icon_name(name::SIDEBAR)
        .css_classes(["header-action"])
        .build();
    i18n::bind_tooltip(&sidebar_toggle, "Devices");
    header.pack_start(&sidebar_toggle);
    let refresh = omui::icon_button(name::REFRESH, "");
    i18n::bind_tooltip(&refresh, "Refresh (Ctrl+R)");
    refresh.set_action_name(Some("win.refresh"));
    header.pack_start(&refresh);

    let actions = gio::Menu::new();
    let actions_button = omui::icon_menu_button(name::MORE, "", &actions);
    i18n::bind_tooltip(&actions_button, "Device Actions");
    // A menu model is no widget to bind: its items are put in anew on each
    // switch of language, as long as the button lives.
    i18n::bind(&actions_button, move |_| {
        actions.remove_all();
        actions.append(Some(&tr("Play Sound")), Some("win.play-sound"));
        actions.append(Some(&tr("Lost Mode…")), Some("win.lost-mode"));
        icloud_app_ui::append_version(&actions);
    });
    header.pack_end(&actions_button);

    let split = omui::Split::new(&list.widget, &map.widget, (260, 340), Some(640));
    // As libadwaita's overlay split did: the sidebar goes away as the window
    // narrows, so it opens on the map, and comes back as it widens; its
    // button follows.
    let collapsed = Cell::new(false);
    split.connect_changed({
        let toggle = sidebar_toggle.downgrade();
        move |split| {
            if collapsed.replace(split.is_collapsed()) != split.is_collapsed() {
                split.set_show_sidebar(!split.is_collapsed());
            }
            if let Some(toggle) = toggle.upgrade() {
                toggle.set_active(split.shows_sidebar());
            }
        }
    });
    sidebar_toggle.set_active(split.shows_sidebar());
    sidebar_toggle.connect_toggled({
        let split = split.downgrade();
        move |toggle| {
            if let Some(split) = split.upgrade() {
                split.set_show_sidebar(toggle.is_active());
            }
        }
    });

    // The header in the content rather than the window's title bar, so that
    // the keyboard reaches it first, before the sidebar and the map.
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&header);
    body.append(&banner.widget);
    split.widget.set_vexpand(true);
    body.append(&split.widget);

    // "Find My" is Apple's name for the service, not translated.
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Find My")
        .icon_name(super::NAME)
        .default_width(1100)
        .default_height(720)
        .width_request(360)
        .height_request(320)
        .build();
    omui::claim_titlebar(&window);
    let shell = omui::Shell::new(&window, &body);
    // Ctrl+W closes the window, Ctrl+Q every window (there is one): nothing
    // in it is unsaved, and work on its way holds the application.
    omui::quit_keys(&window);
    shortcuts().install(&window, false);

    Window {
        window,
        shell,
        title,
        split,
        banner,
        list,
        map,
        client: Arc::default(),
        history: Arc::default(),
        devices: RefCell::default(),
        selected: RefCell::default(),
        asked: RefCell::default(),
        selected_name: RefCell::default(),
        busy: Cell::new(false),
        refresh_queued: Cell::new(None),
        acting: Cell::new(false),
        sign_in_gen: Cell::new(0),
        lost_sent: RefCell::default(),
        last_refresh: Cell::new(None),
        last_error: RefCell::default(),
        centered: Cell::new(false),
        trail_shown: RefCell::default(),
    }
}

/// Every key of the window, for its overlay (`?` and F1) and the README's
/// table. A key's name is not translated.
fn shortcuts() -> omui::ShortcutOverlay {
    omui::ShortcutOverlay::new(|| {
        vec![
            omui::ShortcutSection::new(
                &tr("Devices"),
                &[
                    ("Up / Down", &tr("Select the previous or next device")),
                    ("Enter", &tr("Center the map on the selected device")),
                    ("Ctrl+R / F5", &tr("Refresh, asking the devices for a fresh position")),
                ],
            ),
            omui::ShortcutSection::new(
                &tr("General"),
                &[
                    ("? / F1", &tr("Show or hide the shortcuts")),
                    ("Ctrl+W", &tr("Close the window")),
                    ("Ctrl+Q", &tr("Quit")),
                ],
            ),
        ]
    })
}

/// Over omui's stylesheet: the map's device badges (a round badge with the
/// model icon, the selected one in the accent colour); a device's row icon in
/// the accent colour unless it is offline, and its battery and Lost Mode icons
/// in their state's colour, which omui's rows all draw dim; and the map's scale
/// and attribution, whose own stylesheet backs them with Adwaita's
/// @theme_bg_color, which omui's theme does not define, leaving them bare and
/// unreadable on the tiles (the attribution is the tiles' licence term). A
/// badge's shadow is the one colour of its own: it darkens the map's tiles,
/// which are OpenStreetMap's colours whatever the theme.
pub const CSS: &str = "\
.device-marker {
  padding: 7px;
  border-radius: 999px;
  background-color: alpha(@om_elevated, 0.92);
  color: @om_text;
  box-shadow: 0 4px 16px alpha(@om_shadow, 0.85);
}
.device-marker.selected { padding: 9px; background-color: @om_accent; color: @om_accent_fg; }
.device-marker.stale { opacity: 0.6; }
row.om-row .row-side > image.error { color: @om_danger; }
row.om-row .row-side > image.warning { color: @om_warning; }
row.om-row .row-side > image.device { color: @om_accent; }
row.om-row .row-side > image.device.dim-label { color: @om_dim_text; }
map-scale label, map-license label {
  background-color: alpha(@om_elevated, 0.88);
  color: @om_text;
  padding: 3px 6px;
}
map-scale label { border: 2px solid alpha(@om_text, 0.45); border-top: none; }
map-license label { font-size: x-small; border-radius: var(--om-radius-small); }
map-scale, map-license { margin: 6px; }
";
