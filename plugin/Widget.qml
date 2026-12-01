// iCloud in the bar: a cloud that is lit when the sign-in has to be made again or reminders are due today
// (with their count beside it), plain while all is well, and dimmed where nothing is installed or nobody
// has signed in. A click drops a card (Card.qml) that says the same in a line, then how the sign-in,
// Reminders, iCloud Drive and Photos stand, with a button for each app that is installed.
//
// Where it reads from, none of it over the network:
//   - $XDG_RUNTIME_DIR/icloud/session.json, which icloud-sessiond writes whenever the sign-in changes, and
//     reminders.json, which Reminders' timer writes each minute. Both are watched, never polled.
//   - `icloud-session --quiet status` once as the widget starts, and when the card opens while no
//     session.json has been read: the file goes with the login session, and a daemon before 0.15.0 writes none.
//   - `icloud-drive --quiet status` and `icloud-photos --quiet status` each time the card opens: neither
//     is shown in the bar, and Photos has nothing running in the background to write a file.
// No timer here repeats. Everything read is taken as untrusted: numbers are clamped, the titles of the
// reminders are cut and shown as plain text, and nothing read is ever part of a command.
//
// The card shows the titles of reminders due today, at most five. Never a note's text, a photo, a place
// or a file's name.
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
  // The most a status command may print and still be read.
  readonly property int answerLength: 65536
  // iCloud Drive syncs every half minute: a last sync older than this, in seconds, is one still under way.
  readonly property int driveBehind: 120

  // The time, in Unix seconds, as of the last thing that happened here: a file read, an answer, the card opening.
  property real now: Date.now() / 1000
  function tick() { root.now = Date.now() / 1000 }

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

  // ---- what is installed ------------------------------------------------------------------------------------

  // The apps, by the fixed word each goes by here; the packages are separate, and any of them may be missing.
  readonly property var tools: ["icloud-session", "icloud-reminders", "icloud-drive", "icloud-photos", "icloud-notes", "icloud-findmy"]
  property var installed: []
  function has(tool) { return installed.indexOf(tool) >= 0 }
  readonly property bool any: installed.length > 0

  // A watch tells of a file arriving only in a folder that is there as the watch is set, and the daemon makes
  // the folder with its first line: so it is made here first. The same run says which of the apps are
  // installed. It runs as the widget starts and each time the card opens, never on a timer.
  property var lookup: ["sh", "-c", 'mkdir -p -m 700 "$1"; shift; for tool in "$@"; do command -v "$tool" >/dev/null 2>&1 && echo "$tool"; done; true', "sh", root.folder].concat(root.tools)
  property bool started: false
  function look() { looking.running = true }
  Process {
    id: looking
    running: true
    command: root.lookup
    stdout: StdioCollector {
      onStreamFinished: root.installed = String(text).split("\n").filter(function(tool) { return root.tools.indexOf(tool) >= 0 })
    }
    onExited: {
      sessionFile.reload()
      remindersFile.reload()
      root.tick()
      // The sign-in is asked for once at the start; after that, only while no file tells of it.
      if (root.has("icloud-session") && (!root.started || !root.sessionFromFile)) asking.running = true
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
      if (fromFile && root.has("icloud-session")) asking.running = true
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
  // One timer, set for the moment the sign-in runs out, so that the bar says so then.
  function arm() {
    root.tick()
    var left = root.session.known && root.session.signedIn ? root.session.expiresAt - root.now : 0
    if (left > 0) {
      expiry.interval = Math.min(left * 1000 + 1000, 2000000000)
      expiry.restart()
    } else {
      expiry.stop()
    }
  }
  FileView {
    id: sessionFile
    path: root.folder + "/session.json"
    watchChanges: true
    printErrors: false
    onLoaded: root.sessionSaid(root.object(sessionFile.text()), true)
    onLoadFailed: root.sessionSaid({}, true)
    onFileChanged: reload()
  }
  Process {
    id: asking
    command: ["icloud-session", "--quiet", "status"]
    stdout: StdioCollector {
      onStreamFinished: if (!root.sessionFromFile) root.sessionSaid(root.object(text), false)
    }
  }
  Timer {
    id: expiry
    onTriggered: root.arm()
  }
  // unknown, in, signing, again (to be made again: ended, or run out), out (nobody signed in).
  readonly property string signIn: {
    if (!session.known) return "unknown"
    if (session.signingIn) return "signing"
    if (session.signedIn) return session.expiresAt > 0 && session.expiresAt <= now ? "again" : "in"
    return session.ended ? "again" : "out"
  }

  // ---- Reminders --------------------------------------------------------------------------------------------

  // { at, due, titles: [title] } as the timer last wrote it.
  property var reminders: ({})
  property bool remindersFresh: false
  function remindersSaid(said) {
    root.reminders = said
    root.tick()
    var left = root.seconds(said.at) > 0 ? root.seconds(said.at) + root.oldAfter - root.now : 0
    root.remindersFresh = left > 0
    // Nothing tells of a timer that stopped, so the line's own age has to: one timer, set for the moment
    // this line goes old, which the next minute's line sets again long before it runs out.
    if (root.remindersFresh) {
      old.interval = Math.ceil(left * 1000)
      old.restart()
    } else {
      old.stop()
    }
  }
  FileView {
    id: remindersFile
    path: root.folder + "/reminders.json"
    watchChanges: true
    printErrors: false
    onLoaded: root.remindersSaid(root.object(remindersFile.text()))
    onLoadFailed: root.remindersSaid({})
    onFileChanged: reload()
  }
  // Runs out only when no line came in time, and reads the file once more before believing that.
  Timer {
    id: old
    onTriggered: remindersFile.reload()
  }
  readonly property bool remindersKnown: remindersFresh && has("icloud-reminders")
  readonly property int due: remindersKnown ? count(reminders.due) : 0
  readonly property var titles: {
    var out = []
    var named = remindersKnown && Array.isArray(reminders.titles) ? reminders.titles : []
    for (let i = 0; i < named.length && out.length < titlesShown; i++) {
      const title = typeof named[i] === "string" ? named[i].replace(/\s+/g, " ").trim().slice(0, titleLength) : ""
      if (title !== "") out.push(title)
    }
    return due > 0 ? out : []
  }
  readonly property int more: titles.length > 0 ? Math.max(0, due - titles.length) : 0

  // ---- iCloud Drive and Photos, asked as the card opens -----------------------------------------------------

  property var drive: ({ asked: false })
  property var photos: ({ asked: false })
  function askApps() {
    if (has("icloud-drive")) askingDrive.running = true
    if (has("icloud-photos")) askingPhotos.running = true
  }
  Process {
    id: askingDrive
    command: ["icloud-drive", "--quiet", "status"]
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
          synced: root.seconds(synced)
        }
      }
    }
  }
  Process {
    id: askingPhotos
    command: ["icloud-photos", "--quiet", "status"]
    stdout: StdioCollector {
      onStreamFinished: {
        var said = root.object(text)
        root.tick()
        root.photos = {
          asked: true,
          answered: said.last_sync_unix !== undefined || said.signed_in !== undefined,
          left: !!said.left,
          synced: root.seconds(said.last_sync_unix)
        }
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
    if (drive.left) return strings.t("left")
    if (driveWaits) return strings.t("drive.waiting")
    if (drive.problem === "offline" || drive.problem === "network") return strings.t("drive.offline")
    if (drive.problem !== "") return strings.t("problem")
    if (!drive.on) return strings.t("drive.off")
    return drive.synced > 0 && now - drive.synced < driveBehind ? strings.t("drive.in sync") : strings.t("drive.syncing")
  }
  // Held up by the sign-in, which has a row of its own to say so.
  readonly property bool driveWaits: drive.problem === "sign_in_required" || drive.problem === "session_rejected"
  readonly property bool driveWrong: drive.asked && (!drive.answered || (!drive.left && !driveWaits && drive.problem !== "" && drive.problem !== "offline" && drive.problem !== "network"))
  // Under it, while it is not syncing: when it last was in step.
  readonly property string driveNote: drive.asked && drive.answered && !drive.left && drive.synced > 0 && (drive.problem !== "" || !drive.on)
    ? strings.t("last synced").arg(ago(drive.synced)) : ""
  readonly property string photosWords: {
    if (!photos.asked) return ""
    if (!photos.answered) return strings.t("problem")
    if (photos.left) return strings.t("left")
    return photos.synced > 0 ? strings.t("synced").arg(ago(photos.synced)) : strings.t("photos.never")
  }
  readonly property string remindersWords: !remindersKnown ? ""
    : due > 0 ? strings.tn("reminders.due", due).arg(Commons.I18n.formatNumber(due)) : strings.t("reminders.none")

  // ---- how it all stands ------------------------------------------------------------------------------------

  // none: nothing is installed. out: nobody has signed in. unknown: the sign-in could not be asked.
  // again: the sign-in has to be made again. due: reminders are due today. well: neither.
  readonly property string standing: !any ? "none"
    : signIn === "again" ? "again"
    : due > 0 ? "due"
    : signIn === "out" ? "out"
    : signIn === "unknown" ? "unknown"
    : "well"
  readonly property bool lit: standing === "again" || standing === "due"
  readonly property bool quiet: standing === "none" || standing === "out" || standing === "unknown"

  // The card's one line under its title, and the bar's tooltip: the sign-in first, when it wants something.
  readonly property string summary: {
    if (!any) return strings.t("summary.none")
    var dueWords = due > 0 ? strings.tn("reminders.due", due).arg(Commons.I18n.formatNumber(due)) : ""
    var first = signIn === "again" ? strings.t("summary.again")
      : signIn === "out" ? strings.t("summary.out")
      : signIn === "unknown" ? strings.t("summary.unknown")
      : signIn === "signing" ? strings.t("summary.signing")
      : ""
    if (first !== "") return dueWords !== "" ? strings.t("between").arg(first).arg(dueWords) : first
    if (dueWords !== "") return dueWords
    return remindersKnown ? strings.t("summary.well") : strings.t("summary.in")
  }

  // The card's rows: the sign-in, then each installed app that has something to say.
  // { key, name, words, urgent, strong, note, titles, more }
  readonly property var rows: {
    var out = []
    if (has("icloud-session"))
      out.push({ key: "session", name: strings.t("row.session"), words: strings.t("session." + signIn), urgent: signIn === "again", strong: signIn === "again", note: "", titles: [], more: 0 })
    // Reminders with no line from its timer has nothing to say, and is a button only.
    if (remindersKnown)
      out.push({ key: "reminders", name: strings.t("app.reminders"), words: remindersWords, urgent: false, strong: due > 0, note: "", titles: titles, more: more })
    if (has("icloud-drive"))
      out.push({ key: "drive", name: strings.t("app.drive"), words: driveWords, urgent: driveWrong, strong: driveWrong, note: driveNote, titles: [], more: 0 })
    if (has("icloud-photos"))
      out.push({ key: "photos", name: strings.t("app.photos"), words: photosWords, urgent: photos.asked && !photos.answered, strong: photos.asked && !photos.answered, note: "", titles: [], more: 0 })
    return out
  }
  // The card's buttons, one for each app that is installed: { key, name }.
  readonly property var apps: {
    var out = []
    var all = [["reminders", "icloud-reminders"], ["drive", "icloud-drive"], ["photos", "icloud-photos"], ["notes", "icloud-notes"], ["findmy", "icloud-findmy"]]
    for (let i = 0; i < all.length; i++)
      if (has(all[i][1])) out.push({ key: all[i][0], name: strings.t("app." + all[i][0]) })
    return out
  }
  readonly property bool offersSignIn: has("icloud-session") && (signIn === "again" || signIn === "out")

  // ---- the card ---------------------------------------------------------------------------------------------

  // Open or not; the shell closes it by close() on a click anywhere else.
  property bool popupOpen: false
  function close() { popupOpen = false }
  onPopupOpenChanged: if (popupOpen) { tick(); look() }

  // For a shell: the argument whole, whatever is in it.
  function quoted(text) {
    return "'" + String(text).replace(/'/g, "'\\''") + "'"
  }

  // What the card's buttons run. Nothing read from a file or a command is ever part of one: an app goes by
  // its own fixed word, checked here and again in open.sh.
  readonly property string here: decodeURIComponent(Qt.resolvedUrl(".").toString().replace(/^file:\/\//, "").replace(/\/+$/, ""))
  function run(command) {
    popupOpen = false
    if (root.bar) root.bar.run(command)
  }
  // The app's own window, or for iCloud Drive its folder (open.sh).
  function openApp(key) {
    if (["reminders", "drive", "photos", "notes", "findmy"].indexOf(key) >= 0) run("bash " + quoted(here + "/open.sh") + " " + key)
  }
  // Apple's sign-in window, started from a terminal that says how it went (signin.sh). The widget never asks
  // for a password itself.
  function signInNow() {
    run("omarchy-launch-floating-terminal-with-presentation " + quoted("bash " + quoted(here + "/signin.sh")))
  }
  // Where the apps are to be had, when none is installed.
  function howToInstall() {
    run("xdg-open https://github.com/ferdousbhai/icloud-for-omarchy#install")
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.due > 0 ? strings.t("bar.due").arg("󰅣").arg(Commons.I18n.formatNumber(root.due)) : "󰅣"
    // The bar's own active colour, as the Agents and Microphone widgets turn: something here wants a look.
    active: root.lit
    dimmed: root.quiet
    tooltipText: strings.t("tooltip").arg(root.summary)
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
    contentWidth: popup.fittedContentWidth(Style.space(340))
    contentHeight: popup.fittedContentHeight(card.implicitHeight)

    // On a screen too short for everything, the card scrolls.
    Flickable {
      anchors.fill: parent
      contentWidth: width
      contentHeight: card.implicitHeight
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      flickableDirection: Flickable.VerticalFlick
      interactive: contentHeight > height

      Card {
        id: card
        width: parent.width
        widget: root
        words: strings
      }
    }
  }
}
