// A stand-in for the Omarchy shell's PopupCard, with what the iCloud widget uses of it (see BarWidget.qml): the
// shell's own is a window that drops from the bar; this only holds the card's content, so that it is built.
import QtQuick

Item {
  property Item anchorItem: null
  property var bar: null
  property var owner: null
  property bool open: false
  property int contentWidth: 280
  property int contentHeight: 200
  width: contentWidth
  height: contentHeight
  function fittedContentWidth(width) { return Math.round(width) }
  function fittedContentHeight(height) { return Math.round(height) }
}
