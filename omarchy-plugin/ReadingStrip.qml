pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Wayland
import qs.Commons as Commons
import "tile" as Tile

// Keep the reserved zone during capture so other windows do not reflow.
PanelWindow {
  id: panel
  required property var service
  screen: service.stripScreen
  visible: service.docked
  anchors { right: true; top: true; bottom: true }
  implicitWidth: Math.max(1, service.stripWidth)
  exclusionMode: ExclusionMode.Normal
  exclusiveZone: implicitWidth
  WlrLayershell.layer: WlrLayer.Top
  WlrLayershell.namespace: "suflyor-tile"
  WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
  color: Commons.Color.background
  readonly property bool readable: visible && service.captureReady
    && (!service.stealthRequested || service.stealthRuleApplied)
    && !(service.client.concealed || service.client.nativeDialogOpen)
  readonly property var tiles: !readable ? [] : service.client.windowList.filter(function(w) {
    const g = w.geometry || {}
    return w.type === "TileWindow" && w.visible && !(g.x < -10000 || g.y < -10000)
  }).sort((a,b) => b.prop("sequence", 0) - a.prop("sequence", 0))
  function tr(msg) { return service.tr(msg, []) }

  ColumnLayout {
    anchors.fill: parent
    anchors.margins: Commons.Style.spacing.sm
    visible: panel.readable
    RowLayout {
      Layout.fillWidth: true
      Tile.Label {
        Layout.fillWidth: true
        text: "Suflyor"
        font.bold: true
        elide: Text.ElideRight
      }
      Tile.ActionButton {
        iconText: "\uf00d"
        label: panel.tr("Floating tiles")
        onClicked: panel.service.setStrip(0)
      }
    }
    Tile.Label {
      Layout.fillWidth: true
      visible: panel.tiles.length === 0
      text: panel.tr("Answers will appear here")
      color: Commons.Color.muted
      wrapMode: Text.Wrap
    }
    Flickable {
      id: feed
      Layout.fillWidth: true
      Layout.fillHeight: true
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      contentWidth: width
      contentHeight: stack.implicitHeight
      Column {
        id: stack
        width: feed.width
        spacing: Commons.Style.spacing.lg
        Repeater {
          model: panel.tiles
          onCountChanged: feed.contentY = 0
          delegate: Column {
            id: card
            required property var modelData
            readonly property bool expanded: panel.service.expandedTile === modelData.winId
            width: stack.width
            spacing: Commons.Style.spacing.sm
            Rectangle { width: card.width; height: 1; color: Commons.Style.normalBorderColor }
            Row {
              spacing: Commons.Style.spacing.sm
              Tile.ActionButton {
                iconText: card.expanded ? "\uf066" : "\uf065"
                label: panel.tr(card.expanded ? "Return to sidebar" : "Expand answer")
                onClicked: panel.service.expandedTile = card.expanded ? "" : card.modelData.winId
              }
              Tile.ActionButton {
                visible: card.modelData.prop("can-copy", false)
                iconText: card.modelData.prop("copied", false) ? "\uf00c" : "\uf0c5"
                label: panel.tr("Copy")
                onClicked: panel.service.client.call(card.modelData.winId, "copy-clicked", [])
              }
              Tile.ActionButton {
                iconText: "\uf00d"
                label: panel.tr("Close")
                onClicked: panel.service.client.call(card.modelData.winId, "close-clicked", [])
              }
            }
            Tile.Label {
              width: card.width
              wrapMode: Text.Wrap
              font.bold: true
              color: Commons.Color.accent
              text: card.modelData.prop("question-text", "") || card.modelData.prop("tile-title", "")
              visible: text !== ""
            }
            Tile.Label {
              width: card.width
              wrapMode: Text.Wrap
              text: card.modelData.prop("blocks", []).map(b => b["display-text"] || b.text || "").join("\n") || "..."
            }
          }
        }
      }
    }
  }
}
