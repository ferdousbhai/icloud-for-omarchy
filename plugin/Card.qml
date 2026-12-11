// What drops from the bar on a click on iCloud, top to bottom: a line that sums up what wants attention; the
// reminders due today, each with a box that completes it; the devices Find My last heard of, with their
// batteries; the notes changed last; the newest photos; then a row for each app that is installed, with a dot
// for its health (green, yellow, red), the words for a dot that is not green, and beside a green one a fact the
// app knows of itself. A section with nothing to show is not there, nor is the line above it. A click on a
// reminder, a device, a note or a photo opens that one in its app, and a click on a row opens the app.
// Everything it shows it is handed by the widget (Widget.qml), which also runs what a click asks for.
//
// It shows titles, names, batteries and previews, which the owner chose to see here: never a note's text, a
// place or a file's name. The one thing in it that changes anything is a reminder's box, and the line that
// follows it for a few seconds takes that back.
//
// A title or a name is whatever was typed on any device. Every text here is Plain, which never reads its words
// as markup, and what is handed to one of the shell's own components goes to a property those show as plain
// text too (tests/plugin_test.sh checks each text the card ends up holding). A preview is a file of Photos' own
// cache, which the widget checks, and nothing else is ever loaded.
//
// Nothing here moves: a row that goes, a line that comes and a picture that arrives are simply there or not.
pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Column {
  id: card

  // The widget: its summary, sections and apps, and what a click runs.
  required property var widget
  required property var words

  readonly property color ink: Commons.Color.popups.text
  readonly property real faint: 0.6
  // A row's dot. The theme has a yellow and a red, and no green.
  readonly property var dots: ({ green: "#5aa573", yellow: Commons.Color.warning || "#c4a35a", red: Commons.Color.urgent })
  readonly property real reach: Style.space(8)
  // A row's height: closer than a menu's rows, for a card that is read more than it is clicked.
  readonly property real row: Style.font.body + Style.space(12)
  // A battery under this many percent is marked.
  readonly property int low: 20

  spacing: Style.space(12)

  component Plain: Text {
    textFormat: Text.PlainText
    color: card.ink
    font.family: Style.font.family
    font.pixelSize: Style.font.body
    elide: Text.ElideRight
    maximumLineCount: 1
  }

  PanelHero {
    width: parent.width
    title: card.words.t("card.title")
    meta: card.widget.summary
    foreground: card.ink
    iconOpacity: card.widget.quiet ? 0.5 : 1
    iconComponent: Component {
      Plain {
        text: "󰅣"
        font.pixelSize: Style.font.display
        // The bar's own sign that something wants a look.
        color: card.widget.lit ? Commons.Color.urgent : card.ink
      }
    }
  }

  // What lights under the pointer on a row that a click opens. It reaches a little past the row on both sides,
  // so that the words stay in line with the title above them.
  component Lit: Rectangle {
    property bool on: false
    anchors.fill: parent
    anchors.leftMargin: -card.reach
    anchors.rightMargin: -card.reach
    radius: Style.cornerRadius
    color: on ? Style.hoverFill : "transparent"
  }

  // A section's name, small and faint, with a word beside it at the far end (how old what it shows is).
  component Heading: Item {
    id: heading
    property string name: ""
    property string aside: ""

    width: card.width
    height: label.implicitHeight + Style.space(4)

    PanelSectionHeader {
      id: label
      anchors.left: parent.left
      width: Math.min(implicitWidth, parent.width)
      text: heading.name
      foreground: card.ink
      elide: Text.ElideRight
    }
    Plain {
      anchors.right: parent.right
      anchors.baseline: label.baseline
      width: Math.min(implicitWidth, parent.width - label.width - Style.space(12))
      visible: text !== ""
      text: heading.aside
      font.pixelSize: Style.font.caption
      opacity: card.faint
    }
  }

  // A row of a name with a few words at its far end, which a click opens: a device, a note.
  component Entry: Item {
    id: entry
    property string name: ""
    property string aside: ""
    // The words beside the aside that want a look (a battery that is low), in the colour that says so.
    property string alert: ""
    signal opened()

    width: card.width
    height: card.row

    Lit { on: entryMouse.containsMouse }
    Plain {
      anchors.left: parent.left
      anchors.verticalCenter: parent.verticalCenter
      width: parent.width - trailing.width - (trailing.width > 0 ? Style.space(12) : 0)
      text: entry.name
    }
    Row {
      id: trailing
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      spacing: Style.space(8)

      Plain {
        visible: text !== ""
        text: entry.aside
        opacity: card.faint
      }
      Plain {
        // What the test reads of it (tests/plugin/shell.qml).
        readonly property string mark: visible ? "(low)" : ""
        visible: text !== ""
        text: entry.alert
        color: Commons.Color.urgent
      }
    }
    MouseArea {
      id: entryMouse
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: entry.opened()
    }
  }

  PanelSeparator {
    visible: reminders.visible
    foreground: card.ink
  }

  // The reminders due today, by title. A click on one opens it in Reminders; the box before it completes it,
  // with no window opened. One the file gives no id for (written before ids were, or once the reminders left
  // iCloud for the files) has no box, and opens the app.
  Column {
    id: reminders
    width: parent.width
    visible: card.widget.dueItems.length > 0 || card.widget.receipt !== null

    Repeater {
      model: card.widget.dueItems

      delegate: Item {
        id: due
        required property var modelData
        readonly property string reminder: modelData.id
        readonly property string title: modelData.title

        width: card.width
        height: card.row

        Lit { on: dueMouse.containsMouse || boxMouse.containsMouse }
        Plain {
          anchors.left: parent.left
          anchors.leftMargin: box.visible ? box.width + Style.space(10) : 0
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          text: due.title
        }
        MouseArea {
          id: dueMouse
          anchors.fill: parent
          hoverEnabled: true
          cursorShape: Qt.PointingHandCursor
          onClicked: card.widget.openItem("reminders", due.reminder)
        }
        Rectangle {
          id: box
          // What the test reads of it (tests/plugin/shell.qml).
          readonly property string mark: visible ? "[ ]" : ""
          visible: due.reminder !== ""
          anchors.left: parent.left
          anchors.verticalCenter: parent.verticalCenter
          width: Style.font.body + Style.space(2)
          height: width
          radius: Math.min(Style.cornerRadius, Style.space(4))
          color: boxMouse.containsMouse ? Style.hoverFill : "transparent"
          border.width: Math.max(1, Style.space(1))
          border.color: Qt.rgba(card.ink.r, card.ink.g, card.ink.b, boxMouse.containsMouse ? 1 : card.faint)

          // Over the row's own: a click on the box, and a little around it, is the box's.
          MouseArea {
            id: boxMouse
            objectName: "tick"
            anchors.fill: parent
            anchors.margins: -Style.space(5)
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: card.widget.complete(due.reminder, due.title)
          }
        }
      }
    }
    Plain {
      visible: card.widget.more > 0
      width: parent.width
      height: card.row
      verticalAlignment: Text.AlignVCenter
      text: card.words.tn("card.more", card.widget.more).arg(Commons.I18n.formatNumber(card.widget.more))
      opacity: card.faint
    }
    // What a box just did, for a few seconds: done, with the way back, or not done, and the row is back.
    Item {
      id: receipt
      readonly property var said: card.widget.receipt
      readonly property bool done: said !== null && said.kind === "done"

      visible: said !== null
      width: parent.width
      height: card.row

      Plain {
        anchors.left: parent.left
        anchors.verticalCenter: parent.verticalCenter
        width: parent.width - (undo.visible ? undo.width + Style.space(12) : 0)
        text: receipt.said === null ? "" : card.words.t("tick." + receipt.said.kind).arg(receipt.said.title)
        color: receipt.done || receipt.said === null ? card.ink : Commons.Color.urgent
        opacity: receipt.done ? card.faint : 1
      }
      Item {
        id: undo
        visible: receipt.done
        anchors.right: parent.right
        width: undoWord.implicitWidth
        height: parent.height

        Lit { on: undoMouse.containsMouse }
        Plain {
          id: undoWord
          anchors.verticalCenter: parent.verticalCenter
          text: card.words.t("tick.undo")
          font.bold: true
        }
        MouseArea {
          id: undoMouse
          anchors.fill: parent
          hoverEnabled: true
          cursorShape: Qt.PointingHandCursor
          onClicked: card.widget.reopen()
        }
      }
    }
  }

  PanelSeparator {
    visible: devices.visible
    foreground: card.ink
  }

  // The devices as Find My last heard of them on this computer, at most five: a name, whether it was online, its
  // battery (marked under a fifth), and at the head how long ago that was. A click opens Find My at the device.
  Column {
    id: devices
    width: parent.width
    visible: card.widget.devices.length > 0

    Heading {
      name: card.words.t("section.devices")
      aside: card.widget.devicesAge
    }
    Repeater {
      model: card.widget.devices

      delegate: Entry {
        id: device
        required property var modelData
        readonly property string level: modelData.battery < 0 ? ""
          : card.words.t(modelData.charging ? "device.charging" : "device.battery").arg(Commons.I18n.formatNumber(modelData.battery))
        readonly property bool low: modelData.battery >= 0 && modelData.battery < card.low && !modelData.charging
        readonly property string there: card.words.t(modelData.online ? "device.online" : "device.offline")

        name: modelData.name
        aside: low || level === "" ? there : card.words.t("between").arg(there).arg(level)
        alert: low ? level : ""
        onOpened: card.widget.openItem("findmy", modelData.id)
      }
    }
    Plain {
      visible: card.widget.devicesMore > 0
      width: parent.width
      height: card.row
      verticalAlignment: Text.AlignVCenter
      text: card.words.tn("card.more", card.widget.devicesMore).arg(Commons.I18n.formatNumber(card.widget.devicesMore))
      opacity: card.faint
    }
  }

  PanelSeparator {
    visible: notes.visible
    foreground: card.ink
  }

  // The three notes changed last, by title, with how long ago. A click opens Notes at that note.
  Column {
    id: notes
    width: parent.width
    visible: card.widget.noteRows.length > 0

    Heading { name: card.words.t("section.notes") }
    Repeater {
      model: card.widget.noteRows

      delegate: Entry {
        required property var modelData

        name: modelData.title
        aside: modelData.age
        onOpened: card.widget.openItem("notes", modelData.id)
      }
    }
  }

  PanelSeparator {
    visible: photos.visible
    foreground: card.ink
  }

  // The newest photos, as squares: each one's preview from Photos' cache, or a plain tile until there is one.
  // A click opens the photo in the desktop's viewer.
  Column {
    id: photos
    width: parent.width
    visible: card.widget.photoTiles.length > 0
    spacing: Style.space(6)

    Heading { name: card.words.t("section.photos") }
    Row {
      id: strip
      readonly property real gap: Style.space(6)
      // Always a fifth of the card, so that four photos are four squares and not four wider ones.
      readonly property real side: Math.floor((card.width - gap * (card.widget.photosShown - 1)) / card.widget.photosShown)

      spacing: gap

      Repeater {
        model: card.widget.photoTiles

        delegate: Item {
          id: tile
          required property var modelData
          // What the test reads of it (tests/plugin/shell.qml).
          readonly property string mark: modelData.thumb !== "" ? "[photo]" : "[tile]"
          // Rounded as the card's other corners are, and never to a circle.
          readonly property real round: Math.min(Style.cornerRadius, strip.side / 4)

          width: strip.side
          height: strip.side

          Rectangle {
            anchors.fill: parent
            radius: tile.round
            color: Qt.rgba(card.ink.r, card.ink.g, card.ink.b, tileMouse.containsMouse ? 0.16 : 0.08)
          }
          Image {
            id: picture
            anchors.fill: parent
            visible: tile.modelData.thumb !== "" && status === Image.Ready
            // The path whole, as a file's address: no part of it is read as anything else.
            source: tile.modelData.thumb !== "" ? "file://" + tile.modelData.thumb.split("/").map(encodeURIComponent).join("/") : ""
            sourceSize.width: Math.ceil(strip.side * 2)
            sourceSize.height: Math.ceil(strip.side * 2)
            fillMode: Image.PreserveAspectCrop
            asynchronous: true
            cache: false
            opacity: tileMouse.containsMouse ? 0.85 : 1
          }
          // The picture's corners: a frame in the card's own colour laid over them, its inner edge the rounding.
          // Drawn with no shader, so that it is the same wherever the shell draws.
          Rectangle {
            readonly property real thick: Math.ceil(tile.round * 0.42) + 1
            visible: tile.round > 0 && picture.visible
            anchors.fill: parent
            anchors.margins: -thick
            radius: tile.round + thick
            color: "transparent"
            border.width: thick
            border.color: Commons.Color.popups.background
          }
          MouseArea {
            id: tileMouse
            objectName: "photo"
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: card.widget.openItem("photos", tile.modelData.id)
          }
        }
      }
    }
  }

  PanelSeparator { foreground: card.ink }

  // The apps that are installed: a click opens one.
  Column {
    width: parent.width
    visible: card.widget.apps.length > 0

    Repeater {
      model: card.widget.apps

      delegate: Item {
        id: app
        required property var modelData
        readonly property var said: modelData

        width: card.width
        height: card.row + (note.visible ? note.implicitHeight : 0)

        Lit { on: appMouse.containsMouse }
        Item {
          id: line
          width: parent.width
          height: card.row

          Plain {
            id: name
            anchors.left: parent.left
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, parent.width / 2)
            text: app.said.name
          }
          Rectangle {
            id: mark
            // What the test reads of it (tests/plugin/shell.qml).
            readonly property string dot: app.said.dot
            visible: dot !== ""
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: Style.space(8)
            height: width
            radius: width / 2
            color: card.dots[dot] || "transparent"
          }
          // The words for a dot that is not green, or the fact beside a green one.
          Plain {
            readonly property real room: mark.visible ? mark.width + Style.space(8) : 0
            anchors.right: parent.right
            anchors.rightMargin: room
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, parent.width - name.width - room - Style.space(12))
            visible: text !== ""
            text: app.said.words
            color: app.said.dot === "red" ? Commons.Color.urgent : card.ink
            opacity: app.said.dot === "red" ? 1 : card.faint
          }
          MouseArea {
            id: appMouse
            anchors.fill: parent
            anchors.bottomMargin: line.height - app.height
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: card.widget.openApp(app.said.key)
          }
        }
        Plain {
          id: note
          visible: app.said.note !== ""
          anchors.bottom: parent.bottom
          width: parent.width
          bottomPadding: Style.space(6)
          horizontalAlignment: Text.AlignRight
          text: app.said.note
          font.pixelSize: Style.font.bodySmall
          opacity: card.faint
        }
      }
    }
  }

  // Without `icloud`: that it is missing, and its install page in the browser.
  Plain {
    visible: card.widget.missing
    width: parent.width
    text: card.words.t("missing")
    opacity: card.faint
    wrapMode: Text.WordWrap
    maximumLineCount: 3
  }

  Flow {
    width: parent.width
    spacing: Style.space(6)
    visible: card.widget.offersSignIn || card.widget.missing

    Button {
      visible: card.widget.offersSignIn
      text: card.words.t("card.sign in")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.signInNow()
    }
    Button {
      visible: card.widget.missing
      text: card.words.t("card.install")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.openInstallPage()
    }
  }
}
