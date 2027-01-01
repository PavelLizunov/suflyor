pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import qs.Commons as Commons

// Properties: label, labelWidth, spacing; default children = stretching control/captions.
Item {
  id: root
  property string label: ""
  property real labelWidth: Style.space(132)
  property real spacing: Style.space(8)
  readonly property bool stacked: width < Style.space(360)
  default property alias content: controls.data
  width: parent ? parent.width : implicitWidth
  implicitHeight: stacked ? controls.y + controls.implicitHeight : Math.max(labelText.implicitHeight, controls.implicitHeight)
  height: implicitHeight

  property SettingsCaption labelItem: SettingsCaption {
    id: labelText
    parent: root
    width: root.stacked ? root.width : Math.min(root.labelWidth, root.width * 0.35)
    topPadding: root.stacked ? 0 : Style.space(8)
    bottomPadding: root.stacked ? Style.space(4) : Style.space(8)
    text: root.label
    color: Commons.Color.foreground
    font.pixelSize: Style.font.body
  }
  property Column body: Column {
    id: controls
    parent: root
    x: root.stacked ? 0 : labelText.width + root.spacing
    y: root.stacked ? labelText.implicitHeight : 0
    width: Math.max(0, root.width - x)
    spacing: Style.space(4)
  }
}
