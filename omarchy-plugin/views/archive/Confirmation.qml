pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as Controls
import qs.Commons as Commons
import "../../tile" as Tile

Rectangle {
  id: root
  required property var view
  property string title: ""
  property string subject: ""
  property string explanation: ""
  property string acceptText: ""
  property bool destructive: false
  property bool canAccept: true
  signal accepted()
  signal cancelled()
  color: Commons.Color.menu.scrim
  onVisibleChanged: if (visible) Qt.callLater(function() { if (root.visible) cancel.forceActiveFocus() })
  MouseArea { anchors.fill: parent; onClicked: root.cancelled() }
  Rectangle {
    anchors.centerIn: parent
    width: Math.min(Commons.Style.space(420), root.width - Commons.Style.spacing.xxl * 2)
    height: Math.min(root.height - Commons.Style.spacing.lg * 2, content.implicitHeight + Commons.Style.spacing.xxl * 2)
    color: Commons.Color.background
    radius: Commons.Style.cornerRadius
    border.color: Commons.Style.normalBorderColor
    Accessible.role: Accessible.Dialog
    Accessible.name: root.subject !== "" ? root.title + " — " + root.subject : root.title
    Accessible.description: root.explanation
    MouseArea { anchors.fill: parent }
    ColumnLayout {
      id: content
      anchors.fill: parent
      anchors.margins: Commons.Style.spacing.xxl
      spacing: Commons.Style.spacing.lg
      Tile.Label {
        Layout.fillWidth: true
        text: root.title
        horizontalAlignment: Text.AlignHCenter
        font.bold: true
        font.pixelSize: Commons.Style.font.subtitle
      }
      Controls.ScrollView {
        id: details
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        Layout.preferredHeight: copy.implicitHeight
        contentWidth: availableWidth
        contentHeight: copy.implicitHeight
        Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
        onVisibleChanged: {
          const page = contentItem as Flickable
          if (visible && page) page.contentY = 0
        }
        clip: true
        ColumnLayout {
          id: copy
          width: Math.max(0, details.availableWidth - Commons.Style.spacing.lg)
          spacing: Commons.Style.spacing.lg
          Tile.Label {
            visible: root.subject !== ""
            Layout.fillWidth: true
            text: root.subject
            color: Commons.Color.foreground
            horizontalAlignment: Text.AlignHCenter
          }
          Tile.Label {
            visible: root.explanation !== ""
            Layout.fillWidth: true
            text: root.explanation
            color: root.destructive ? Commons.Color.urgent : Commons.Util.alpha(Commons.Color.foreground, 0.88)
            horizontalAlignment: Text.AlignHCenter
          }
        }
      }
      RowLayout {
        Layout.fillWidth: true
        spacing: Commons.Style.spacing.sm
        Action {
          id: cancel
          text: root.view.service ? root.view.service.tr("Cancel", []) : ""
          onClicked: root.cancelled()
        }
        Action {
          enabled: root.canAccept
          text: root.acceptText
          iconText: root.destructive ? "\uf1f8" : "\uf021"
          foreground: root.destructive ? Commons.Color.urgent : Commons.Color.accent
          onClicked: root.accepted()
        }
      }
    }
  }
}
