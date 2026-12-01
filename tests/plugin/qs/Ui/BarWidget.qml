// A stand-in for the Omarchy shell's BarWidget, with what the iCloud widget uses of it: tests/plugin_test.sh lints
// and runs the widget against it, where there is no Omarchy shell.
import QtQuick

Item {
  property string moduleName: ""
  property var bar: null
}
