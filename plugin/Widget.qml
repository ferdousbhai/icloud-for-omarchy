// iCloud in the bar: a cloud that is lit when the sign-in has to be made again or reminders are due today
// (with their count beside it), plain while all is well, and dimmed where iCloud for Omarchy is not installed or
// nobody has signed in. A click drops a card (Card.qml) that says the same in a line, then the reminders due today,
// each with a box that completes it, the devices Find My last heard of, the notes changed last, the newest
// photos, and a row for each app that is installed, with a dot for its health and a fact beside a green one.
// Without the `icloud` command the card says so, and its button opens the install page in the browser.
//
// Where it reads from, none of it over the network:
//   - $XDG_RUNTIME_DIR/icloud/session.json, which icloud-sessiond writes whenever the sign-in changes, and
//     reminders.json, which Reminders' timer writes each minute. Both are watched, never polled.
//   - `icloud auth --quiet status` once as the widget starts, and when the card opens while no
//     session.json has been read: the file goes with the login session, and a daemon before 0.15.0 writes none.
//   - each time the card opens, and at no other time, what the apps keep on this computer: `icloud drive`,
//     `icloud photos` and `icloud notes` `--quiet status`, `icloud findmy --quiet list --cached` (the devices
//     as Find My last heard of them, no device woken), `icloud notes --quiet list --limit 3` and
//     `icloud photos --quiet list --limit 5`. None is shown in the bar.
// What goes to iCloud, and only because of the card:
//   - a click on a due reminder's box: `icloud reminders edit ID --done`, and `--undone` for the Undo that follows;
//   - a thumbnail one of the five newest photos lacks: `icloud photos export --thumb ID`, once for an item, in a round
//     that starts as the card opens and no sooner than ten minutes after the last one, and never while the
//     sign-in is not known to be made. When that round started and what it asked for is the one thing the
//     widget writes: widget-thumbs.json, beside the two files above.
// No timer here repeats. Everything read is taken as untrusted. It is bounded where it is read: no answer and no
// file reaches the shell beyond 64 KiB, as each comes through `head`, which stops there. Then numbers are clamped,
// names and titles are cut to a line and shown as plain text, an id is used only if it is written as its app's ids
// are, a picture only if it is a file of Photos' own preview cache, and nothing read is ever part of a command line:
// an id is one argument of a program started without a shell.
//
// The card shows reminders' and notes' titles, devices' names and batteries, and photos' previews. Never a
// note's text, a place or a file's name.
import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

