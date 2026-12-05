// A stand-in for the Omarchy shell's Style, with what the iCloud widget uses of it (see ../Ui/BarWidget.qml):
// sizes, which the shell's own takes from the theme and the font size picked in Omarchy.
pragma Singleton
import QtQuick

QtObject {
  readonly property int cornerRadius: 0
  readonly property color hoverFill: "#22ffffff"
  readonly property var font: ({
    family: "monospace",
    caption: 10,
    bodySmall: 11,
    body: 12,
    display: 24
  })
  readonly property var spacing: ({
    controlPaddingX: 10,
    popupRowHeight: 28
  })
  function space(px) { return Math.round(px) }
}
