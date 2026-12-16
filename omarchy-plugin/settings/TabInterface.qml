pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import qs.Commons
import "controls" as C

// SettingsWindow tab 3. The colour scheme follows the Omarchy theme here.
Column {
  id: root
  property var win: null
  property var service: null
  readonly property var monitors: win ? win.prop("tile-monitors", []) : []
  readonly property real opacityValue: win ? win.prop("tile-body-opacity", 1.0) : 1.0
  readonly property bool macos: {
    if (!service || !service.client) return false
    var revision = service.client.globalsRev
    return (service.client.globals || {})["Platform.is-macos"] === true
  }
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(12)

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsRow {
      label: root.service ? root.service.tr("Language", []) : ""
      C.SettingsComboBox {
        // Language autonyms are data labels in Slint, not catalog msgids.
        model: root.service ? [root.service.tr("Русский", []), root.service.tr("English", [])] : []
        currentIndex: root.win ? root.win.prop("ui-language-index", 0) : 0
        onSelected: function(index) {
          if (!root.win || !root.service) return
          // The host changes the locale, but does not echo ui-language-index.
          root.service.client.set(root.win.winId, "ui-language-index", index)
          root.service.client.call(root.win.winId, "language-selected", [index])
        }
      }
    }
    C.SettingsRow {
      label: root.service ? root.service.tr("Right sidebar", []) : ""
      C.SettingsComboBox {
        Accessible.name: root.service ? root.service.tr("Right sidebar", []) : ""
        model: root.service ? [root.service.tr("Floating tiles", []), root.service.tr("Leave a 16:10 desktop", []), root.service.tr("Wide sidebar (320 px, recommended)", [])] : []
        currentIndex: root.service ? root.service.stripMode : 0
        onSelected: function(index) { hint.failed = !root.service.setStrip(index) }
      }
    }
    C.SettingsCaption {
      id: hint
      property bool failed: false
      width: parent.width
      text: root.service ? root.service.tr(failed || (root.service.stripMode && !root.service.docked)
        ? "Not enough room on this screen. Try the wide sidebar."
        : root.service.stripMode === 1 ? "To keep answers private, share a window or select the area left of the sidebar."
        : "The sidebar reserves space for answers on this monitor. Wide sidebar (320 px) is recommended for reading. Expand a reply for all actions.", []) : ""
    }
    C.SettingsRow {
      visible: !!root.service && root.service.stripMode > 0 && Quickshell.screens.length > 1
      label: root.service ? root.service.tr("Sidebar monitor: {}", [root.service.stripMonitorName]) : ""
      C.SettingsButton {
        text: root.service ? root.service.tr("Move sidebar to this monitor", []) : ""
        onClicked: if (root.service) hint.failed = !root.service.moveStripToFocusedMonitor()
      }
    }
    C.DarkCheck {
      visible: !!root.service && root.service.stripMode > 0
      text: root.service ? root.service.tr("Auto-close inactive answers in sidebar", []) : ""
      checked: root.service ? root.service.stripAutoClose : false
      onToggled: function(checked) { if (root.service) root.service.setStripAutoClose(checked) }
    }
    C.SettingsCaption {
      visible: !!root.service && root.service.stripMode > 0
      width: parent.width
      text: root.service ? root.service.tr("When off, answers stay in the sidebar until you close them. When on, the tile auto-close timer applies to the sidebar too.", []) : ""
    }
    C.SettingsRow {
      visible: root.monitors.length > 1
      label: root.service ? root.service.tr("Tile placement", []) : ""
      C.SettingsComboBox {
        model: root.monitors
        currentIndex: root.win ? root.win.prop("tile-monitor-index", 0) : 0
        onSelected: function(index) {
          if (!root.win || !root.service) return
          root.service.client.set(root.win.winId, "tile-monitor-index", index)
          root.service.client.call(root.win.winId, "tile-monitor-changed", [index])
        }
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr("Which monitor new answer tiles appear on.", []) : ""
      }
    }
    C.SettingsRow {
      label: root.service ? root.service.tr("Tile opacity", []) : ""
      C.SettingsSlider {
        minimum: 0.5
        maximum: 1.0
        value: root.opacityValue
        onChanged: function(value) {
          if (!root.win || !root.service) return
          root.service.client.set(root.win.winId, "tile-body-opacity", value)
          root.service.client.call(root.win.winId, "tile-body-opacity-changed", [value])
        }
      }
      C.StatusLine {
        // Like Slint: numeric data followed by a percent sign, not a new msgid.
        text: Math.round(root.opacityValue * 100) + "%"
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr("Lower values let you see the meeting through tiles. 100% = opaque, 50% = half-transparent.", []) : ""
      }
    }
    // Suflyor's own schemes (Glacier, Graphite, …) colour the Slint windows only; in
    // Omarchy every Suflyor surface takes the Omarchy theme, so the row explains that.
    C.SettingsRow {
      label: root.service ? root.service.tr("Colour scheme", []) : ""
      C.SettingsCaption {
        text: root.service ? root.service.tr("Follows the Omarchy theme. Change it in the Omarchy menu: Style > Theme.", []) : ""
      }
    }
    C.SettingsRow {
      visible: !root.macos
      label: root.service ? root.service.tr("Setup", []) : ""
      C.SettingsButton {
        text: root.service ? root.service.tr("Run setup wizard", []) : ""
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "open-wizard-clicked", [])
      }
    }
  }
}
