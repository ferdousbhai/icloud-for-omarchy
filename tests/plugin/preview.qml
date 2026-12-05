// The shell tests/plugin/preview.sh draws the widget in: a strip of bar with the widget at its right, and under
// it the card as a click would drop it, on the Omarchy shell's own components and theme. It asks the apps how
// they stand and what they hold, as opening the card does, then saves the picture and quits.
import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import "plugin"

ShellRoot {
  id: shell
  property int step: 0

  FloatingWindow {
    implicitWidth: 420
    implicitHeight: 1100
    color: Commons.Color.background

    Rectangle {
      id: frame
      width: 400
      height: strip.height + sheet.height + 36
      color: Commons.Color.background

      Rectangle {
        id: strip
        width: parent.width
        height: Style.bar.sizeHorizontal + 8
        color: (Commons.Color.bar && Commons.Color.bar.background) ? Commons.Color.bar.background : "#16161e"
        Widget {
          id: widget
          height: Style.bar.sizeHorizontal
          anchors.verticalCenter: parent.verticalCenter
          anchors.right: parent.right
          anchors.rightMargin: 24
        }
      }
      Rectangle {
        id: sheet
        x: 20
        y: strip.height + 12
        width: 360
        height: card.implicitHeight + 32
        radius: Style.cornerRadius
        color: Commons.Color.popups.background
        border.color: Commons.Color.popups.border
        border.width: 1
        Card {
          id: card
          x: 16
          y: 16
          width: parent.width - 32
          widget: widget
          words: strings
        }
      }
    }
  }
  Commons.Translations { id: strings; directory: Qt.resolvedUrl("plugin/i18n") }

  Timer {
    interval: 700
    repeat: true
    running: true
    onTriggered: {
      if (shell.step === 1) widget.askApps()
      if (shell.step === 4) frame.grabToImage(function(result) {
        result.saveToFile(Quickshell.env("ICLOUD_PREVIEW_OUT"))
        console.log("PREVIEW_SAVED")
        Qt.quit()
      })
      shell.step++
    }
  }
}
