// A stand-in for the Omarchy shell's PanelSeparator (see BarWidget.qml): a line between two sections.
import QtQuick

Rectangle {
  property color foreground: "white"
  width: parent ? parent.width : 0
  height: 1
  color: foreground
}
