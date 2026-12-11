// The shell tests/plugin_test.sh runs the widget in. It says how the widget stands, whether it is lit or dimmed,
// what its label and its tooltip read, each time any of them changes ("standing: …"); every text the card holds,
// in the order it is read, each time that changes ("card: …"); and each command the widget hands the bar to run
// ("ran: …"). A text the card would read as markup is said as RICH(…), which the script takes for a failure. A
// reminder's box reads "[ ]", a battery that is low "(low)", and a photo "[photo]", or "[tile]" while it has no
// preview. What the widget starts with no shell between (an item opened, a reminder completed, a preview
// fetched, the install page opened) is not said here: the script's stand-ins for those programs note how they were
// called.
//
// The script speaks to it through a file, icloud-test in the runtime directory: "open" opens the card as a click
// on the widget does, "close" closes it, "apps" asks the apps how they stand without opening it, "click <text>"
// clicks the button or the row that reads so, "tick <text>" the box of the reminder that reads so, and
// "photo <n>" the nth photo.
import QtQuick
import Quickshell
import Quickshell.Io
import "plugin"

ShellRoot {
  id: shell

  // What the widget uses of the bar. Only beside the stand-ins: the shell's own WidgetButton asks a bar for more.
  QtObject {
    id: bar
    function run(command) { console.log("ran: " + command) }
  }

  Widget {
    id: widget
    bar: Quickshell.env("ICLOUD_TEST_BAR") === "1" ? bar : null
    receiptFor: Quickshell.env("ICLOUD_TEST_RECEIPT_MS") !== "" ? Number(Quickshell.env("ICLOUD_TEST_RECEIPT_MS")) : 6000
    // its button, after what it watches and runs
    readonly property var button: {
      for (let i = 0; i < children.length; i++) if (children[i].tooltipText !== undefined) return children[i]
      return null
    }
    // The label without its glyph of the icon font: the count beside it, if any.
    readonly property string label: button.text.replace(/[\u{F0000}-\u{10FFFF}]/gu, "").trim()
    readonly property string shown_: standing + (button.active ? " lit" : "") + (button.dimmed ? " dim" : "") + (label !== "" ? " [" + label + "]" : "") + " | " + button.tooltipText
    onShown_Changed: console.log("standing: " + shown_)
    Component.onCompleted: console.log("standing: " + shown_)
  }

  // An icon is a glyph of the icon font, and says nothing here.
  function glyphs(text) { return /^[-\u{F0000}-\u{10FFFF}\s]+$/u.test(text) }

  // Every text under item that is shown, as it reads.
  function texts(item, out) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      if (child instanceof Text && child.text !== "" && !shell.glyphs(child.text))
        out.push(child.textFormat === Text.PlainText ? child.text : "RICH(" + child.text + ")")
      if (typeof child.dot === "string" && child.dot !== "") out.push("(" + child.dot + ")")
      if (typeof child.mark === "string" && child.mark !== "") out.push(child.mark)
      shell.texts(child, out)
    }
    return out
  }

  // The first shown thing under item that reads label and can be clicked: a button, or a row with a mouse area
  // beside its text.
  function click(item, label) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      if (child.text === label) {
        if (typeof child.clicked === "function") { child.clicked(); return true }
        for (let j = 0; j < item.children.length; j++)
          if (item.children[j] instanceof MouseArea) { item.children[j].clicked(null); return true }
      }
      if (shell.click(child, label)) return true
    }
    return false
  }

  // Every shown thing under item that goes by name (its objectName), in the order it is drawn.
  function named(item, name, out) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      if (child.objectName === name) out.push(child)
      shell.named(child, name, out)
    }
    return out
  }

  // The box of the reminder whose row reads label.
  function tick(item, label) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      if (child.text === label) {
        var boxes = shell.named(item, "tick", [])
        if (boxes.length > 0) { boxes[0].clicked(null); return true }
      }
      if (shell.tick(child, label)) return true
    }
    return false
  }

  property string card: ""
  onCardChanged: console.log("card: " + card)
  // Here, not in the widget, which has no timer that repeats.
  Timer {
    interval: 20
    repeat: true
    running: true
    onTriggered: shell.card = shell.texts(widget.panel, []).join(" | ")
  }

  property string lastSeq: ""
  FileView {
    id: asked
    path: Quickshell.env("XDG_RUNTIME_DIR") + "/icloud-test"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: {
      var raw = asked.text().trim()
      var sep = raw.indexOf(":")
      if (sep < 0) return
      var seq = raw.slice(0, sep)
      if (seq === shell.lastSeq) return
      shell.lastSeq = seq
      var what = raw.slice(sep + 1)
      if (what.indexOf("reopen") === 0) { widget.popupOpen = false; widget.popupOpen = true }
      else if (what.indexOf("open") === 0) widget.popupOpen = true
      else if (what.indexOf("close") === 0) widget.popupOpen = false
      else if (what.indexOf("apps") === 0) widget.askApps()
      else if (what.indexOf("click ") === 0 && !shell.click(widget.panel, what.slice(6))) console.log("ran: nothing reads " + what.slice(6))
      else if (what.indexOf("tick ") === 0 && !shell.tick(widget.panel, what.slice(5))) console.log("ran: no box beside " + what.slice(5))
      else if (what.indexOf("photo ") === 0) {
        var photos = shell.named(widget.panel, "photo", [])
        var nth = Number(what.slice(6)) - 1
        if (photos[nth]) photos[nth].clicked(null)
        else console.log("ran: no photo " + what.slice(6))
      }
      console.log("ack: " + seq)
    }
  }
}
