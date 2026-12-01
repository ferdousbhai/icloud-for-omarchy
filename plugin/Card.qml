// What drops from the bar on a click on iCloud: a line that sums it up, then how the sign-in, Reminders,
// iCloud Drive and Photos stand, the titles of the reminders due today, and a button for each app that is
// installed. Everything it shows it is handed by the widget (Widget.qml), which also runs what its buttons
// ask for.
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

  // The widget: its rows, apps and words, and openApp, signInNow, howToInstall.
  required property var widget
  required property var words

  readonly property color ink: Commons.Color.popups.text
  readonly property real faint: 0.6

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

  PanelSeparator {
    visible: card.widget.rows.length > 0
    foreground: card.ink
  }

  Column {
    width: parent.width
    spacing: Style.space(8)
    visible: card.widget.rows.length > 0

    Repeater {
      model: card.widget.rows

      delegate: Column {
        id: row
        required property var modelData
        readonly property var said: modelData

        width: card.width
        spacing: Style.space(2)

        Item {
          width: parent.width
          implicitHeight: Math.max(name.implicitHeight, standing.implicitHeight)

          Plain {
            id: name
            anchors.left: parent.left
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, parent.width / 2)
            text: row.said.name
          }
          Plain {
            id: standing
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            width: Math.min(implicitWidth, parent.width - name.width - Style.space(12))
            text: row.said.words
            color: row.said.urgent ? Commons.Color.urgent : card.ink
            opacity: row.said.strong ? 1 : card.faint
          }
        }

        Plain {
          visible: row.said.note !== ""
          width: parent.width
          horizontalAlignment: Text.AlignRight
          text: row.said.note
          font.pixelSize: Style.font.bodySmall
          opacity: card.faint
        }

        // The reminders due today, by title. A click opens Reminders, where one is ticked off.
        Repeater {
          model: row.said.titles

          delegate: Rectangle {
            id: title
            required property string modelData

            width: row.width
            height: Style.spacing.popupRowHeight
            radius: Style.cornerRadius
            color: titleMouse.containsMouse ? Style.hoverFill : "transparent"

            Plain {
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.leftMargin: Style.spacing.controlPaddingX
              anchors.rightMargin: Style.spacing.controlPaddingX
              anchors.verticalCenter: parent.verticalCenter
              text: title.modelData
            }
            MouseArea {
              id: titleMouse
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: Qt.PointingHandCursor
              onClicked: card.widget.openApp(row.said.key)
            }
          }
        }
        Plain {
          visible: row.said.more > 0
          width: parent.width
          leftPadding: Style.spacing.controlPaddingX
          text: card.words.tn("card.more", row.said.more).arg(Commons.I18n.formatNumber(row.said.more))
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

  PanelSeparator { foreground: card.ink }

  Flow {
    width: parent.width
    spacing: Style.space(6)

    Button {
      visible: card.widget.offersSignIn
      text: card.words.t("card.sign in")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.signInNow()
    }
    Repeater {
      model: card.widget.apps

      delegate: Button {
        id: app
        required property var modelData
        text: app.modelData.name
        bordered: true
        foreground: card.ink
        onClicked: card.widget.openApp(app.modelData.key)
      }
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
