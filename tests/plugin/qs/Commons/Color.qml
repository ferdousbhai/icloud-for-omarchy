// A stand-in for the Omarchy shell's Color, with what the iCloud card uses of it (see ../Ui/BarWidget.qml): the
// shell's own takes them from the theme.
pragma Singleton
import QtQuick

QtObject {
  readonly property color urgent: "#a55555"
  readonly property color warning: "#c4a35a"
  readonly property var popups: ({
    text: "#cacccc",
    background: "#1a1b26"
  })
}
