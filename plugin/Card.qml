// What drops from the bar on a click on iCloud: a line that sums it up, the titles of the reminders due today,
// then a row for each app that is installed, with a dot for how its sync stands (green, yellow, red) and a word
// beside a dot that is not green. A click on a row opens its app; a click on a title opens Reminders. Everything
// it shows it is handed by the widget (Widget.qml), which also runs what a click asks for.
//
// It shows the titles of at most five reminders, which the owner chose to see here, and no other content: never
// a note's text, a photo, a place or a file's name. Nothing in it completes a reminder or changes anything.
//
// A title is whatever was typed on any device. Every text here is Plain, which never reads its words as markup,
// and what is handed to one of the shell's own components goes to a property those show as plain text too
// (tests/plugin_test.sh checks each text the card ends up holding).
pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Column {
  id: card

  // The widget: its summary, titles and apps, and openApp, signInNow, howToInstall.
  required property var widget
  required property var words

  readonly property color ink: Commons.Color.popups.text
  readonly property real faint: 0.6
  // A row's dot. The theme has a yellow and a red, and no green.
  readonly property var dots: ({ green: "#5aa573", yellow: Commons.Color.warning || "#c4a35a", red: Commons.Color.urgent })
  readonly property real reach: Style.space(8)
  // A row's height: closer than a menu's rows, for a card that is read more than it is clicked.
  readonly property real row: Style.font.body + Style.space(12)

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

  PanelSeparator {
    visible: card.widget.titles.length > 0
    foreground: card.ink
  }

  // The reminders due today, by title. A click opens Reminders, where one is ticked off.
  Column {
    width: parent.width
    visible: card.widget.titles.length > 0

    Repeater {
      model: card.widget.titles

      delegate: Item {
        id: title
        required property string modelData

        width: card.width
        height: card.row

        Lit { on: titleMouse.containsMouse }
        Plain {
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          text: title.modelData
        }
        MouseArea {
          id: titleMouse
          anchors.fill: parent
          hoverEnabled: true
          cursorShape: Qt.PointingHandCursor
          onClicked: card.widget.openApp("reminders")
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

  Plain {
    visible: !card.widget.any
    width: parent.width
    text: card.words.t("card.none")
    opacity: card.faint
    wrapMode: Text.WordWrap
    maximumLineCount: 3
  }

  Flow {
    width: parent.width
    spacing: Style.space(6)
    visible: card.widget.offersSignIn || !card.widget.any

    Button {
      visible: card.widget.offersSignIn
      text: card.words.t("card.sign in")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.signInNow()
    }
    Button {
      visible: !card.widget.any
      text: card.words.t("card.install")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.howToInstall()
    }
  }
}
