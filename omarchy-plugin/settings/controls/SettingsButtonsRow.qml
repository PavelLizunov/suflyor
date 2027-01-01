import QtQuick
import QtQuick.Layouts
import qs.Commons

// Default children: SettingsButton/SettingsDangerButton; all visible buttons split width equally.
// Give each multi-line action the full width in a constrained card.
GridLayout {
  width: parent ? parent.width : implicitWidth
  columns: width < Style.space(280) ? 1 : -1
  columnSpacing: Style.space(8)
  rowSpacing: Style.space(8)
  height: implicitHeight
}
