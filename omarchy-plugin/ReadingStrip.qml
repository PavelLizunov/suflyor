pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import Quickshell
import Quickshell.Wayland
import qs.Commons as Commons
import qs.Ui as Ui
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
  // Allow Ctrl+C / text selection when the user clicks inside a reply.
  WlrLayershell.keyboardFocus: WlrKeyboardFocus.OnDemand
  color: Commons.Color.background
  readonly property bool readable: visible && service.captureReady
    && (!service.stealthRequested || service.stealthRuleApplied)
    && !(service.client.concealed || service.client.nativeDialogOpen)
  readonly property var tiles: !readable ? [] : service.client.windowList.filter(function(w) {
    const g = w.geometry || {}
    return w.type === "TileWindow" && w.visible && !(g.x < -10000 || g.y < -10000)
  }).sort((a,b) => b.prop("sequence", 0) - a.prop("sequence", 0))
  readonly property int latestSeq: tiles.length > 0 ? tiles[0].prop("sequence", 0) : -1
  property int seenSeq: -1
  property bool hasUnreadAbove: false
  property real pendingRestoreY: -1
  property bool restoringScroll: false

  function maybeRestoreScroll() {
    if (pendingRestoreY < 0) return
    if (stack.implicitHeight <= 0 || feed.height <= 0) return
    const maxY = Math.max(0, stack.implicitHeight - feed.height)
    if (maxY <= 0) return
    restoringScroll = true
    feed.contentY = Math.min(pendingRestoreY, maxY)
    restoringScroll = false
    if (maxY >= pendingRestoreY - 1) pendingRestoreY = -1
  }

  onLatestSeqChanged: {
    if (latestSeq < 0) {
      seenSeq = -1
      hasUnreadAbove = false
      // Preserve saved scroll across daemon reconnects; only clear when connected.
      if (service && service.client.connected && service.client.ready) {
        service.savedStripScroll = ({ seq: -1, contentY: 0 })
        pendingRestoreY = -1
      }
      feed.contentY = 0
      return
    }
    const saved = service ? service.savedStripScroll : null
    if (seenSeq < 0 && saved && saved.seq === latestSeq && saved.contentY > 0) {
      seenSeq = latestSeq
      hasUnreadAbove = false
      pendingRestoreY = saved.contentY
      Qt.callLater(panel.maybeRestoreScroll)
      return
    }
    if (latestSeq > seenSeq) {
      if (seenSeq < 0 || feed.contentY <= 24) {
        seenSeq = latestSeq
        hasUnreadAbove = false
        Qt.callLater(function() { feed.contentY = 0 })
      } else {
        hasUnreadAbove = true
      }
    }
  }
  function jumpToTop() {
    hasUnreadAbove = false
    seenSeq = latestSeq
    pendingRestoreY = -1
    feed.contentY = 0
  }
  function tr(msg) { return service.tr(msg, []) }

  ColumnLayout {
    anchors.fill: parent
    anchors.margins: Commons.Style.spacing.sm
    visible: panel.readable
    RowLayout {
      Layout.fillWidth: true
      spacing: Commons.Style.spacing.xs
      Tile.Label {
        visible: !panel.hasUnreadAbove || panel.width >= Commons.Style.space(220)
        Layout.fillWidth: !panel.hasUnreadAbove
        Layout.minimumWidth: 0
        text: "Suflyor"
        font.bold: true
        elide: Text.ElideRight
      }
      // Keep the "New answer" trigger inside the fixed header row so showing
      // it never shifts the feed viewport down by 29 px while the user reads.
      Rectangle {
        visible: panel.hasUnreadAbove
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitWidth: unreadRow.implicitWidth + Commons.Style.spacing.sm * 2
        implicitHeight: Commons.Style.space(30)
        clip: true
        radius: Commons.Style.cornerRadius
        color: Commons.Style.selectedAccentFill
        border.width: 1
        border.color: Commons.Color.accent
        activeFocusOnTab: true
        Accessible.role: Accessible.Button
        Accessible.name: panel.tr("New answer")
        Accessible.onPressAction: if (visible) panel.jumpToTop()
        Keys.onReturnPressed: panel.jumpToTop()
        Keys.onSpacePressed: panel.jumpToTop()
        RowLayout {
          id: unreadRow
          anchors.fill: parent
          anchors.leftMargin: Commons.Style.spacing.sm
          anchors.rightMargin: Commons.Style.spacing.sm
          spacing: Commons.Style.spacing.xs
          Tile.Label {
            text: "\uf062"
            color: Commons.Color.accent
            font.bold: true
          }
          Tile.Label {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: panel.tr("New answer")
            color: Commons.Color.accent
            font.bold: true
            elide: Text.ElideRight
            wrapMode: Text.NoWrap
          }
        }
        MouseArea {
          anchors.fill: parent
          cursorShape: Qt.PointingHandCursor
          onClicked: panel.jumpToTop()
        }
      }
      Tile.ActionButton {
        compact: true
        iconText: "\uf00d"
        label: panel.tr("Floating tiles")
        onClicked: panel.service.setStrip(0)
      }
    }
    Tile.Label {
      Layout.fillWidth: true
      visible: panel.tiles.length === 0
      text: panel.tr("Answers will appear here")
      color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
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
      property real lastHeight: 0
      onHeightChanged: if (panel.pendingRestoreY >= 0) Qt.callLater(panel.maybeRestoreScroll)
      onContentYChanged: {
        if (!panel.restoringScroll && panel.pendingRestoreY < 0 && panel.latestSeq >= 0 && panel.service) {
          panel.service.savedStripScroll = ({ seq: panel.latestSeq, contentY: contentY })
        }
        if (contentY <= 24 && panel.hasUnreadAbove) {
          panel.hasUnreadAbove = false
          panel.seenSeq = panel.latestSeq
        }
      }
      Column {
        id: stack
        width: feed.width
        spacing: Commons.Style.spacing.lg
        onImplicitHeightChanged: {
          const delta = implicitHeight - feed.lastHeight
          feed.lastHeight = implicitHeight
          if (panel.pendingRestoreY >= 0) {
            panel.maybeRestoreScroll()
            return
          }
          if (panel.hasUnreadAbove && feed.contentY > 24 && delta > 0 && !feed.dragging && !feed.flicking) {
            feed.contentY = Math.min(Math.max(0, implicitHeight - feed.height), feed.contentY + delta)
          }
        }
        Repeater {
          model: panel.tiles
          delegate: Column {
            id: card
            required property var modelData
            readonly property bool expanded: panel.service.expandedTile === modelData.winId
            readonly property var blocks: modelData.prop("blocks", [])
            width: stack.width
            spacing: Commons.Style.spacing.sm
            Rectangle { width: card.width; height: 1; color: Commons.Style.normalBorderColor }
            RowLayout {
              width: card.width
              spacing: Commons.Style.spacing.sm
              Tile.ActionButton {
                compact: true
                iconText: card.expanded ? "\uf066" : "\uf065"
                label: panel.tr(card.expanded ? "Return to sidebar" : "Expand answer")
                onClicked: panel.service.expandedTile = card.expanded ? "" : card.modelData.winId
              }
              Tile.ActionButton {
                compact: true
                visible: card.modelData.prop("can-copy", false)
                iconText: card.modelData.prop("copied", false) ? "\uf00c" : "\uf0c5"
                label: panel.tr("Copy")
                onClicked: panel.service.client.call(card.modelData.winId, "copy-clicked", [])
              }
              Tile.ActionButton {
                compact: true
                iconText: "\uf00d"
                label: panel.tr("Close")
                onClicked: panel.service.client.call(card.modelData.winId, "close-clicked", [])
              }
              Item { Layout.fillWidth: true }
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
              visible: card.blocks.length === 0
              text: "..."
              color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
            }
            Repeater {
              model: card.blocks
              delegate: Column {
                id: block
                required property var modelData
                required property int index
                readonly property int kind: modelData.kind
                readonly property bool code: kind === 5 && modelData.lang !== "user"
                readonly property bool userTurn: kind === 5 && modelData.lang === "user"
                readonly property bool boxed: kind === 5 || kind === 7
                width: card.width
                spacing: Commons.Style.spacing.xs
                visible: kind >= 0 && kind <= 7

                Ui.PanelSeparator { visible: block.kind === 6; width: block.width }
                Rectangle {
                  visible: block.kind !== 6 && block.kind >= 0 && block.kind <= 7
                  width: block.width
                  height: body.implicitHeight + (block.boxed ? Commons.Style.spacing.sm * 2 : 0)
                  color: block.userTurn ? Commons.Style.selectedAccentFill
                    : block.boxed ? Commons.Color.menu.background : "transparent"
                  border.width: block.boxed ? 1 : 0
                  border.color: block.userTurn ? Commons.Color.accent : Commons.Style.normalBorderColor
                  radius: Commons.Style.cornerRadius
                  clip: true
                  ColumnLayout {
                    id: body
                    x: block.boxed ? Commons.Style.spacing.sm : 0
                    y: block.boxed ? Commons.Style.spacing.sm : 0
                    width: parent.width - x * 2
                    spacing: Commons.Style.spacing.xs
                    Tile.Label {
                      visible: block.userTurn
                      text: panel.tr("You")
                      color: Commons.Color.accent
                      font.pixelSize: Commons.Style.font.caption
                      font.bold: true
                    }
                    RowLayout {
                      visible: block.code
                      Layout.fillWidth: true
                      Tile.Label {
                        Layout.fillWidth: true
                        text: block.modelData.lang || ""
                        color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
                        font.pixelSize: Commons.Style.font.caption
                        elide: Text.ElideRight
                        wrapMode: Text.NoWrap
                      }
                      Tile.ActionButton {
                        implicitWidth: Commons.Style.space(22)
                        implicitHeight: Commons.Style.space(20)
                        readonly property bool copied: card.modelData.prop("copied-block-index", -1) === block.index
                        iconText: copied ? "\uf00c" : "\uf0c5"
                        label: panel.tr(copied ? "copied" : "Copy")
                        foreground: copied ? Commons.Color.accent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
                        onClicked: panel.service.client.call(card.modelData.winId, "copy-block-clicked", [block.index, block.modelData.text || ""])
                      }
                    }
                    Flickable {
                      visible: block.code || block.kind === 7
                      Layout.fillWidth: true
                      Layout.minimumWidth: 0
                      implicitHeight: preText.implicitHeight
                      contentWidth: Math.max(width, preText.implicitWidth)
                      contentHeight: preText.implicitHeight
                      flickableDirection: Flickable.HorizontalFlick
                      boundsBehavior: Flickable.StopAtBounds
                      clip: true
                      Tile.SelectableText {
                        id: preText
                        width: Math.max(parent.width, implicitWidth)
                        service: panel.service
                        text: block.modelData["display-text"] || block.modelData.text || ""
                        sourceText: block.modelData.text || ""
                        noWrap: true
                        font.pixelSize: Commons.Style.font.bodySmall
                        onInteracted: card.modelData.interacted()
                        onCapture: function(anchor, cursor) {
                          panel.service.client.call(card.modelData.winId, "capture-selection", [block.index, anchor, cursor])
                        }
                      }
                    }
                    RowLayout {
                      visible: !block.code && block.kind !== 7
                      Layout.fillWidth: true
                      spacing: Commons.Style.spacing.xs
                      Layout.leftMargin: block.kind === 4 ? Commons.Style.spacing.md : 0
                      Tile.Label {
                        visible: block.kind === 4
                        text: "•"
                        color: Commons.Color.accent
                        Layout.alignment: Qt.AlignTop
                      }
                      Tile.SelectableText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        service: panel.service
                        text: block.modelData["display-text"] || block.modelData.text || ""
                        sourceText: block.modelData.text || ""
                        noWrap: false
                        font.pixelSize: block.kind === 1 ? Commons.Style.font.title
                          : block.kind === 2 ? Commons.Style.font.subtitle
                          : Commons.Style.font.body
                        font.bold: block.kind >= 1 && block.kind <= 3
                        onInteracted: card.modelData.interacted()
                        onCapture: function(anchor, cursor) {
                          panel.service.client.call(card.modelData.winId, "capture-selection", [block.index, anchor, cursor])
                        }
                      }
                    }
                  }
                }
              }
            }
          }
        }
      }
    }
  }
}