BarWidget {
  id: root
  moduleName: "ferdousbhai.icloud"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // Where the status files are; a preview of the widget points it elsewhere.
  property string folder: Quickshell.env("XDG_RUNTIME_DIR") + "/icloud"
  // Reminders' timer writes each minute: a file this old, in seconds, was left by a timer that stopped.
  readonly property int oldAfter: 300
  // What the card names of the reminders at most, and how long a title may be.
  readonly property int titlesShown: 5
  readonly property int titleLength: 80
  // The devices, notes and photos the card shows at most, and how long a device's name may be.
  readonly property int devicesShown: 5
  readonly property int notesShown: 3
  readonly property int photosShown: 5
  readonly property int nameLength: 40
  // A round of thumbnails is fetched no sooner than this many seconds after the last one.
  readonly property int thumbsEvery: 600
  // How long the line under the reminders says what a box did, with its Undo, in milliseconds.
  property int receiptFor: 6000
  // The most a status command may print, or a status file hold, and still be read.
  readonly property int answerLength: 65536
  // What `head` passes on of an answer or a file: one byte past the most read, so that one too long is still
  // known for one. The shell never holds more of either, however much a program prints or a file holds.
  readonly property string answerCap: String(root.answerLength + 1)
  // A command of the apps', with the fixed arguments it is given below (never anything read), its output cut by
  // `head` on the way.
  function capped(args) { return ["sh", "-c", 'cap=$1; shift; "$@" | head -c "$cap"', "sh", root.answerCap].concat(args) }
  // A status file read by `head`, as much of it as an answer.
  function capRead(name) { return ["sh", "-c", 'exec head -c "$1" -- "$2" 2>/dev/null', "sh", root.answerCap, root.folder + "/" + name] }
  // The status files are watched by FileView and read by `head`. A FileView whose path is set while its preload is
  // on reads the whole file: so their paths are set only once the widget is made, with preload off, and then they
  // watch, write (widget-thumbs.json) and read nothing.
  property bool made: false
  Component.onCompleted: root.made = true
  // A file is read again once a read under way has ended, so a change it began too early for is not missed.
  function reread(reader) { if (reader.running) reader.again = true; else reader.running = true }
  function readEnded(reader) { if (reader.again) { reader.again = false; Qt.callLater(function() { reader.running = true }) } }
  // iCloud Drive syncs every half minute: a last sync older than this, in seconds, is one still under way.
  readonly property int driveBehind: 120
  // Warn in the bar when a 30-day sign-in is within this many seconds of running out (3 days).
  readonly property int warnBefore: 3 * 86400

  // The time, in whole Unix seconds, as of the last thing that happened here: a file read, an answer, the card opening.
  // Quantised to whole seconds so a burst of process replies within the same second does not re-evaluate every binding.
  property real now: Math.floor(Date.now() / 1000)
  function tick() {
    var t = Math.floor(Date.now() / 1000)
    if (t !== root.now) root.now = t
  }

  function object(text) {
    var said = {}
    if (String(text).length <= root.answerLength) {
      try { said = JSON.parse(text) } catch (e) { said = {} }
    }
    return said && typeof said === "object" && !Array.isArray(said) ? said : {}
  }
  function count(value) {
    var n = Math.floor(Number(value))
    return n > 0 ? Math.min(n, 9999) : 0
  }
  function seconds(value) {
    var n = Number(value)
    return n > 0 && n < 1e11 ? n : 0
  }
  // An answer that is a list: [] for anything else, or one too long to be read.
  function listed(text) {
    var said = []
    if (String(text).length <= root.answerLength) {
      try { said = JSON.parse(text) } catch (e) { said = [] }
    }
    return Array.isArray(said) ? said : []
  }
  // How many of something an app holds, for the fact beside its dot: -1 when it does not say.
  function amount(value) {
    var n = Math.floor(Number(value))
    return typeof value === "number" && n >= 0 ? Math.min(n, 99999999) : -1
  }
  // Any text as one line of at most so many characters.
  function line(text, length) {
    return typeof text === "string" ? text.replace(/\s+/g, " ").trim().slice(0, length) : ""
  }

  // ---- ids ----------------------------------------------------------------------------------------------------

  // An id is used only if it is written as its app writes one, which open.sh checks again. Each is then one
  // argument of a program, never part of a line a shell reads.
  function reminderId(id) { return typeof id === "string" && /^[A-Za-z0-9_][A-Za-z0-9_-]{0,63}$/.test(id) }
  function deviceId(id) { return typeof id === "string" && /^[A-Za-z0-9+\/=_~.:][A-Za-z0-9+\/=_~.:-]{0,255}$/.test(id) }
  function photoId(id) { return typeof id === "string" && /^[A-Za-z0-9+\/=_~.:][A-Za-z0-9+\/=_~.:-]{0,127}$/.test(id) }
  // A note's is its path in the vault: no step up or hidden, one line, and no option.
  function noteId(id) {
    return typeof id === "string" && id.length > 3 && id.length <= 1024 && /\.md$/i.test(id) && id[0] !== "-"
      && !/[\u0000-\u001f\u007f]/.test(id) && id.split("/").every(function(step) { return step !== "" && step[0] !== "." })
  }

  // ---- what is installed ------------------------------------------------------------------------------------

  // The command line and the apps, by the fixed word each goes by here (its package's name); the packages are
  // separate, and any of them may be missing. `icloud` is there when its command is; an app with a window when
  // the window's command is (/usr/bin/icloud-<app>-app); iCloud Drive, which has none, when systemd knows its service.
  readonly property var tools: ["icloud", "icloud-reminders", "icloud-calendar", "icloud-drive", "icloud-photos", "icloud-notes", "icloud-findmy"]
  property var installed: []
  // An app is asked through `icloud`, which every app's package brings: without it, no app is had here.
  function has(tool) { return installed.indexOf(tool) >= 0 && installed.indexOf("icloud") >= 0 }
  readonly property bool missing: !has("icloud")

  // A watch tells of a file arriving only in a folder that is there as the watch is set, and the daemon makes
  // the folder with its first line: so it is made here first. The same run says which of the apps are
  // installed. It runs as the widget starts and each time the card opens, never on a timer.
  property var lookup: ["sh", "-c", 'mkdir -p -m 700 "$1"; shift; for tool in "$@"; do case $tool in icloud) command -v icloud >/dev/null 2>&1 && echo icloud ;; icloud-drive) systemctl --user cat icloud-drive.service >/dev/null 2>&1 && echo icloud-drive ;; *) command -v "$tool-app" >/dev/null 2>&1 && echo "$tool" ;; esac; done; true', "sh", root.folder].concat(root.tools)
  property bool started: false
  function look() { looking.running = true }
  Process {
    id: looking
    running: true
    command: root.lookup
    stdout: StdioCollector {
      onStreamFinished: {
        var next = String(text).split("\n").filter(function(tool) { return root.tools.indexOf(tool) >= 0 })
        if (next.length !== root.installed.length || next.some(function(tool, i) { return root.installed[i] !== tool })) {
          root.installed = next
        }
      }
    }
    onExited: {
      // Set again now that the folder is there, the watches tell of a file arriving in it; nothing is read.
      sessionWatch.reload()
      remindersWatch.reload()
      root.reread(sessionRead)
      root.reread(remindersRead)
      root.tick()
      // The sign-in is asked for once at the start; after that, only while no file tells of it.
      if (root.has("icloud") && (!root.started || !root.sessionFromFile)) asking.running = true
      root.started = true
      if (root.popupOpen) root.askApps()
    }
  }

  // ---- the sign-in ------------------------------------------------------------------------------------------

  // { known, signedIn, signingIn, expiresAt, ended }: ended is a sign-in that stopped without the owner
  // asking (Apple ended it, the keyring lost it), which is the one to make again.
  property var session: ({ known: false })
  property bool sessionFromFile: false
  function sessionSaid(said, fromFile) {
    var wasFromFile = root.sessionFromFile
    if (typeof said.signed_in !== "boolean") {
      if (fromFile) root.sessionFromFile = false
      // No file is no news: what the command said stands.
      if (fromFile && !wasFromFile) return
      root.session = { known: false }
      expiry.stop()
      // A file that went, or no longer reads: the daemon is asked instead.
      if (fromFile && root.has("icloud")) asking.running = true
      return
    }
    var reason = typeof said.sign_out_reason === "string" ? said.sign_out_reason : ""
    root.sessionFromFile = fromFile
    root.session = {
      known: true,
      signedIn: said.signed_in,
      signingIn: said.signing_in === true,
      expiresAt: root.seconds(said.expires_at),
      // The file says it outright; the command gives the reason, and one is the owner's own sign-out.
      ended: !said.signed_in && (said.signed_out === true || (reason !== "" && reason !== "Signed out of iCloud"))
    }
    root.arm()
  }
  // One timer, set for the next boundary where the bar changes: entering the 3-day warning window,
  // stepping down a day inside it, or running out.
  function arm() {
    root.tick()
    var left = root.session.known && root.session.signedIn && root.session.expiresAt > 0
      ? root.session.expiresAt - root.now : 0
    if (left > root.warnBefore) {
      expiry.interval = Math.min((left - root.warnBefore) * 1000 + 1000, 2000000000)
      expiry.restart()
    } else if (left > 0) {
      const days = Math.ceil(left / 86400)
      const wait = left - (days - 1) * 86400
      expiry.interval = Math.min(Math.max(wait, 0) * 1000 + 1000, 2000000000)
      expiry.restart()
    } else {
      expiry.stop()
    }
  }
  FileView {
    id: sessionWatch
    path: root.made ? root.folder + "/session.json" : ""
    preload: false
    watchChanges: true
    printErrors: false
    onFileChanged: root.reread(sessionRead)
  }
  // No file, or one that is no status: {} all the same.
  Process {
    id: sessionRead
    property bool again: false
    command: root.capRead("session.json")
    stdout: StdioCollector {
      onStreamFinished: root.sessionSaid(root.object(text), true)
    }
    onExited: root.readEnded(sessionRead)
  }
  Process {
    id: asking
    command: root.capped(["icloud", "auth", "--quiet", "status"])
    stdout: StdioCollector {
      onStreamFinished: if (!root.sessionFromFile) root.sessionSaid(root.object(text), false)
    }
  }
  Timer {
    id: expiry
    onTriggered: root.arm()
  }
  // The underlying session state, independent of whether a sign-in window is currently open.
  readonly property string sessionState: {
    if (!session.known) return "unknown"
    if (session.signedIn) {
      if (session.expiresAt > 0 && session.expiresAt <= now) return "again"
      if (session.expiresAt > 0 && session.expiresAt - now <= warnBefore) return "soon"
      return "in"
    }
    return session.ended ? "again" : "out"
  }
  // unknown, in, soon (within 3 days of running out), signing, again (to be made again: ended, or run out),
  // out (nobody signed in).
  readonly property string signIn: session.known && session.signingIn ? "signing" : sessionState
  readonly property bool signedInOk: sessionState === "in" || sessionState === "soon"

  // ---- Reminders --------------------------------------------------------------------------------------------

  // { at, due, open, items: [{ id, title }] } as the timer last wrote it (and `done` and `undone`, at once).
  property var reminders: ({})
  property bool remindersFresh: false
  function remindersSaid(said) {
    root.reminders = said
    root.settle(said)
    root.tick()
    var left = root.seconds(said.at) > 0 ? root.seconds(said.at) + root.oldAfter - root.now : 0
    root.remindersFresh = left > 0
    // Nothing tells of a timer that stopped, so the line's own age has to: one timer, set for the moment
    // this line goes old, which the next minute's line sets again long before it runs out.
    if (root.remindersFresh) {
      old.interval = Math.min(Math.ceil(left * 1000), 2000000000)
      old.restart()
    } else {
      old.stop()
    }
  }
  FileView {
    id: remindersWatch
    path: root.made ? root.folder + "/reminders.json" : ""
    preload: false
    watchChanges: true
    printErrors: false
    onFileChanged: root.reread(remindersRead)
  }
  Process {
    id: remindersRead
    property bool again: false
    command: root.capRead("reminders.json")
    stdout: StdioCollector {
      onStreamFinished: root.remindersSaid(root.object(text))
    }
    onExited: root.readEnded(remindersRead)
  }
  // Runs out only when no line came in time, and reads the file once more before believing that.
  Timer {
    id: old
    onTriggered: root.reread(remindersRead)
  }
  readonly property bool remindersKnown: remindersFresh && has("icloud-reminders")
  // What the file names of the due reminders: { id, title }, the id "" where it has none that `open` and
  // `done` take (a file of 0.15.5 or before, which named titles alone, and one written once the reminders left
  // iCloud): such a title opens the app, and has no box.
  readonly property var named: {
    var out = []
    var said = !remindersKnown ? [] : Array.isArray(reminders.items) ? reminders.items : Array.isArray(reminders.titles) ? reminders.titles : []
    for (let i = 0; i < said.length && i < 50 && out.length < titlesShown; i++) {
      const item = said[i]
      const whole = item && typeof item === "object"
      const title = root.line(whole ? item.title : item, titleLength)
      if (title !== "") out.push({ id: whole && root.reminderId(item.id) ? item.id : "", title: title })
    }
    return out
  }
  // The reminders a box completed here, by id: off the card at once, and until the file agrees. { id: 0 } while
  // `done` is being written, then { id: when it was (ms) }. From then on the file is the one to believe: one
  // that no longer names the reminder ends it, so that one naming it again later (reopened on another device, or
  // by `undone`) shows it; one written in a later second than `done` was, and naming it still, shows it at once;
  // and so does a file not written again that names it a few seconds on.
  property var ticked: ({})
  function settle(said) {
    var listed = Array.isArray(said.items) ? said.items : []
    var here = {}
    for (let i = 0; i < listed.length && i < 50; i++) {
      if (listed[i] && typeof listed[i] === "object" && typeof listed[i].id === "string") here[listed[i].id] = true
    }
    var next = {}
    var dropped = false
    for (const id in root.ticked) {
      const at = root.ticked[id]
      const again = at > 0 && here[id] === true && root.seconds(said.at) > Math.floor(at / 1000)
      if (again || (at > 0 && here[id] !== true)) dropped = true
      else next[id] = at
      // Its row is back: a line saying it is done would be untrue beside it.
      if (again && root.receipt && root.receipt.kind === "done" && root.receipt.id === id) {
        receiptGone.stop()
        root.receipt = null
      }
    }
    if (dropped) root.ticked = next
  }
  // The same for what no file dropped: one timer, run for the oldest of them.
  function sweep() {
    var next = {}
    var soonest = 0
    var dropped = false
    for (const id in root.ticked) {
      const at = root.ticked[id]
      if (at > 0 && Date.now() - at >= root.receiptFor) { dropped = true; continue }
      next[id] = at
      if (at > 0 && (soonest === 0 || at < soonest)) soonest = at
    }
    if (dropped) root.ticked = next
    if (soonest > 0) {
      swept.interval = Math.max(50, soonest + root.receiptFor - Date.now())
      swept.restart()
    }
  }
  Timer {
    id: swept
    onTriggered: root.sweep()
  }
  readonly property int tickedDue: named.filter(function(item) { return item.id !== "" && root.ticked[item.id] !== undefined }).length
  readonly property int due: remindersKnown ? Math.max(0, count(reminders.due) - tickedDue) : 0
  readonly property var dueItems: due > 0 ? named.filter(function(item) { return item.id === "" || root.ticked[item.id] === undefined }) : []
  readonly property int more: dueItems.length > 0 ? Math.max(0, due - dueItems.length) : 0
  // Every open reminder, due or not: -1 where the file does not say.
  readonly property int openReminders: {
    var n = remindersKnown ? amount(reminders.open) : -1
    return n < 0 ? -1 : Math.max(0, n - tickedDue)
  }

  // A box in the card completes its reminder: `icloud reminders edit ID --done`, one write to iCloud. The row goes
  // at once; the line under the reminders then says so for a few seconds, with the way back (`--undone`), or says
  // that it failed, and the row is back. One write at a time: a box clicked meanwhile does nothing.
  // { id, title, back }: what is being written now, back being the undo.
  property var ticking: null
  // { kind: "done" | "failed" | "unfailed", id, title }: what the line under the reminders says.
  property var receipt: null
  // at: 0 while it is being written, then the moment it was; -1 takes it off.
  function setTicked(id, at) {
    var next = Object.assign({}, root.ticked)
    if (at >= 0) next[id] = at
    else delete next[id]
    root.ticked = next
  }
  function complete(id, title) {
    if (!root.reminderId(id) || root.ticking || !root.has("icloud-reminders")) return
    receiptGone.stop()
    root.receipt = null
    root.setTicked(id, 0)
    root.ticking = { id: id, title: root.line(title, root.titleLength), back: false }
    ticker.running = true
  }
  function reopen() {
    if (!root.receipt || root.receipt.kind !== "done" || root.ticking) return
    receiptGone.stop()
    root.ticking = { id: root.receipt.id, title: root.receipt.title, back: true }
    root.receipt = null
    ticker.running = true
  }
  function written(worked) {
    var was = root.ticking
    if (!was) return
    root.ticking = null
    if (was.back) {
      // Reopened, the file names it again; not reopened, it is still completed, and the file still lacks it.
      root.setTicked(was.id, -1)
      root.receipt = worked ? null : { kind: "unfailed", id: was.id, title: was.title }
    } else if (worked) {
      // Written: from here the file says, as soon as one is read without it, or a few seconds on.
      root.setTicked(was.id, Date.now())
      root.settle(root.reminders)
      root.sweep()
      root.receipt = { kind: "done", id: was.id, title: was.title }
    } else {
      root.setTicked(was.id, -1)
      root.receipt = { kind: "failed", id: was.id, title: was.title }
    }
    if (root.receipt) receiptGone.restart()
  }
  Process {
    id: ticker
    command: ["icloud", "reminders", "--quiet", "edit", root.ticking ? root.ticking.id : "", root.ticking && root.ticking.back ? "--undone" : "--done"]
    onExited: function(exitCode) { root.written(exitCode === 0) }
    // One that could not be started ends without an exit.
    onRunningChanged: if (!running) Qt.callLater(function() { if (!ticker.running) root.written(false) })
  }
  // The line goes after a few seconds. What was kept off the card goes by the file (settle, sweep), whether
  // or not its line is still there: another box clicked meanwhile takes the line and leaves that as it is.
  Timer {
    id: receiptGone
    interval: root.receiptFor
    onTriggered: root.receipt = null
  }

  // ---- iCloud Drive, Photos, Notes and Find My, asked as the card opens ------------------------------------------

  property var drive: ({ asked: false })
  property var photos: ({ asked: false })
  // { asked, answered, left, cloned, tool, conflicts, problem, synced, held }: the vault is set up, its sync
  // engine is there, how many notes hold a conflict to settle, any problem the last sync left (its code alone),
  // when it last synced cleanly, and how many notes there are. Of the conflicts only the count is read.
  property var notes: ({ asked: false })
  // { devices: [{ id, name, battery, charging, online }], total, at }: the devices as Find My last heard of
  // them on this computer, and when that was. Nothing here asks Find My to ask Apple.
  property var findmy: ({ devices: [], total: 0, at: 0 })
  // [{ id, title, at }]: the notes changed last, from the vault's files.
  property var recentNotes: []
  // [{ id, thumb }]: the newest photos of the catalog, thumb the preview in Photos' cache or "".
  property var recentPhotos: []
  function askApps() {
    if (has("icloud-drive")) askingDrive.running = true
    if (has("icloud-photos")) { askingPhotos.running = true; listingPhotos.running = true }
    else root.recentPhotos = []
    if (has("icloud-notes")) { askingNotes.running = true; listingNotes.running = true }
    else root.recentNotes = []
    if (has("icloud-findmy")) askingFindmy.running = true
    else root.findmy = { devices: [], total: 0, at: 0 }
  }
  Process {
    id: askingFindmy
    command: root.capped(["icloud", "findmy", "--quiet", "list", "--cached"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.listed(text)
        var out = []
        var total = 0
        var at = 0
        for (let i = 0; i < said.length && i < 100; i++) {
          const d = said[i]
          const name = d && typeof d === "object" ? root.line(d.name, root.nameLength) : ""
          if (name === "") continue
          total++
          if (at === 0) at = root.seconds(d.as_of_unix)
          if (out.length >= root.devicesShown) continue
          const level = Math.round(Number(d.battery_percent))
          out.push({
            id: root.deviceId(d.id) ? d.id : "",
            name: name,
            battery: typeof d.battery_percent === "number" && level >= 0 && level <= 100 ? level : -1,
            charging: d.charging === true,
            online: d.online === true
          })
        }
        root.tick()
        root.findmy = { devices: out, total: total, at: at }
      }
    }
  }
  Process {
    id: listingNotes
    command: root.capped(["icloud", "notes", "--quiet", "list", "--limit", "3"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.listed(text)
        var out = []
        for (let i = 0; i < said.length && i < 20 && out.length < root.notesShown; i++) {
          const n = said[i]
          const title = n && typeof n === "object" ? root.line(n.title, root.titleLength) : ""
          if (title !== "") out.push({ id: root.noteId(n.path) ? n.path : "", title: title, at: root.seconds(Number(n.modified_ms) / 1000) })
        }
        root.tick()
        root.recentNotes = out
      }
    }
  }

  // Photos' own preview cache: a picture is drawn only from a file straight in it.
  readonly property string thumbsFolder: {
    var cache = String(Quickshell.env("XDG_CACHE_HOME") || "")
    if (cache[0] !== "/") cache = String(Quickshell.env("HOME") || "") + "/.cache"
    return cache + "/icloud-photos/thumbs/"
  }
  function thumbFile(path) {
    if (typeof path !== "string" || path.length > 1024 || path.indexOf(root.thumbsFolder) !== 0) return ""
    return /^[^\/.?#%\u0000-\u001f\u007f][^\/?#%\u0000-\u001f\u007f]{0,200}\.(jpg|jpeg|png)$/.test(path.slice(root.thumbsFolder.length)) ? path : ""
  }
  Process {
    id: listingPhotos
    command: root.capped(["icloud", "photos", "--quiet", "list", "--limit", "5"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.listed(text)
        var out = []
        // A Photos of 0.15.5 or before says of no item where its preview is: there is nothing to draw then,
        // and nothing to fetch that could be drawn, so there are no photos here.
        for (let i = 0; i < said.length && i < 20 && out.length < root.photosShown; i++) {
          const item = said[i]
          if (item && typeof item === "object" && root.photoId(item.id) && item.thumb_path !== undefined) out.push({ id: item.id, thumb: root.thumbFile(item.thumb_path) })
        }
        root.recentPhotos = out
        root.wantThumbs()
      }
    }
  }

  // The previews the newest photos lack come from iCloud, by Photos' own `thumb`: one item after another, each
  // asked for once and never again in this login, in a round that starts only as the card's photos are
  // read, no sooner than ten minutes after the last round started, and only while the sign-in is known to be
  // made and Photos has not left iCloud. Once a round is through the catalog is read once more, to draw them.
  // When the last round started and what was asked for are kept in a file beside the status files
  // (widget-thumbs.json: { at, tried: [id] }), so that a shell or a plugin loaded again starts no round early
  // and asks for nothing twice. It is read once, before any round, and taken as untrusted like any other.
  property real thumbsAt: 0
  property var thumbsTried: ({})
  property var thumbsWaiting: []
  property string thumbing: ""
  property bool thumbsRead: false
  function thumbsKept(said) {
    if (root.thumbsRead) return
    root.tick()
    // A time that is to come is no time a round started: it would put the next one off for good.
    var at = root.seconds(said.at)
    root.thumbsAt = at <= root.now ? at : root.now
    var tried = {}
    var listed = Array.isArray(said.tried) ? said.tried : []
    for (let i = 0, n = 0; i < listed.length && i < 2000 && n < 500; i++) {
      if (root.photoId(listed[i]) && tried[listed[i]] !== true) { tried[listed[i]] = true; n++ }
    }
    root.thumbsTried = tried
    root.thumbsRead = true
    root.wantThumbs()
  }
  // Written through FileView, which reads nothing here; read once as the widget starts, through `head`. A write
  // is done before setText returns, and so before the first preview is asked for.
  FileView {
    id: thumbsFile
    path: root.made ? root.folder + "/widget-thumbs.json" : ""
    preload: false
    printErrors: false
    blockWrites: true
  }
  Process {
    running: true
    command: root.capRead("widget-thumbs.json")
    stdout: StdioCollector {
      onStreamFinished: root.thumbsKept(root.object(text))
    }
  }
  function wantThumbs() {
    if (!root.thumbsRead) return
    if (!root.signedInOk || !root.has("icloud-photos") || !root.photos.asked || !root.photos.answered || root.photos.left) return
    root.tick()
    if (root.thumbing !== "" || root.now - root.thumbsAt < root.thumbsEvery) return
    var wanted = []
    var triedCount = Object.keys(root.thumbsTried).length
    for (let i = 0; i < root.recentPhotos.length; i++) {
      const item = root.recentPhotos[i]
      if (item.thumb === "" && root.thumbsTried[item.id] !== true && triedCount + wanted.length < 500) wanted.push(item.id)
    }
    if (wanted.length === 0) return
    for (let i = 0; i < wanted.length; i++) root.thumbsTried[wanted[i]] = true
    root.thumbsAt = root.now
    root.thumbsWaiting = wanted
    // Kept before the first is asked for: a shell that stops half way asks for none of them again.
    thumbsFile.setText(JSON.stringify({ at: root.thumbsAt, tried: Object.keys(root.thumbsTried) }))
    root.nextThumb()
  }
  function nextThumb() {
    if (root.thumbsWaiting.length === 0) {
      root.thumbing = ""
      if (root.has("icloud-photos")) listingPhotos.running = true
      return
    }
    root.thumbing = root.thumbsWaiting[0]
    root.thumbsWaiting = root.thumbsWaiting.slice(1)
    thumber.running = true
  }
  Process {
    id: thumber
    command: ["icloud", "photos", "--quiet", "export", "--thumb", root.thumbing]
    onRunningChanged: if (!running && root.thumbing !== "") Qt.callLater(function() { if (!thumber.running && root.thumbing !== "") root.nextThumb() })
  }
  Process {
    id: askingNotes
    command: root.capped(["icloud", "notes", "--quiet", "status"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.object(text)
        var flagged = said.flagged && typeof said.flagged === "object" ? said.flagged.conflict : null
        var problem = said.problem && typeof said.problem === "object" ? String(said.problem.code || "error") : ""
        var synced = typeof said.last_sync === "string" ? Date.parse(said.last_sync.slice(0, 40)) / 1000 : 0
        root.tick()
        root.notes = {
          asked: true,
          answered: typeof said.cloned === "boolean",
          left: said.left_icloud === true,
          cloned: said.cloned === true,
          tool: said.sync_tool !== false,
          conflicts: Array.isArray(flagged) ? root.count(flagged.length) : 0,
          problem: problem,
          synced: root.seconds(synced),
          held: root.amount(said.notes)
        }
      }
    }
  }
  Process {
    id: askingDrive
    command: root.capped(["icloud", "drive", "--quiet", "status"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.object(text)
        var problem = said.problem && typeof said.problem === "object" ? String(said.problem.code || "error") : ""
        var synced = typeof said.last_sync === "string" ? Date.parse(said.last_sync.slice(0, 40)) / 1000 : 0
        root.tick()
        root.drive = {
          asked: true,
          answered: said.sync === "on" || said.sync === "off",
          on: said.sync === "on",
          left: !!said.left,
          problem: problem,
          synced: root.seconds(synced),
          held: root.amount(said.files)
        }
      }
    }
  }
  Process {
    id: askingPhotos
    command: root.capped(["icloud", "photos", "--quiet", "status"])
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.object(text)
        root.tick()
        root.photos = {
          asked: true,
          answered: said.last_sync_unix !== undefined || said.signed_in !== undefined,
          left: !!said.left,
          synced: root.seconds(said.last_sync_unix),
          held: root.amount(said.assets)
        }
        root.wantThumbs()
      }
    }
  }

  // The widget's words, in the language picked in Omarchy and followed as it changes (i18n/en.json).
  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  // How long ago, in words: a moment, minutes, hours, days.
  function ago(then) {
    var seconds = Math.max(0, root.now - then)
    if (seconds < 90) return strings.t("ago.now")
    var n = Math.floor(seconds / 60)
    if (n < 60) return strings.tn("ago.minutes", n).arg(Commons.I18n.formatNumber(n))
    n = Math.floor(seconds / 3600)
    if (n < 48) return strings.tn("ago.hours", n).arg(Commons.I18n.formatNumber(n))
    n = Math.floor(seconds / 86400)
    return strings.tn("ago.days", n).arg(Commons.I18n.formatNumber(n))
  }
  readonly property string driveWords: {
    if (!drive.asked) return ""
    if (!drive.answered) return strings.t("problem")
    if (driveWaits) return strings.t("drive.waiting")
    if (drive.problem === "offline" || drive.problem === "network") return strings.t("drive.offline")
    if (drive.problem !== "") return strings.t("problem")
    if (!drive.on) return strings.t("drive.off")
    // In step is how it should be, and says nothing.
    return drive.synced > 0 && now - drive.synced < driveBehind ? "" : strings.t("drive.syncing")
  }
  // Held up by the sign-in, which the card's first line tells of.
  readonly property bool driveWaits: drive.problem === "sign_in_required" || drive.problem === "session_rejected"
  readonly property bool driveWrong: drive.asked && (!drive.answered || (!drive.left && !driveWaits && drive.problem !== "" && drive.problem !== "offline" && drive.problem !== "network"))
  readonly property string driveDot: !drive.asked ? ""
    : driveWrong || (!drive.on && !driveWaits && drive.problem === "") ? "red"
    : driveWords === "" ? "green" : "yellow"
  readonly property bool notesWaits: notes.problem === "sign_in_required" || notes.problem === "session_rejected"
  readonly property bool notesOffline: notes.problem === "offline" || notes.problem === "network"
  readonly property bool notesWrong: notes.asked && (!notes.answered || !notes.tool || (!notes.left && notes.cloned && !notesWaits && !notesOffline && notes.problem !== ""))
  readonly property string notesDot: !notes.asked ? ""
    : notesWrong || notes.conflicts > 0 ? "red"
    : !notes.cloned || notesWaits || notesOffline ? "yellow"
    : "green"
  readonly property string notesWords: {
    if (!notes.asked) return ""
    if (!notes.answered || !notes.tool) return strings.t("problem")
    if (!notes.cloned) return strings.t("notes.new")
    if (notesWrong) return strings.t("problem")
    if (notes.conflicts > 0) return strings.tn("notes.conflicts", notes.conflicts).arg(Commons.I18n.formatNumber(notes.conflicts))
    if (notesWaits) return strings.t("drive.waiting")
    if (notesOffline) return strings.t("drive.offline")
    return ""
  }
  readonly property string notesNote: notes.asked && notes.answered && !notes.left && notes.cloned && notes.synced > 0 && notes.problem !== ""
    ? strings.t("last synced").arg(ago(notes.synced)) : ""
  // Under it, while it is not syncing: when it last was in step.
  readonly property string driveNote: drive.asked && drive.answered && !drive.left && drive.synced > 0 && (drive.problem !== "" || !drive.on)
    ? strings.t("last synced").arg(ago(drive.synced)) : ""
  readonly property string photosWords: {
    if (!photos.asked) return ""
    if (!photos.answered) return strings.t("problem")
    // Photos syncs when it is opened: when that last was says nothing that wants a look.
    return photos.synced > 0 ? "" : strings.t("photos.never")
  }

  // ---- how it all stands ------------------------------------------------------------------------------------

  // none: `icloud` is not installed. out: nobody has signed in. unknown: the sign-in could not be asked.
  // again: the sign-in has to be made again. soon: the sign-in expires within 3 days. due: reminders are due
  // today. well: none of those.
  readonly property string standing: missing ? "none"
    : signIn === "again" ? "again"
    : signIn === "soon" ? "soon"
    : due > 0 ? "due"
    : signIn === "out" ? "out"
    : signIn === "unknown" ? "unknown"
    : "well"
  readonly property bool lit: standing === "again" || standing === "soon" || standing === "due"
  readonly property bool quiet: standing === "none" || standing === "out" || standing === "unknown"

  // The card's one line under its title, and the bar's tooltip: the sign-in first, when it wants something.
  // None without `icloud`: the card's own line says it is missing, and the tooltip the same.
  readonly property string summary: {
    if (missing) return ""
    var dueWords = due > 0 ? strings.tn("reminders.due", due).arg(Commons.I18n.formatNumber(due)) : ""
    var soonDays = signIn === "soon" ? Math.max(1, Math.ceil((session.expiresAt - now) / 86400)) : 0
    var first = signIn === "again" ? strings.t("summary.again")
      : signIn === "soon" ? strings.tn("summary.soon", soonDays).arg(Commons.I18n.formatNumber(soonDays))
      : signIn === "out" ? strings.t("summary.out")
      : signIn === "unknown" ? strings.t("summary.unknown")
      : signIn === "signing" ? strings.t("summary.signing")
      : ""
    // Beside the sign-in the count is said shortly, for the line to fit the card.
    if (first !== "") return due > 0 ? strings.t("between").arg(first).arg(strings.tn("reminders.count", due).arg(Commons.I18n.formatNumber(due))) : first
    if (dueWords !== "") return dueWords
    return remindersKnown ? strings.t("summary.well") : strings.t("summary.in")
  }

  // The card's rows, one for each app that is installed and has not left iCloud for Omacloud (that one is no
  // longer needed here): { key, name, words, dot, note }. The dot is the app's health: green working as it
  // should, yellow not there yet (syncing, offline, never synced, not set up, nobody signed in), red not working
  // (a problem, sync turned off, a timer that stopped, a sign-in that ended), and none until the app has been
  // asked. Beside a yellow or a red one are the words for it, but for the sign-in, which the card's first line
  // tells of; beside a green one, a fact the app's own answer holds (how many files, items, notes, open
  // reminders, devices), where it says one.
  function fact(key, n) {
    return n >= 0 ? strings.tn(key, n).arg(Commons.I18n.formatNumber(n)) : ""
  }
  readonly property var apps: {
    var out = []
    // The sign-in every app needs: gone, it is every row's dot.
    var held = sessionState === "again" ? "red" : sessionState === "out" ? "yellow" : ""
    function row(key, there, dot, words, note, fact) {
      if (root.has("icloud-" + key) && there)
        out.push({ key: key, name: strings.t("app." + key), words: held !== "" ? "" : words !== "" || dot !== "green" ? words : fact, dot: held !== "" ? held : dot, note: held !== "" ? "" : note })
    }
    row("reminders", true, remindersKnown ? "green" : "red", remindersKnown ? "" : strings.t("reminders.stopped"), "", fact("fact.reminders", openReminders))
    // Calendar asks iCloud each time and keeps only its notifier's file: with the sign-in it works.
    row("calendar", true, signedInOk ? "green" : "", "", "", "")
    row("drive", !drive.left, driveDot, driveWords, driveNote, drive.asked ? fact("fact.drive", drive.held) : "")
    row("photos", !photos.left, !photos.asked ? "" : !photos.answered ? "red" : photos.synced > 0 ? "green" : "yellow", photosWords, "", photos.asked ? fact("fact.photos", photos.held) : "")
    row("notes", !notes.left, notesDot, notesWords, notesNote, notes.asked ? fact("fact.notes", notes.held) : "")
    // Find My keeps nothing in step: with the sign-in it works.
    row("findmy", true, signedInOk ? "green" : "", "", "", findmy.total > 0 ? fact("fact.findmy", findmy.total) : "")
    return out
  }
  // What the apps keep on this computer is the owner's while the sign-in stands: with nobody signed in, or a
  // sign-in to make again, the card is about that and shows none of it.
  readonly property bool shows: !missing && sessionState !== "out" && sessionState !== "again"
  readonly property var devices: shows && has("icloud-findmy") ? findmy.devices : []
  readonly property int devicesMore: devices.length > 0 ? Math.max(0, Math.min(findmy.total, 99) - devices.length) : 0
  readonly property string devicesAge: devices.length > 0 && findmy.at > 0 ? ago(findmy.at) : ""
  readonly property var noteRows: {
    var out = []
    var held = shows && has("icloud-notes") && notes.asked && !notes.left ? recentNotes : []
    for (let i = 0; i < held.length; i++) out.push({ id: held[i].id, title: held[i].title, age: held[i].at > 0 ? root.ago(held[i].at) : "" })
    return out
  }
  readonly property var photoTiles: shows && has("icloud-photos") && photos.asked && !photos.left ? recentPhotos : []
  readonly property bool offersSignIn: has("icloud") && (signIn === "again" || signIn === "soon" || signIn === "out")

  // ---- the card ---------------------------------------------------------------------------------------------

  // Open or not; the shell closes it by close() on a click anywhere else.
  property bool popupOpen: false
  function close() { popupOpen = false }
  onPopupOpenChanged: if (popupOpen) { tick(); look() }

  // For a shell: the argument whole, whatever is in it.
  function quoted(text) {
    return "'" + String(text).replace(/'/g, "'\\''") + "'"
  }

  // What a click in the card runs. Nothing read from a file or a command is ever part of a line a shell
  // reads: an app goes by its own fixed word, checked here and again in open.sh, and an item's id is one
  // argument of open.sh, started with no shell between (launch).
  readonly property string here: decodeURIComponent(Qt.resolvedUrl(".").toString().replace(/^file:\/\//, "").replace(/\/+$/, ""))
  function run(command) {
    popupOpen = false
    if (root.bar) root.bar.run(command)
  }
  // The app's own window, or for iCloud Drive its folder (open.sh).
  function openApp(key) {
    if (["reminders", "calendar", "drive", "photos", "notes", "findmy"].indexOf(key) >= 0) run("bash " + quoted(here + "/open.sh") + " " + key)
  }
  // A program and its arguments, as they are: no shell reads them.
  function launch(argv) {
    popupOpen = false
    if (root.bar) Quickshell.execDetached(argv)
  }
  // One item in its app (`icloud <app> open ID`, through open.sh): a reminder, a note or a device in its
  // window, a photo in the desktop's viewer. An id not written as its app's are opens the app.
  function openItem(key, id) {
    var known = key === "reminders" ? reminderId(id) : key === "notes" ? noteId(id) : key === "photos" ? photoId(id) : key === "findmy" ? deviceId(id) : false
    if (known) launch(["bash", here + "/open.sh", key, id])
    else openApp(key)
  }
  // Apple's sign-in window, started from a terminal that says how it went (signin.sh). The widget never asks
  // for a password itself.
  function signInNow() {
    run("omarchy-launch-floating-terminal-with-presentation " + quoted("bash " + quoted(here + "/signin.sh")))
  }
  // Where iCloud for Omarchy is to be had, when `icloud` is not installed: a fixed address, the browser's one
  // argument. Nothing from settings, the environment or what a command printed goes in it.
  readonly property string installPage: "https://github.com/ferdousbhai/icloud-for-omarchy#install"
  function openInstallPage() {
    launch(["xdg-open", root.installPage])
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.due > 0 ? strings.t("bar.due").arg("󰅣").arg(Commons.I18n.formatNumber(root.due)) : "󰅣"
    // The bar's own active colour, as the Agents and Microphone widgets turn: something here wants a look.
    active: root.lit
    dimmed: root.quiet
    tooltipText: root.missing ? strings.t("missing") : strings.t("tooltip").arg(root.summary)
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.LeftButton) root.popupOpen = !root.popupOpen
    }
  }

  // The card's content, for whoever looks at it without the popup around it.
  property alias panel: card

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(360))
    contentHeight: popup.fittedContentHeight(card.implicitHeight)

    // On a screen too short for everything, the card scrolls.
    Flickable {
      anchors.fill: parent
      contentWidth: width
      contentHeight: card.implicitHeight
      boundsBehavior: Flickable.StopAtBounds
      flickableDirection: Flickable.VerticalFlick
      interactive: contentHeight > height
      // Only while it scrolls: a row lights a little past the card's own width.
      clip: interactive

      Card {
        id: card
        width: parent.width
        widget: root
        words: strings
      }
    }
  }
}
