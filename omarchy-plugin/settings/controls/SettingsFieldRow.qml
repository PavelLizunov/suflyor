import QtQuick
import QtQuick.Layouts
import qs.Commons

// Default children: a field with Layout.fillWidth and a SettingsButton { compact: true }.
// A narrow field needs the full line, including its cursor and dropdown arrow.
GridLayout {
  readonly property bool stacked: width < Style.space(380)
  width: parent ? parent.width : implicitWidth
  columns: stacked ? 1 : -1
  columnSpacing: Style.space(8)
  rowSpacing: Style.space(8)
  height: implicitHeight
}
