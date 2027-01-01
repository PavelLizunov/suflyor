pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons as Commons

Rectangle {
  id: root
  required property var view
  readonly property real inset: view.compact ? Commons.Style.spacing.xs : Commons.Style.spacing.sm
  implicitHeight: content.implicitHeight + inset * 2
  color: Commons.Color.menu.background
  border.color: Commons.Style.normalBorderColor
  radius: Commons.Style.cornerRadius
  RowLayout {
    id: content
    anchors.fill: parent
    anchors.margins: root.inset
    spacing: Commons.Style.spacing.sm
    Label {
      Layout.fillWidth: true
      Layout.minimumWidth: 0
      text: root.view.service.tr(root.view.p("speak-loading", false) ? "Preparing voice..."
        : root.view.p("speak-paused", false) ? "Paused" : "Reading aloud", [])
      color: root.view.p("speak-loading", false) ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
      font.pixelSize: Commons.Style.font.caption
      elide: Text.ElideRight
      wrapMode: Text.NoWrap
    }
    ActionButton {
      text: "-10"
      label: root.view.service.tr("Back 10 seconds", [])
      onClicked: root.view.call("speak-seek-clicked", [-10])
    }
    ActionButton {
      iconText: root.view.p("speak-paused", false) ? "\uf04b" : "\uf04c"
      selected: true
      label: root.view.service.tr(root.view.p("speak-paused", false) ? "Resume reading aloud" : "Pause reading aloud", [])
      onClicked: root.view.call("speak-pause-clicked")
    }
    ActionButton {
      text: "+15"
      label: root.view.service.tr("Forward 15 seconds", [])
      onClicked: root.view.call("speak-seek-clicked", [15])
    }
    ActionButton {
      implicitWidth: Math.max(Commons.Style.space(46), implicitHeight)
      text: root.view.p("speak-speed-label", "1.0x")
      label: root.view.service.tr("Reading speed", []) + ": " + text
      onClicked: root.view.call("speak-speed-next-clicked")
    }
  }
}
