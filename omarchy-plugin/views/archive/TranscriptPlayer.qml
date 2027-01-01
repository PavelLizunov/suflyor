pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "../../tile" as Tile
import "../../settings/controls" as Settings

RowLayout {
  id: root
  required property var view
  spacing: Commons.Style.spacing.sm

  component TransportSlider: Ui.PanelSlider {
    id: slider
    activeFocusOnTab: true
    Accessible.role: Accessible.Slider
    Accessible.focusable: true
    Accessible.onIncreaseAction: adjust(value + step)
    Accessible.onDecreaseAction: adjust(value - step)
    // Qt's accessible slider reads the bounds from the owner item.
    readonly property real minimumValue: minimum
    readonly property real maximumValue: maximum
    readonly property real stepSize: step
    function adjust(target) {
      if (dragging || !enabled) return
      const next = Math.max(minimum, Math.min(maximum, target))
      if (next !== value) moved(next)
    }
    onDraggingChanged: if (dragging) forceActiveFocus(Qt.MouseFocusReason)
    Keys.onPressed: function(event) {
      if (event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier)) return
      if (event.key === Qt.Key_Left || event.key === Qt.Key_Down) adjust(value - step)
      else if (event.key === Qt.Key_Right || event.key === Qt.Key_Up) adjust(value + step)
      else if (event.key === Qt.Key_Home) adjust(minimum)
      else if (event.key === Qt.Key_End) adjust(maximum)
      else return
      event.accepted = true
    }
    Rectangle {
      anchors.fill: parent
      radius: Commons.Style.cornerRadius
      color: "transparent"
      border.width: slider.activeFocus ? 1 : 0
      border.color: Commons.Color.accent
    }
  }

  Tile.ActionButton {
    iconText: root.view.p("playing", false) ? "\uf04c" : "\uf04b"
    text: root.view.service ? root.view.service.tr(root.view.p("playing", false) ? "Pause recording" : "Play recording", []) : ""
    label: text
    implicitWidth: Commons.Style.space(198)
    selected: true
    onClicked: root.view.call("toggle-play")
  }
  TransportSlider {
    Layout.fillWidth: true
    Layout.minimumWidth: Commons.Style.space(60)
    Accessible.name: root.view.service ? root.view.service.tr("Playback position", []) : ""
    value: root.view.p("progress", 0)
    step: 0.01
    trackColor: Commons.Style.normalBorderColor
    fillColor: Commons.Color.accent
    knobColor: Commons.Color.accent
    onMoved: function(value) { root.view.call("seek-fraction", [value]) }
  }
  Tile.Label {
    text: root.view.p("time-text", "")
    font.pixelSize: Commons.Style.font.caption
    color: Commons.Color.foreground
  }
  Settings.SettingsComboBox {
    Layout.preferredWidth: Commons.Style.space(104)
    Layout.minimumWidth: Commons.Style.space(90)
    preferAbove: true
    accessibleName: root.view.service ? root.view.service.tr("Playback speed", []) : ""
    model: ["1×", "1.25×", "1.5×", "1.75×", "2×", "2.25×", "2.5×", "2.75×", "3×"]
    currentIndex: root.view.p("speed-index", 0)
    onSelected: function(index) {
      root.view.set("speed-index", index)
      root.view.call("set-speed", [1 + index * 0.25])
    }
  }
  Tile.Label { text: "\uf028"; color: Commons.Color.accent }
  TransportSlider {
    Layout.preferredWidth: Commons.Style.space(90)
    minimum: 0
    maximum: 3
    Accessible.name: root.view.service ? root.view.service.tr("Volume", []) : ""
    value: root.view.p("volume", 1)
    trackColor: Commons.Style.normalBorderColor
    fillColor: Commons.Color.accent
    knobColor: Commons.Color.accent
    onMoved: function(value) {
      root.view.set("volume", value)
      root.view.call("set-volume", [value])
    }
  }
}
