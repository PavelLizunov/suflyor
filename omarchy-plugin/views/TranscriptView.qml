pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "../tile" as Tile
import "archive" as Archive

Item {
  id: root
  property var win
  property var service
  // mark-anchor and capture-line-index are host-owned bookkeeping: Rust owns
  // range marking and capture reseeding. start-ms is likewise consumed by
  // play-line in Rust, not by this view. Drag callbacks are replaced by AuxLayer.
  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function set(name, value) { if (root.win && root.service) root.service.client.set(root.win.winId, name, value) }
  function call(name, args) { if (root.win && root.service) root.service.client.call(root.win.winId, name, args || []) }
  // The wire uses Slint #rrggbbaa; Qt's eight-digit color string is #aarrggbb.
  function wireColor(value) {
    return typeof value === "string" && /^#[0-9a-fA-F]{8}$/.test(value)
      ? "#" + value.slice(7, 9) + value.slice(1, 7) : (value || Commons.Color.accent)
  }
  function scrollToLine(index) {
    if (root.p("lines", []).length === 0) return
    lines.positionViewAtIndex(Math.max(0, Math.min(index, root.p("lines", []).length - 1)), ListView.Center)
  }
  function dismiss() {
    if (root.p("confirm-rediar", false)) root.set("confirm-rediar", false)
    else root.call("close-requested")
  }
  readonly property bool speakerTools: p("can-diarize", false) || p("has-diarization", false) || p("needs-diar-models", false)
  readonly property bool speakerJob: p("diarizing", false) || p("installing-diar-models", false)
  readonly property bool canCopySelection: {
    const count = root.p("checked-count", -1)
    if (count >= 0) return count > 0
    // Older hosts only publish the per-line flags.
    const rows = root.p("lines", [])
    for (let i = 0; i < rows.length; ++i) if (rows[i].checked) return true
    return false
  }
  readonly property int matches: root.p("search-count", 0)
  property bool showSpeakers: false
  function focusWindow() {
    if (search.visible) search.forceActiveFocus()
    else root.forceActiveFocus()
  }
  readonly property bool confirming: p("confirm-rediar", false)
  onConfirmingChanged: if (!confirming) Qt.callLater(root.focusWindow)
  implicitWidth: Commons.Style.space(900)
  implicitHeight: Commons.Style.space(640)
  focus: true
  Keys.onEscapePressed: function(event) { root.dismiss(); event.accepted = true }
  onWinChanged: {
    showSpeakers = false
    if (win) Qt.callLater(root.focusWindow)
  }
  Connections {
    target: root.win || null
    function onFocusRequested() { root.focusWindow() }
    function onVisibleChanged() {
      if (root.win.visible) Qt.callLater(root.focusWindow)
      else root.showSpeakers = false
    }
  }
  Connections {
    target: root.service ? root.service.client : null
    function onInvoked(w, name, args) {
      if (w !== root.win) return
      if (name === "scroll-to-line") root.scrollToLine(args[0])
      else if (name === "focus") root.focusWindow()
      else if (name === "clear-focus") { root.forceActiveFocus(); root.focus = false }
    }
  }
  Rectangle {
    anchors.fill: parent
    color: Commons.Color.background
    border.color: Commons.Style.normalBorderColor
    radius: Commons.Style.cornerRadius
    ColumnLayout {
      anchors.fill: parent
      anchors.margins: Commons.Style.spacing.xxl
      spacing: Commons.Style.spacing.sm
      enabled: !root.p("confirm-rediar", false)
      Archive.Header {
        Layout.fillWidth: true
        view: root
        icon: "\uf15c"
        title: root.service ? root.service.tr("Transcript", []) : ""
        note: root.p("heading", "")
      }
      Ui.PanelSeparator { Layout.fillWidth: true }
      RowLayout {
        visible: !root.p("empty", false)
        Layout.fillWidth: true
        // Match wrapped buttons within the row and leave spare height for the transcript.
        Layout.fillHeight: false
        spacing: Commons.Style.spacing.sm
        Archive.Action {
          iconText: "\uf0c5"
          text: root.service ? root.service.tr(root.p("copied", false) ? "Copied [ok]" : "Copy all", []) : ""
          onClicked: root.call("copy-all-requested")
        }
        Archive.Action {
          iconText: "\uf0c5"
          enabled: root.canCopySelection
          text: root.service ? root.service.tr(root.p("selection-copied", false) ? "Copied [ok]" : "Copy selected", []) : ""
          onClicked: root.call("copy-selected-requested")
        }
        Ui.Toggle {
          Layout.preferredWidth: Commons.Style.space(260)
          implicitHeight: Commons.Style.space(36)
          titleSize: Commons.Style.font.body
          label: root.service ? root.service.tr("with timecodes [mm:ss]", []) : ""
          checked: root.p("with-timecodes", false)
          onClicked: root.set("with-timecodes", !root.p("with-timecodes", false))
        }
      }
      RowLayout {
        visible: !root.p("empty", false)
        Layout.fillWidth: true
        spacing: Commons.Style.spacing.sm
        Ui.TextField {
          id: search
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          text: root.p("search-query", "")
          placeholderText: root.service ? root.service.tr(root.p("has-audio", false) ? "Search the transcript. Press Enter to play a match." : "Search in transcript", []) : ""
          onTextEdited: {
            root.set("search-query", text)
            root.call("search-edited", [text])
          }
          onAccepted: if (text.trim()) root.call("search-jump", [1])
        }
        Tile.Label {
          visible: root.p("search-query", "") !== ""
          text: !root.service ? "" : root.matches === 0 ? root.service.tr("No matches", [])
            : root.p("search-pos", 0) === 0 ? root.service.tr("Matches: {}", [root.matches])
            : root.p("search-pos", 0) + " / " + root.matches
          color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
          font.pixelSize: Commons.Style.font.caption
        }
        Tile.ActionButton {
          iconText: "\uf104"
          enabled: root.matches > 0
          label: root.service ? root.service.tr("Previous match", []) : ""
          onClicked: root.call("search-jump", [-1])
        }
        Tile.ActionButton {
          iconText: "\uf105"
          enabled: root.matches > 0
          label: root.service ? root.service.tr("Next match", []) : ""
          onClicked: root.call("search-jump", [1])
        }
        Ui.Button {
          visible: root.speakerTools || root.speakerJob
          enabled: !root.speakerJob
          focusable: true
          bordered: true
          selected: diarization.visible
          text: root.service ? root.service.tr("Speaker detection", []) : ""
          iconText: diarization.visible ? "\uf106" : "\uf107"
          onClicked: root.showSpeakers = !root.showSpeakers
        }
      }
      // Keep every diarization state reachable without letting an eight-speaker
      // toolbar or long backend status consume the transcript's viewport.
      Controls.ScrollView {
        id: diarization
        visible: !root.p("empty", false) && (root.speakerJob || (root.speakerTools && root.showSpeakers))
        Layout.fillWidth: true
        Layout.preferredHeight: Math.min(diarControls.implicitHeight, root.height * 0.36)
        Layout.minimumHeight: 0
        contentWidth: availableWidth
        clip: true
        Controls.ScrollBar.horizontal.policy: Controls.ScrollBar.AlwaysOff
        Archive.Diarization {
          id: diarControls
          width: Math.max(0, diarization.availableWidth - Commons.Style.spacing.xxl)
          view: root
        }
      }
      Ui.Button {
        visible: !root.p("empty", false)
        Layout.fillWidth: true
        focusable: true
        leftAlign: true
        iconText: root.p("all-selected", false) ? "\uf046" : "\uf096"
        text: root.service ? root.service.tr("Select all", []) : ""
        Accessible.role: Accessible.CheckBox
        Accessible.name: text
        Accessible.checkable: true
        Accessible.checked: root.p("all-selected", false)
        onClicked: root.call("toggle-all", [!root.p("all-selected", false)])
      }
      Tile.Label {
        visible: root.p("empty", false)
        Layout.fillWidth: true
        Layout.fillHeight: true
        text: root.service ? root.service.tr("Transcript not saved", []) : ""
        color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
      }
      ListView {
        id: lines
        Layout.fillWidth: true
        Layout.fillHeight: !root.p("empty", false)
        Layout.preferredHeight: root.p("empty", false) ? 0 : Commons.Style.space(200)
        // Keep neighboring transcript lines readable even when the memory draft
        // opens in a short window (e.g. 630×405 with large font).
        Layout.minimumHeight: root.p("empty", false) ? 0 : Math.min(Commons.Style.space(96), Math.max(Commons.Style.space(48), root.height * 0.24))
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        // Model updates replace the wire array (marks, search and speaker names).
        // Keep delegates/scroll/selection alive when only row data changes.
        model: root.p("lines", []).length
        spacing: Commons.Style.spacing.xs
        Controls.ScrollBar.vertical: Controls.ScrollBar { policy: Controls.ScrollBar.AsNeeded }
        delegate: Archive.TranscriptRow {
          required property int index
          view: root
          line: root.p("lines", [])[index] || ({})
          lineIndex: index
        }
      }
      Archive.TranscriptMemory {
        visible: root.p("marked-count", 0) >= 1 || root.p("capture-pending", false)
        Layout.fillWidth: true
        view: root
      }
      Tile.Label {
        visible: root.p("overflow-count", 0) > 0
        Layout.fillWidth: true
        text: root.service ? root.service.tr("{} more lines not shown - use 'Copy all' for the full transcript", [root.p("overflow-count", 0)]) : ""
        color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
        font.pixelSize: Commons.Style.font.caption
        horizontalAlignment: Text.AlignHCenter
      }
      Tile.Label {
        visible: root.p("playback-status", "") !== ""
        Layout.fillWidth: true
        text: root.p("playback-status", "")
        color: Commons.Color.urgent
      }
      Archive.TranscriptPlayer {
        visible: root.p("has-audio", false)
        Layout.fillWidth: true
        view: root
      }
      Tile.Label {
        visible: !root.p("empty", false) && !root.p("has-audio", false)
        Layout.fillWidth: true
        text: root.service ? root.service.tr(root.p("audio-archived", false)
          ? "Audio is compressed in the archive. Restore it in Session archive to play."
          : "Audio not saved", []) : ""
        color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
        font.pixelSize: Commons.Style.font.caption
        horizontalAlignment: Text.AlignHCenter
      }
    }
  }
  Archive.Confirmation {
    anchors.fill: parent
    visible: root.p("confirm-rediar", false)
    view: root
    title: root.service ? root.service.tr("Re-detect speakers?", []) : ""
    explanation: root.service ? root.service.tr("Speaker names you set will be reset.", []) : ""
    acceptText: root.service ? root.service.tr("Re-detect", []) : ""
    onAccepted: {
      root.set("confirm-rediar", false)
      root.call("run-diarization")
    }
    onCancelled: root.set("confirm-rediar", false)
  }
}
