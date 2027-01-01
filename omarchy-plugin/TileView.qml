pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "tile" as Tile

Item {
  id: root
  property var win
  property var service
  property int openMenus: 0
  property int readingSelections: 0
  property real pendingRestoreY: -1
  property bool restoringScroll: false
  function maybeRestoreScroll() {
    if (pendingRestoreY < 0 || !answer || !answer.contentItem) return
    const fl = answer.contentItem
    if (fl.contentHeight <= 0 || fl.height <= 0) return
    const maxY = Math.max(0, fl.contentHeight - fl.height)
    if (maxY <= 0) return
    restoringScroll = true
    fl.contentY = Math.min(pendingRestoreY, maxY)
    restoringScroll = false
    if (maxY >= pendingRestoreY - 1) pendingRestoreY = -1
  }
  function seedPendingRestore() {
    if (pendingRestoreY >= 0) return
    if (root.win && root.service && typeof root.service.restoreTileScroll === "function") {
      const saved = root.service.restoreTileScroll(root.win.winId, root.p("sequence", 0), root.p("question-text", ""))
      if (saved > 0) {
        pendingRestoreY = saved
        Qt.callLater(root.maybeRestoreScroll)
      }
    }
  }
  Component.onCompleted: seedPendingRestore()
  onWinChanged: seedPendingRestore()
  property bool autoCloseEnabled: false
  property bool autoClosePaused: false
  property real idleSecondsRemaining: 0
  readonly property bool idleHeld: interactionPoint.active || header.dragging || openMenus > 0 || readingSelections > 0
    || answerScrollBar.pressed || selectionScrollBar.pressed || definition.holdingScroll
  function interact() { if (root.win) root.win.interacted() }

  // Passive handlers observe activity without stealing clicks, selection or scrolling.
  PointHandler {
    id: interactionPoint
    target: null
    acceptedButtons: Qt.AllButtons
    onActiveChanged: root.interact()
    onPointChanged: if (active) root.interact()
  }
  HoverHandler {
    blocking: false
    onPointChanged: if (hovered) root.interact()
  }
  WheelHandler {
    target: null
    blocking: false
    onWheel: function(event) { root.interact(); event.accepted = false }
  }
  Keys.onPressed: function(event) { root.interact(); event.accepted = false }

  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function set(name, value) { if (root.win && root.service) root.service.client.set(root.win.winId, name, value) }
  function call(name, args, done) { if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [], done) }
  property bool submitting: false
  function submit(draft) {
    if (!root.win || !root.service || root.submitting || root.p("followup-busy", false) || !draft.trim()) return
    root.submitting = true
    root.call("followup-submitted", [draft], function(accepted, error) {
      root.submitting = false
      if (!error && accepted && root.p("followup-text", "") === draft)
        root.set("followup-text", "")
    })
  }

  readonly property bool selecting: p("select-mode", false)
  readonly property bool capturing: p("capture-pending", false)
  readonly property bool memoryVisible: p("marked-count", 0) >= 1 || capturing
  readonly property string voiceNotice: p("voice-notice", "")
  readonly property string audioNotice: voiceNotice || (p("speak-error", false) && service
    ? service.tr("Read-aloud is unavailable. Check the installed voice and try again.", []) : "")
  readonly property bool compact: height < Commons.Style.space(320)
    || ((memoryVisible || audioNotice !== "") && height < Commons.Style.space(420))
  readonly property bool definitionOnly: definition.visible && compact
  readonly property bool showTrigger: !definition.visible && p("trigger-label", "") !== ""
    && p("trigger-label", "").toLowerCase() !== p("tile-title", "Untitled tile").toLowerCase()
  readonly property real gutter: Commons.Style.space(14)
  readonly property string triggerTone: p("trigger-tone", "accent")
  readonly property color triggerColor: {
    if (triggerTone === "accent") return Commons.Color.accent
    if (triggerTone === "red") return Commons.Color.urgent
    // Quattro exposes no categorical palette. Derive its named hues from the
    // current accent's saturation/lightness rather than importing Slint colors.
    var hues = { violet: 0.75, sky: 0.55, green: 0.39, cyan: 0.5, orange: 0.08 }
    return Qt.hsla(hues[triggerTone] === undefined ? Commons.Color.accent.hslHue : hues[triggerTone],
                   Math.max(0.45, Commons.Color.accent.hslSaturation),
                   Commons.Color.background.hslLightness > 0.5 ? Math.min(0.4, Commons.Color.accent.hslLightness)
                     : Math.max(0.65, Math.min(0.8, Commons.Color.accent.hslLightness)), 1)
  }

  implicitWidth: Commons.Style.space(460)
  implicitHeight: Commons.Style.space(360)
  Accessible.name: root.service ? root.service.tr("tile", []) : ""

  Rectangle {
    objectName: "tile-frame"
    anchors.fill: parent
    color: Commons.Color.popups.background
    border.color: Commons.Style.normalBorderColor
    radius: Commons.Style.cornerRadius
    // Slint fades the entire card, including its chrome and descendants.
    opacity: root.p("body-opacity", 1)
    clip: true
    ColumnLayout {
      anchors.fill: parent
      anchors.margins: root.compact ? Commons.Style.spacing.sm : Commons.Style.spacing.xxl
      spacing: root.compact ? Commons.Style.spacing.xs : Commons.Style.spacing.lg
      Tile.Header {
        id: header
        Layout.fillWidth: true
        view: root
      }
      Tile.Label {
        visible: header.statusBelow
        Layout.fillWidth: true
        text: header.statusText
        font.pixelSize: Commons.Style.font.caption
        font.bold: header.stealthState === 2
        color: header.stealthState === 2 ? Commons.Color.urgent : Commons.Color.foreground
      }
      Ui.PanelSeparator { Layout.fillWidth: true; visible: !root.compact }
      RowLayout {
        Layout.fillWidth: true
        visible: root.audioNotice !== ""
        spacing: Commons.Style.spacing.sm
        Controls.ScrollView {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          Layout.preferredHeight: Math.min(feedback.implicitHeight, Commons.Style.space(root.compact ? 38 : 62))
          contentWidth: availableWidth
          clip: true
          Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
          Controls.ScrollBar.vertical: Controls.ScrollBar { id: noticeScroll }
          Tile.Label {
            id: feedback
            width: parent ? Math.max(0, parent.width - noticeScroll.width) : 0
            text: root.audioNotice
            font.pixelSize: Commons.Style.font.caption
            color: Commons.Color.foreground
            Accessible.role: Accessible.AlertMessage
          }
        }
        Tile.ActionButton {
          iconName: "x"
          label: root.service ? root.service.tr("Dismiss audio message", []) : ""
          onClicked: {
            if (root.voiceNotice !== "") root.set("voice-notice", "")
            else root.set("speak-error", false)
          }
        }
      }
      Controls.ScrollView {
        id: answer
        visible: !root.selecting && !root.definitionOnly
        clip: true
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        contentWidth: availableWidth
        Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
        Controls.ScrollBar.vertical: Controls.ScrollBar { id: answerScrollBar }
        Connections {
          target: answer.contentItem || null
          function onContentYChanged() {
            if (!root.restoringScroll && root.pendingRestoreY < 0 && root.win && root.service
                && typeof root.service.saveTileScroll === "function" && answer.contentItem) {
              root.service.saveTileScroll(root.win.winId, root.p("sequence", 0), root.p("question-text", ""), answer.contentItem.contentY)
            }
          }
          function onContentHeightChanged() {
            if (root.pendingRestoreY >= 0) Qt.callLater(root.maybeRestoreScroll)
          }
          function onHeightChanged() {
            if (root.pendingRestoreY >= 0) Qt.callLater(root.maybeRestoreScroll)
          }
        }
        // Scroll the full prompt with the response. A long prompt should
        // neither evict the answer on small tiles nor lose its last lines.
        Column {
          width: Math.max(0, answer.availableWidth - root.gutter)
          spacing: Commons.Style.spacing.lg
          Rectangle {
            visible: root.p("question-text", "") !== ""
            width: parent.width
            height: question.implicitHeight + Commons.Style.spacing.sm * 2
            color: Commons.Style.selectedAccentFill
            radius: Commons.Style.cornerRadius
            Tile.Label {
              id: question
              x: Commons.Style.spacing.lg
              y: Commons.Style.spacing.sm
              width: Math.max(0, parent.width - x * 2)
              text: root.p("question-text", "")
              font.bold: true
            }
          }
          RowLayout {
            visible: root.showTrigger || header.sourceBelow
            width: parent.width
            spacing: Commons.Style.spacing.lg
            Rectangle {
              visible: root.showTrigger
              Layout.preferredWidth: trigger.implicitWidth + Commons.Style.spacing.lg * 2
              Layout.maximumWidth: parent.width
              Layout.minimumWidth: 0
              implicitHeight: Math.max(Commons.Style.space(22), trigger.implicitHeight + Commons.Style.spacing.xs * 2)
              radius: Commons.Style.cornerRadius
              color: Commons.Util.alpha(root.triggerColor, Commons.Style.selectedFillAlpha)
              border.color: root.triggerColor
              Tile.Label {
                id: trigger
                anchors.fill: parent
                anchors.leftMargin: Commons.Style.spacing.lg
                anchors.rightMargin: Commons.Style.spacing.lg
                text: root.p("trigger-label", "")
                font.pixelSize: Commons.Style.font.caption
                font.bold: true
                color: root.triggerColor
                elide: Text.ElideRight
                wrapMode: Text.NoWrap
                verticalAlignment: Text.AlignVCenter
              }
            }
            Tile.Label {
              visible: header.sourceBelow
              Layout.fillWidth: true
              Layout.minimumWidth: 0
              text: header.sourceText
              font.pixelSize: Commons.Style.font.caption
              color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
              horizontalAlignment: Text.AlignRight
            }
            Item { visible: !header.sourceBelow; Layout.fillWidth: true }
          }
          Tile.MarkdownBlocks {
            width: parent.width
            view: root
          }
        }
      }
      Tile.TermPanel {
        id: definition
        visible: root.p("term-path", []).length > 0 && !root.selecting
        Layout.fillWidth: true
        // On a short tile, Close definition takes the reader back to the
        // same answer and scroll offset, leaving the player and draft usable.
        Layout.fillHeight: root.definitionOnly
        Layout.minimumHeight: root.definitionOnly ? 0 : Commons.Style.space(68)
        Layout.maximumHeight: root.definitionOnly ? root.height
          : Math.min(Commons.Style.space(200), root.height * (root.p("speak-active", false) ? 0.35 : 0.5))
        view: root
      }
      Tile.Label {
        visible: root.selecting && !root.capturing && root.p("select-shortened", false)
        Layout.fillWidth: true
        text: root.service.tr("Only the beginning is shown. Switch to Rich view for the full answer.", [])
        color: Commons.Color.urgent
        font.pixelSize: Commons.Style.font.caption
      }
      Flickable {
        id: selection
        visible: root.selecting && !root.capturing
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        Controls.ScrollBar.vertical: Controls.ScrollBar { id: selectionScrollBar }
        // TextArea's native Flickable integration keeps drag selection scrolling
        // even while the pointer is held still beyond the viewport edge.
        Controls.TextArea.flickable: Tile.SelectableText {
          service: root.service
          onInteracted: root.interact()
          onReadingChanged: root.readingSelections += reading ? 1 : -1
          text: root.p("select-text", "")
          onCapture: function(anchor, cursor) { root.call("capture-selection", [-1, anchor, cursor]) }
        }
      }
      Tile.MemoryPanel {
        visible: root.memoryVisible
        Layout.fillWidth: true
        Layout.fillHeight: root.selecting && root.capturing
        view: root
      }
      Tile.Player {
        visible: root.p("speak-active", false)
        Layout.fillWidth: true
        view: root
      }
      Tile.FollowupRow {
        visible: root.p("convo-id", -1) >= 0
        Layout.fillWidth: true
        view: root
      }
      Tile.Label {
        objectName: "tile-close-countdown"
        font.features: ({ "tnum": 1 })
        visible: root.autoCloseEnabled
        Layout.fillWidth: true
        text: root.autoClosePaused ? root.service.tr("Auto-close paused", [])
          : root.service.tr("Closes in {} s", [root.idleSecondsRemaining.toLocaleString(Qt.locale(root.service.locale), "f", 1)])
        color: !root.autoClosePaused && root.idleSecondsRemaining <= 5 ? Commons.Color.urgent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
        font.pixelSize: Commons.Style.font.caption
        horizontalAlignment: Text.AlignRight
        wrapMode: Text.NoWrap
        elide: Text.ElideRight
      }
    }
  }
}
