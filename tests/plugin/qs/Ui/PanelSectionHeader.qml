// A stand-in for the Omarchy shell's PanelSectionHeader, with what the iCloud card uses of it (see
// BarWidget.qml): a section's name, which the shell's own writes small and faint, and as plain text.
import QtQuick

Text {
  property color foreground: "white"
  textFormat: Text.PlainText
  color: foreground
}
