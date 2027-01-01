pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "../../tile" as Tile
import "../../icons" as Icons

Rectangle {
  id: root
  required property var view
  required property var row
  required property int rowIndex
  readonly property bool renaming: view.p("renaming-index", -1) === rowIndex
  readonly property bool pending: renaming && view.p("name-pending", false)
  readonly property bool canRename: view.renamingIndex < 0
  readonly property bool blocked: view.managing && !!view.p("storage-blocked", [])[rowIndex]
  readonly property bool mayActivate: canRename && !blocked && !!row.id
  function activate() {
    if (mayActivate) view.call(view.managing ? "storage-select" : "result-activated", [rowIndex, row.id])
  }
  activeFocusOnTab: mayActivate
  onActiveFocusChanged: if (activeFocus) view.ensureRowVisible(rowIndex)
  Accessible.role: view.managing ? Accessible.CheckBox : Accessible.Button
  Accessible.name: row.title || ""
  Accessible.checkable: view.managing
  Accessible.checked: view.managing && selected
  Accessible.onPressAction: activate()
  Keys.onReturnPressed: activate()
  Keys.onEnterPressed: activate()
  Keys.onSpacePressed: activate()
  readonly property bool selected: view.managing ? !!view.p("storage-marks", [])[rowIndex] : view.p("selected-index", 0) === rowIndex
  implicitHeight: content.implicitHeight + Commons.Style.spacing.lg * 2
  color: selected ? Commons.Style.selectedAccentFill : "transparent"
  border.color: activeFocus ? Commons.Color.foreground : selected ? Commons.Color.accent : Commons.Style.normalBorderColor
  radius: Commons.Style.cornerRadius
  MouseArea {
    // Only the header and subtitle open a session. Gaps between actions are inert.
    width: parent.width
    height: root.view.managing ? parent.height : content.y + subtitle.y + subtitle.height
    enabled: root.mayActivate
    cursorShape: Qt.PointingHandCursor
    onClicked: root.activate()
  }
  ColumnLayout {
    id: content
    anchors { left: parent.left; right: parent.right; top: parent.top; margins: Commons.Style.spacing.lg }
    spacing: Commons.Style.spacing.sm
    RowLayout {
      Layout.fillWidth: true
      spacing: Commons.Style.spacing.sm
      Tile.Label {
        visible: root.pending
        Layout.fillWidth: true
        color: Commons.Color.accent
        text: root.view.tr("Suggesting a name…")
      }
      Ui.TextField {
        id: rename
        visible: root.renaming && !root.pending
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        text: root.view.p("rename-text", "")
        placeholderText: root.view.service ? root.view.service.tr("Session name", []) : ""
        onTextEdited: root.view.set("rename-text", text)
        onAccepted: root.view.call("rename-confirmed", [root.rowIndex, root.row.id, rename.text])
        onVisibleChanged: if (visible) Qt.callLater(function() { if (rename.visible) rename.forceActiveFocus() })
      }
      Ui.Button {
        focusable: true
        visible: root.renaming && !root.pending
        iconText: "\uf00c"
        text: root.view.tr("Save name")
        bordered: true
        onClicked: root.view.call("rename-confirmed", [root.rowIndex, root.row.id, rename.text])
      }
      Ui.Button {
        focusable: true
        visible: root.renaming
        iconText: "\uf00d"
        text: root.view.tr("Cancel")
        bordered: true
        onClicked: root.view.call("rename-cancelled")
      }
      Rectangle {
        visible: root.view.managing
        implicitWidth: Commons.Style.space(18)
        implicitHeight: implicitWidth
        radius: Commons.Style.space(4)
        border.color: root.blocked ? Commons.Style.normalBorderColor : root.selected ? Commons.Color.accent : Commons.Color.foreground
        color: root.selected ? Commons.Color.accent : "transparent"
        Icons.ProjectIcon {
          anchors.centerIn: parent
          visible: root.selected
          color: Commons.Color.background
          name: "check"
          Accessible.ignored: true
        }
      }
      Tile.Label {
        visible: !root.renaming
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        text: root.row.title || ""
        font.bold: true
        color: root.blocked ? Commons.Util.alpha(Commons.Color.foreground, 0.78) : Commons.Color.foreground
        wrapMode: Text.NoWrap
        elide: Text.ElideRight
      }
      Tile.Label {
        visible: !root.renaming
        Layout.maximumWidth: content.width * 0.3
        text: root.view.managing ? root.view.p("storage-labels", [])[root.rowIndex] || "" : root.row.meta
        color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
        font.pixelSize: Commons.Style.font.caption
        wrapMode: Text.NoWrap
        elide: Text.ElideRight
      }
    }
    Tile.Label {
      id: subtitle
      Layout.fillWidth: true
      text: root.row.subtitle
      color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
      font.pixelSize: Commons.Style.font.caption
      wrapMode: Text.NoWrap
      elide: Text.ElideRight
    }
    RowLayout {
      visible: !root.view.managing && !root.renaming
      enabled: root.canRename
      Layout.fillWidth: true
      spacing: Commons.Style.spacing.sm
      Action {
        visible: !!root.row["has-recordings"]
        iconText: "\uf04b"
        text: root.view.service ? root.view.service.tr("Play recording", []) : ""
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("play-recording-requested", [root.rowIndex, root.row.id])
      }
      Action {
        visible: !!root.row["has-transcript"]
        iconText: "\uf075"
        text: root.view.tr("Transcript")
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("transcript-requested", [root.rowIndex, root.row.id])
      }
      Action {
        visible: root.canRename && !!root.row["has-transcript"]
        iconText: "\uf0d0"
        text: root.view.tr(root.view.p("name-via-ninitux", false) ? "Name via Ninitux" : "Suggest name")
        tooltipText: root.view.p("name-via-ninitux", false) ? root.view.tr("Suggest name sends transcript excerpts to Ninitux.") : root.view.tr("Regenerate name from transcript")
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("regen-name-requested", [root.rowIndex, root.row.id, root.view.p("name-via-ninitux", false)])
      }
      Item { visible: !root.row["has-recordings"] && !root.row["has-transcript"]; Layout.fillWidth: true }
      IconAction {
        visible: root.canRename
        iconText: "\uf040"
        label: root.row.title ? root.view.tr("Rename session") + ": " + root.row.title : root.view.tr("Rename session")
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("rename-requested", [root.rowIndex, root.row.id])
      }
      // A gap before the destructive action, as in archive.slint.
      Item { implicitWidth: Commons.Style.spacing.sm }
      IconAction {
        iconText: "\uf1f8"
        foreground: Commons.Color.urgent
        label: {
          const base = root.view.service ? root.view.service.tr("Delete session", []) : ""
          return root.row.title ? base + ": " + root.row.title : base
        }
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("delete-requested", [root.rowIndex, root.row.id])
      }
    }
    RowLayout {
      visible: !root.view.managing && !root.renaming && !root.view.p("retranscribe-busy", false) && !!root.row["has-data"]
      enabled: root.canRename
      Layout.fillWidth: true
      spacing: Commons.Style.spacing.sm
      Action {
        iconText: root.row["has-summary"] ? "\uf15c" : "\uf021"
        text: root.view.service ? root.view.service.tr(root.row["has-summary"] ? "Open summary" : "Create summary", []) : ""
        foreground: Commons.Color.accent
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call(root.row["has-summary"] ? "view-summary-requested" : "retranscribe-requested", [root.rowIndex, root.row.id])
      }
      Action {
        visible: !!root.row["has-summary"]
        iconText: "\uf021"
        text: root.view.service ? root.view.service.tr("Recreate", []) : ""
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("retranscribe-requested", [root.rowIndex, root.row.id])
      }
      Action {
        visible: !!root.row["has-debrief"]
        iconText: "\uf086"
        text: root.view.service ? root.view.service.tr("Coaching", []) : ""
        Accessible.name: root.row.title ? text + ": " + root.row.title : text
        onActiveFocusChanged: if (activeFocus) root.view.ensureRowVisible(root.rowIndex)
        onClicked: root.view.call("view-debrief-requested", [root.rowIndex, root.row.id])
      }
    }
    Tile.Label {
      visible: !root.view.managing && !root.renaming && !root.view.p("retranscribe-busy", false) && !root.row["has-data"]
      Layout.fillWidth: true
      text: root.view.service ? root.view.service.tr("Not enough data", []) : ""
      horizontalAlignment: Text.AlignHCenter
      color: Commons.Util.alpha(Commons.Color.foreground, 0.82)
    }
  }
}
