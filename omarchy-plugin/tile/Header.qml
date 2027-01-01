pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import qs.Commons as Commons
import ".." as Plugin
import "../icons" as Icons

RowLayout {
  id: root
  objectName: "tile-header"
  required property var view
  readonly property alias dragging: handle.dragging
  readonly property string sourceText: root.view.p("source-label", "")
  readonly property int stealthState: root.view.p("stealth-state", 0)
  readonly property string statusText: root.view.service ? root.view.service.tr(stealthState === 2 ? "visible in capture" : "stealth", []) : ""
  readonly property bool hasSource: sourceText !== "" && sourceText !== "—"
  readonly property real titleMin: Math.ceil(numberSize.advanceWidth) + Commons.Style.space(22)
  readonly property real badgeRoom: width - buttons.implicitWidth - titleMin - spacing * 3
  readonly property real statusWidth: stealthState ? Math.ceil(statusSize.advanceWidth) + Commons.Style.spacing.lg * 2 + 2 : 0
  readonly property bool statusBelow: stealthState !== 0 && badgeRoom < statusWidth
  readonly property bool sourceBelow: hasSource && (statusBelow || badgeRoom - statusWidth < sourceWidth)
  readonly property real sourceWidth: Math.min(Math.ceil(sourceSize.advanceWidth) + Commons.Style.spacing.lg * 2 + 2, Commons.Style.space(150))

  TextMetrics {
    id: numberSize
    font: heading.font
    text: root.view.service.tr("#{}", [root.view.p("sequence", 0)])
  }
  TextMetrics { id: statusSize; font: stealthLabel.font; text: root.statusText }
  TextMetrics { id: sourceSize; font: source.font; text: root.sourceText }
  spacing: Commons.Style.spacing.sm

  Item {
    Layout.fillWidth: true
    Layout.minimumWidth: root.titleMin
    implicitHeight: Commons.Style.space(30)
    clip: true
    Icons.ProjectIcon {
      anchors.verticalCenter: parent.verticalCenter
      name: "grip"
      color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
      Accessible.name: root.view.service.tr("Drag to move the window", [])
    }
    Label {
      id: heading
      anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: Commons.Style.space(17) }
      text: root.view.p("question-text", "") !== ""
        ? numberSize.text
        : root.view.service.tr("#{}  {}", [root.view.p("sequence", 0), root.view.p("tile-title", "Untitled tile")])
      font.bold: true
      elide: Text.ElideRight
      wrapMode: Text.NoWrap
    }
    Plugin.WindowDrag {
      id: handle
      anchors.fill: parent
      win: root.view.win
      service: root.view.service
      onDraggingChanged: root.view.interact()
    }
  }
  Rectangle {
    visible: root.hasSource && !root.sourceBelow
    Layout.minimumWidth: root.sourceWidth
    Layout.preferredWidth: root.sourceWidth
    implicitHeight: Commons.Style.space(22)
    color: "transparent"
    border.color: Commons.Style.normalBorderColor
    radius: Commons.Style.cornerRadius
    Label {
      id: source
      anchors.fill: parent
      anchors.leftMargin: Commons.Style.spacing.lg
      anchors.rightMargin: Commons.Style.spacing.lg
      text: root.sourceText
      color: Commons.Util.alpha(Commons.Color.foreground, 0.86)
      font.pixelSize: Commons.Style.font.caption
      elide: Text.ElideRight
      wrapMode: Text.NoWrap
      verticalAlignment: Text.AlignVCenter
    }
  }
  Rectangle {
    visible: root.stealthState !== 0 && !root.statusBelow
    Layout.minimumWidth: root.statusWidth
    Layout.preferredWidth: root.statusWidth
    implicitHeight: Commons.Style.space(22)
    color: root.stealthState === 2 ? Commons.Util.alpha(Commons.Color.urgent, Commons.Style.selectedFillAlpha) : "transparent"
    border.color: root.stealthState === 2 ? Commons.Color.urgent : Commons.Style.normalBorderColor
    radius: Commons.Style.cornerRadius
    Label {
      id: stealthLabel
      anchors.fill: parent
      anchors.leftMargin: Commons.Style.spacing.lg
      anchors.rightMargin: Commons.Style.spacing.lg
      text: root.statusText
      color: root.stealthState === 2 ? Commons.Color.urgent : Commons.Util.alpha(Commons.Color.foreground, 0.86)
      font.pixelSize: Commons.Style.font.caption
      font.bold: root.stealthState === 2
      elide: Text.ElideRight
      wrapMode: Text.NoWrap
      verticalAlignment: Text.AlignVCenter
    }
  }
  RowLayout {
    id: buttons
    objectName: "tile-header-actions"
    spacing: Commons.Style.spacing.sm
    ActionButton {
      visible: root.view.p("can-copy", false)
      iconText: root.view.p("copied", false) ? "\uf00c" : "\uf0c5"
      label: root.view.service.tr(root.view.p("copied", false) ? "copied" : "Copy", [])
      foreground: root.view.p("copied", false) ? Commons.Color.accent : Commons.Color.foreground
      onClicked: root.view.call("copy-clicked")
    }
    ActionButton {
      id: more
      iconText: "\uf141"
      label: root.view.service.tr("More actions", [])
      onClicked: actions.open()
      Controls.Menu {
        id: actions
        onOpened: { root.view.openMenus++; root.view.interact() }
        onClosed: { root.view.openMenus--; root.view.interact() }
        x: Math.min(0, more.width - width)
        y: more.height + Commons.Style.spacing.sm
        font.family: Commons.Style.font.family
        font.pixelSize: Commons.Style.font.body
        palette.text: Commons.Color.menu.text
        palette.windowText: Commons.Color.menu.text
        palette.highlight: Commons.Color.menu.selectedBackground
        palette.highlightedText: Commons.Color.menu.selectedText
        background: Rectangle {
          // Basic.Menu relies on its background for intrinsic width; ListView has none.
          implicitWidth: {
            let width = Commons.Style.space(200)
            for (let i = 0; i < actions.count; i++) {
              const item = actions.itemAt(i)
              if (item && item.visible) width = Math.max(width, item.implicitWidth + actions.leftPadding + actions.rightPadding)
            }
            return width
          }
          color: Commons.Color.menu.background
          border.color: Commons.Color.menu.border
          radius: Commons.Style.cornerRadius
        }
        Controls.MenuItem {
          text: root.view.service.tr(root.view.p("select-mode", false) ? "Rich view" : "Select text", [])
          onTriggered: root.view.call("toggle-select-mode")
        }
        Controls.MenuItem {
          visible: root.view.p("can-regenerate", false)
          height: visible ? implicitHeight : 0
          text: root.view.service.tr("Regenerate", [])
          enabled: !root.view.p("followup-busy", false)
          onTriggered: root.view.call("regenerate-clicked")
        }
        Controls.MenuItem {
          visible: root.view.p("can-escalate", false)
          height: visible ? implicitHeight : 0
          text: root.view.service.tr("Smart cloud", [])
          enabled: !root.view.p("followup-busy", false)
          onTriggered: root.view.call("escalate-clicked")
        }
        // No pin entry: tile.slint removed it (audit #135); `pinned` and
        // pin-clicked stay declared only because Rust still references them.
      }
    }
    ActionButton {
      visible: root.view.p("can-retry", false)
      iconText: "\uf021"
      foreground: Commons.Color.accent
      label: root.view.service.tr("Retry", [])
      onClicked: root.view.call("retry-clicked")
    }
    ActionButton {
      visible: root.view.p("can-speak", false) || root.view.p("speak-active", false)
      iconText: root.view.p("speak-active", false) ? "\uf04d" : "\uf028"
      foreground: root.view.p("speak-active", false) ? Commons.Color.urgent : Commons.Color.foreground
      readonly property bool definitionOpen: root.view.p("term-path", []).length > 0 && !root.view.selecting
      enabled: root.view.p("speak-active", false) || (definitionOpen
        ? root.view.p("term-ready", false) : !root.view.p("followup-busy", false))
      label: root.view.service.tr(root.view.p("speak-active", false) ? "Stop reading aloud"
        : definitionOpen ? "Read the definition aloud" : "Read aloud", [])
      onClicked: root.view.call("speak-clicked")
    }
    ActionButton {
      iconText: root.view.p("tile-maximized", false) ? "\uf066" : "\uf065"
      label: root.view.service.tr(root.view.p("tile-maximized", false) ? "Restore tile size" : "Maximize tile", [])
      onClicked: root.view.call("maximize-clicked")
    }
    ActionButton {
      iconText: "\uf00d"
      label: root.view.service.tr("Close", [])
      foreground: hot ? Commons.Color.urgent : Commons.Color.foreground
      onClicked: root.view.call("close-clicked")
    }
  }
}
