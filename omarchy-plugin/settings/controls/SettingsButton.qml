import QtQuick
import QtQuick.Layouts
import qs.Commons
import "../../icons" as Icons

// Properties: text, iconText, compact (only beside a field), enabled; signal clicked().
// Fills a card, or an equal share of SettingsButtonsRow; compact uses natural width.
Icons.ActionButton {
  id: root
  readonly property bool besideField: compact && (!(parent instanceof SettingsFieldRow) || !(parent as SettingsFieldRow).stacked)
  Layout.fillWidth: !besideField
  Layout.preferredWidth: besideField ? implicitWidth : 1
  Layout.minimumWidth: 0
  Layout.minimumHeight: Style.spacing.controlHeight
  Layout.fillHeight: true
  wrapLabel: !besideField
  focusable: true
  bordered: true
  horizontalPadding: Style.spacing.lg
  verticalPadding: Style.spacing.sm
  opacity: enabled ? 1 : 0.5
  tooltipText: labelTruncated ? text : ""
  Accessible.role: Accessible.Button
  Accessible.name: text
  Accessible.onPressAction: if (root.enabled) root.clicked()
}
