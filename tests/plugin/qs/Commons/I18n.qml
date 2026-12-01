// A stand-in for the Omarchy shell's I18n, with what the iCloud widget uses of it (see ../Ui/BarWidget.qml): a
// number as it is written, which the shell's own writes in the digits of the language picked in Omarchy.
pragma Singleton
import QtQuick

QtObject {
  function formatNumber(value, decimals) { return Number(value).toFixed(decimals || 0) }
}
