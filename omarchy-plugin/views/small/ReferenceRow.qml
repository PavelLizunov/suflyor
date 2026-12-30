pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons as Commons
import "../../tile" as Tile
import "../../icons" as Icons

Rectangle {
  id: root
  property string glyph: ""
  property string description: ""
  property bool header: false
  property bool keyRow: false
  property bool brandMark: false
  readonly property real verticalInset: keyRow ? Commons.Style.space(2) : Commons.Style.spacing.sm
  implicitHeight: Math.max(Commons.Style.space(keyRow ? 25 : header ? 28 : 42), cells.implicitHeight + verticalInset * 2)
  color: header ? Commons.Style.normalFill : "transparent"
  border.color: Commons.Style.normalBorderColor
  RowLayout {
    id: cells
    anchors.fill: parent
    anchors.leftMargin: Commons.Style.spacing.sm
    anchors.rightMargin: Commons.Style.spacing.sm
    anchors.topMargin: root.verticalInset
    anchors.bottomMargin: root.verticalInset
    spacing: Commons.Style.spacing.lg
    Tile.Label {
      Layout.preferredWidth: Commons.Style.space(root.keyRow ? 156 : 124)
      Layout.minimumWidth: 0
      text: root.brandMark ? "" : root.glyph
      color: root.keyRow ? Commons.Color.accent : root.header ? Commons.Color.muted : Commons.Color.foreground
      font.pixelSize: root.header || root.keyRow ? Commons.Style.font.caption : Commons.Style.font.body
      font.bold: true
      horizontalAlignment: Text.AlignHCenter
      Icons.SuflyorMark {
        anchors.centerIn: parent
        visible: root.brandMark
        width: Commons.Style.space(22)
        height: width
      }
    }
    Rectangle { Layout.fillHeight: true; implicitWidth: Commons.Style.space(1); color: Commons.Style.normalBorderColor }
    Tile.Label {
      Layout.fillWidth: true
      Layout.minimumWidth: 0
      text: root.description
      font.bold: root.header
      color: root.header ? Commons.Color.muted : Commons.Color.foreground
      font.pixelSize: root.header ? Commons.Style.font.caption : Commons.Style.font.body
    }
  }
}
