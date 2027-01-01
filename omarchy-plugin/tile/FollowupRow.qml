pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons as Commons
import "../icons" as Icons

RowLayout {
  id: root
  objectName: "tile-followup"
  required property var view
  readonly property bool recording: view.p("voice-recording", false)
  property bool locked: false
  onRecordingChanged: if (!recording) locked = false
  spacing: Commons.Style.spacing.lg

  Ui.TextField {
    id: draft
    Layout.fillWidth: true
    Accessible.name: placeholderText
    Layout.minimumWidth: 0
    placeholderText: root.view.service.tr("Continue the dialog…", [])
    text: root.view.p("followup-text", "")
    enabled: !root.view.p("followup-busy", false)
    onTextEdited: root.view.set("followup-text", text)
    onAccepted: root.view.submit(text)
  }
  Rectangle {
    id: voiceButton
    property int heldKey: 0
    Layout.preferredWidth: Commons.Style.space(36)
    Layout.preferredHeight: Commons.Style.space(32)
    color: voice.containsMouse ? Commons.Style.hoverFill : "transparent"
    radius: Commons.Style.cornerRadius
    border.width: 1
    border.color: root.locked ? Commons.Color.urgent : root.recording || activeFocus ? Commons.Color.accent : Commons.Style.normalBorderColor
    // The host sends busy before recording. Keep focus between these two updates.
    enabled: !root.view.p("followup-busy", false) || voice.startPending || root.recording
    opacity: enabled ? 1 : 0.45
    activeFocusOnTab: enabled
    Accessible.role: Accessible.Button
    Accessible.name: root.view.service.tr(root.recording ? "Send voice follow-up" : "Record voice follow-up", [])
    Accessible.checkable: true
    Accessible.checked: root.recording
    Accessible.onPressAction: if (enabled && !heldKey && !voice.pressed && !voice.startPending) voice.begin(0, true)

    function releaseKey(cancelled) {
      if (!heldKey) return
      heldKey = 0
      if (cancelled) voice.cancel()
      else voice.release()
    }
    Keys.onPressed: function(event) {
      if (event.key !== Qt.Key_Space && event.key !== Qt.Key_Return && event.key !== Qt.Key_Enter) return
      event.accepted = true
      if (event.isAutoRepeat || heldKey || voice.pressed || voice.startPending) return
      heldKey = event.key
      voice.begin(0, false)
    }
    Keys.onReleased: function(event) {
      if (event.key !== heldKey) return
      event.accepted = true
      if (!event.isAutoRepeat) releaseKey(false)
    }
    onActiveFocusChanged: if (!activeFocus) releaseKey(true)
    onVisibleChanged: if (!visible) releaseKey(true)
    onEnabledChanged: if (!enabled) releaseKey(true)
    Icons.ProjectIcon {
      anchors.centerIn: parent
      name: root.locked ? "stop" : root.recording ? "arrow-up" : "mic"
      color: root.locked ? Commons.Color.urgent : root.recording ? Commons.Color.accent : Commons.Color.foreground
    }
    MouseArea {
      id: voice
      anchors.fill: parent
      acceptedButtons: Qt.LeftButton
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      preventStealing: true
      property real pressY: 0
      property bool swallow: false
      property bool startPending: false
      property bool stopOnStart: false
      property bool lockOnStart: false
      property bool cancelOnStart: false
      function cancel() {
        if (swallow) swallow = false
        else if (!root.locked) {
          if (startPending) cancelOnStart = true
          else if (root.recording) root.view.call("followup-voice-cancelled")
        }
      }
      function release() {
        if (swallow) swallow = false
        else if (!root.locked) {
          // The daemon may not have echoed voice-recording before mouse-up.
          // Wait for the start callback so a rejected start never toggles ON
          // from this release, and an accepted quick tap always toggles OFF.
          if (startPending) stopOnStart = true
          else if (root.recording) root.view.call("followup-voice-toggled")
        }
      }
      onPressed: function(mouse) {
        if (voiceButton.heldKey) {
          mouse.accepted = false
          return
        }
        begin(mouse.y, false)
      }
      function begin(y, lock) {
        if (startPending) {
          swallow = true
          return
        }
        if (root.locked) {
          root.locked = false
          swallow = true
          root.view.call("followup-voice-toggled")
        } else {
          pressY = y
          swallow = false
          stopOnStart = false
          cancelOnStart = false
          lockOnStart = lock
          startPending = true
          root.view.call("followup-voice-toggled", [], function(value, error) {
            voice.startPending = false
            if (!error && root.recording) {
              if (voice.cancelOnStart) root.view.call("followup-voice-cancelled")
              else if (voice.lockOnStart) root.locked = true
              else if (voice.stopOnStart && !root.locked) root.view.call("followup-voice-toggled")
            }
            voice.stopOnStart = false
            voice.lockOnStart = false
          })
        }
      }
      onPositionChanged: function(mouse) {
        if (pressed && !root.locked && pressY - mouse.y > Commons.Style.space(24)) {
          if (root.recording) root.locked = true
          else if (startPending) lockOnStart = true
        }
      }
      onReleased: release()
      onCanceled: cancel()
    }
  }
  ActionButton {
    text: ""
    iconName: root.view.p("followup-busy", false) ? "refresh" : "arrow-up"
    iconSpinning: root.view.p("followup-busy", false)
    enabled: !root.view.submitting && !root.view.p("followup-busy", false) && draft.text.trim() !== ""
    label: root.view.service.tr("Send follow-up", [])
    onClicked: root.view.submit(draft.text)
  }
}
