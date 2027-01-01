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
  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function set(name, value) { if (root.win && root.service) root.service.client.set(root.win.winId, name, value) }
  function call(name, args) { if (root.win && root.service) root.service.client.call(root.win.winId, name, args || []) }
  readonly property bool managing: p("storage-open", false)
  readonly property int operation: root.p("storage-action", -1)
  readonly property bool unavailable: root.p("unavailable", false)
  readonly property int selection: root.p("selected-index", 0)
  readonly property bool canOpen: !unavailable && !managing && !confirming && renamingIndex < 0
    && selection >= 0 && selection < results.rows.length && !!results.rows[selection]
  function prepare(action) {
    if (!working && !unavailable && confirmation === "") call("storage-prepare", [action])
  }
  readonly property bool working: p("storage-busy", false)
  readonly property string confirmation: p("storage-confirmation", "")
  function tr(text) { return root.service ? root.service.tr(text, []) : "" }
  function focusSearch() { search.forceActiveFocus() }
  function ensureRowVisible(idx) {
    if (idx < 0 || idx >= results.count) return
    results.positionViewAtIndex(idx, ListView.Contain)
    if (!root.managing && root.p("selected-index", 0) !== idx) root.set("selected-index", idx)
  }
  readonly property bool transcriptOpen: {
    const t = root.service ? root.service.client.first("TranscriptWindow") : null
    return !!t && t.visible
  }
  onTranscriptOpenChanged: {
    if (!transcriptOpen && root.win && root.win.visible) Qt.callLater(root.focusSearch)
  }
  function dismiss() {
    if (root.confirmation !== "") call("storage-confirm", [false])
    else if (p("confirm-resummary-index", -1) !== -1) call("resummary-cancelled")
    else if (p("confirm-delete-index", -1) !== -1) call("delete-cancelled")
    else if (p("renaming-index", -1) !== -1) call("rename-cancelled")
    else call("close-requested")
  }
  readonly property bool confirming: p("confirm-delete-index", -1) !== -1 || p("confirm-resummary-index", -1) !== -1
  readonly property int renamingIndex: p("renaming-index", -1)
  onConfirmingChanged: if (!confirming) Qt.callLater(root.focusSearch)
  onRenamingIndexChanged: if (renamingIndex === -1) Qt.callLater(root.focusSearch)
  implicitWidth: Commons.Style.space(860)
  implicitHeight: Commons.Style.space(600)
  focus: true
  Keys.onEscapePressed: function(event) { root.dismiss(); event.accepted = true }
  onWinChanged: if (win) Qt.callLater(root.focusSearch)
  Connections {
    target: root.win || null
    function onFocusRequested() { root.focusSearch() }
    function onVisibleChanged() { if (root.win.visible) root.focusSearch() }
  }
  Connections {
    target: root.service ? root.service.client : null
    function onInvoked(w, name, args) {
      if (w !== root.win) return
      if (name === "focus") root.focusSearch()
      else if (name === "clear-focus") { root.forceActiveFocus(); search.focus = false; root.focus = false }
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
      spacing: Commons.Style.spacing.lg
      enabled: !root.confirming && root.confirmation === "" && !root.working
      Archive.Header {
        Layout.fillWidth: true
        view: root
        icon: "\uf187"
        title: !root.service ? "" : root.p("summary", "") === ""
          ? root.service.tr("Session archive", []) : root.service.tr("Session archive ({})", [root.p("summary", "")])
      }
      RowLayout {
        Layout.fillWidth: true
        Ui.TextField {
          id: search
          Accessible.name: placeholderText
          enabled: root.renamingIndex < 0 && (!root.unavailable || text !== "")
          Layout.minimumWidth: 0
          Layout.fillWidth: true
          placeholderText: root.service ? root.service.tr("Search transcripts and AI answers…", []) : ""
          text: root.p("query", "")
          onTextEdited: {
            results.positionViewAtBeginning()
            root.set("query", text)
            root.set("notice", "")
            root.call("query-changed", [text])
            root.set("selected-index", 0)
          }
          onAccepted: {
            if (root.canOpen) root.call("result-activated", [root.selection, results.rows[root.selection].id])
          }
        }
        Ui.Button {
          focusable: true
          text: root.tr(root.managing ? "Done" : "Manage recordings")
          visible: !root.unavailable
          enabled: !root.p("retranscribe-busy", false) && root.renamingIndex < 0
          onClicked: {
            root.set("storage-open", !root.managing)
            root.call("rename-cancelled")
            root.set("notice", "")
            root.call("storage-select", [-1, ""])
          }
        }
      }
      RowLayout {
        visible: root.managing && !root.working && !root.unavailable
        Layout.fillWidth: true
        Tile.Label { Layout.fillWidth: true; text: root.p("storage-summary", "") }
        Ui.TextField {
          id: quantity
          visible: search.text === ""
          Layout.preferredWidth: Commons.Style.space(64)
          Accessible.name: root.tr("Number of sessions")
          text: root.p("storage-limit", "5")
          validator: IntValidator { bottom: 1; top: 300 }
          onTextEdited: root.set("storage-limit", text)
        }
        Ui.Button {
          focusable: true
          visible: search.text === ""
          text: root.tr("Select latest")
          enabled: quantity.acceptableInput && results.rows.length > 0
          onClicked: root.call("storage-select", [-2, ""])
        }
        Ui.Button {
          focusable: true
          enabled: root.p("storage-count", 0) > 0
          text: root.tr("Clear selection")
          onClicked: root.call("storage-select", [-1, ""])
        }
      }
      GridLayout {
        visible: root.managing && !root.working && !root.unavailable
        enabled: root.p("storage-count", 0) > 0
        Layout.fillWidth: true
        columns: width > Commons.Style.space(760) ? 4 : 2
        Archive.Action { text: root.tr("Archive audio"); onClicked: root.prepare(0) }
        Archive.Action { text: root.tr("Restore audio"); onClicked: root.prepare(1) }
        Archive.Action { text: root.tr("Delete audio only"); onClicked: root.prepare(2) }
        Archive.Action { text: root.tr("Delete sessions"); onClicked: root.prepare(3) }
      }
      Tile.Label { visible: root.working; text: root.tr("Processing recordings…") }
      Ui.PanelSeparator { Layout.fillWidth: true }
      Tile.Label {
        visible: root.p("retranscribe-busy", false)
        Layout.fillWidth: true
        text: root.p("retranscribe-status", "")
        color: Commons.Color.accent
        horizontalAlignment: Text.AlignHCenter
      }
      Tile.Label {
        visible: !root.p("retranscribe-busy", false) && root.p("notice", "") !== ""
        Layout.fillWidth: true
        text: root.p("notice", "")
        color: root.p("notice-ok", false) ? Commons.Color.foreground : Commons.Color.urgent
        horizontalAlignment: Text.AlignHCenter
      }
      Tile.Label {
        visible: !root.managing && !root.unavailable && root.p("stt-is-cloud", false) && !root.p("retranscribe-busy", false)
        Layout.fillWidth: true
        text: root.service ? root.service.tr("Creating a summary sends saved audio to cloud speech recognition.", []) : ""
        color: Commons.Color.urgent
        horizontalAlignment: Text.AlignHCenter
      }
      Tile.Label {
        visible: root.unavailable
        Layout.fillWidth: true
        Layout.fillHeight: true
        text: root.tr("The session catalog could not be opened. Press Close, then reopen Session archive to try again.")
        color: Commons.Color.foreground
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
      }
      ListView {
        id: results
        visible: !root.unavailable
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: 0
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        keyNavigationEnabled: false
        spacing: Commons.Style.spacing.sm
        // A press must never finish on a different session. Replace the
        // delegate model on identity changes, even for equal-sized pages.
        // A title or selection update keeps the editor and scroll position.
        readonly property var rows: root.p("results", [])
        property var rowIds: []
        onRowsChanged: {
          if (rows.length !== rowIds.length || rows.some((row, i) => row.id !== rowIds[i]))
            rowIds = rows.map(row => row.id)
        }
        model: rowIds
        Controls.ScrollBar.vertical: Controls.ScrollBar { policy: Controls.ScrollBar.AsNeeded }
        Tile.Label {
          visible: results.count === 0
          width: Math.max(0, results.width - Commons.Style.spacing.xxl)
          wrapMode: Text.NoWrap
          elide: Text.ElideRight
          text: !root.service ? "" : root.p("query", "") === "" ? root.service.tr("No archived sessions yet.", [])
            : root.service.tr("No matches for \"{}\".", [root.p("query", "")])
          color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
          horizontalAlignment: Text.AlignHCenter
        }
        delegate: Archive.SessionRow {
          required property int index
          width: Math.max(0, results.width - Commons.Style.spacing.xxl)
          view: root
          row: results.rows[index] || ({})
          rowIndex: index
        }
      }
      Tile.Label {
        Layout.fillWidth: true
        visible: !root.managing && !root.confirming
        text: root.renamingIndex >= 0 ? root.tr(root.p("name-pending", false) ? "Esc to cancel" : "Enter to save, Esc to cancel.")
          : root.tr(root.canOpen ? "Esc to close · Enter / click to open a session" : "Esc to close")
        color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
        font.pixelSize: Commons.Style.font.caption
        horizontalAlignment: Text.AlignHCenter
      }
    }
  }
  Archive.Confirmation {
    anchors.fill: parent
    visible: root.confirmation !== ""
    view: root
    title: root.tr("Manage recordings")
    explanation: root.confirmation
    destructive: root.operation >= 2
    canAccept: root.operation >= 0 && root.operation <= 3 && !root.working && !root.unavailable
    acceptText: root.tr(["Archive audio", "Restore audio", "Delete audio only", "Delete sessions"][root.operation] || "Confirm")
    onAccepted: root.call("storage-confirm", [true])
    onCancelled: root.call("storage-confirm", [false])
  }
  Archive.Confirmation {
    anchors.fill: parent
    visible: root.p("confirm-delete-index", -1) !== -1
    view: root
    destructive: true
    title: root.service ? root.service.tr("Delete session?", []) : ""
    subject: root.p("confirm-delete-title", "")
    explanation: root.service ? root.service.tr("Irreversible — transcript, audio and summary are erased.", []) : ""
    acceptText: root.service ? root.service.tr("Delete", []) : ""
    onAccepted: root.call("delete-confirmed", [root.p("confirm-delete-index", -1)])
    onCancelled: root.call("delete-cancelled")
  }
  Archive.Confirmation {
    anchors.fill: parent
    visible: root.p("confirm-resummary-index", -1) !== -1
    view: root
    title: root.service ? root.service.tr("Recreate summary?", []) : ""
    subject: root.p("confirm-resummary-title", "")
    explanation: root.service ? root.service.tr("A summary already exists — recreate it?", []) : ""
    acceptText: root.service ? root.service.tr("Recreate", []) : ""
    onAccepted: root.call("resummary-confirmed", [root.p("confirm-resummary-index", -1)])
    onCancelled: root.call("resummary-cancelled")
  }
}
