// A stand-in for the Omarchy shell's Button, with what the iCloud card uses of it (see BarWidget.qml).
import QtQuick

Item {
  id: button
  property string text: ""
  property bool bordered: false
  property color foreground: "white"
  signal clicked()
  implicitWidth: label.implicitWidth
  implicitHeight: label.implicitHeight
  Text { id: label; textFormat: Text.PlainText; text: button.text; color: button.foreground }
}
