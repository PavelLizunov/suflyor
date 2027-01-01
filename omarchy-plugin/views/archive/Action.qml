import QtQuick
import QtQuick.Layouts
import "../../icons" as Icons
import qs.Commons as Commons

// Action rows share their available width, independent of translated label lengths.
Icons.ActionButton {
  wrapLabel: true
  horizontalPadding: Commons.Style.spacing.sm
  verticalPadding: Commons.Style.spacing.xs
  Layout.minimumHeight: Math.max(Commons.Style.spacing.controlHeight, implicitHeight)
  Layout.fillHeight: parent instanceof RowLayout
  Layout.fillWidth: true
  Layout.preferredWidth: 1
  Layout.minimumWidth: 0
  focusable: true
  bordered: true
  opacity: enabled ? 1 : 0.45
  Accessible.role: Accessible.Button
  Accessible.onPressAction: if (enabled && visible) clicked()
  Accessible.name: text !== "" ? text : tooltipText
}
