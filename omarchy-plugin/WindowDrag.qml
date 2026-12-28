pragma ComponentBehavior: Bound
import QtQuick

// Wayland gives the pointer position relative to the moving surface. The
// distance from the original grip is the correction still needed, not a delta
// to add for every event. Keep just the last sample for each rendered frame.
MouseArea {
  id: root
  property var win: null
  property point grip
  property point correction
  property bool pending: false
  property bool dragging: false
  readonly property bool available: enabled && visible && !!win && win.visible
    && !!Window.window && Window.window.visible
  acceptedButtons: Qt.LeftButton
  cursorShape: dragging ? Qt.ClosedHandCursor : Qt.OpenHandCursor
  preventStealing: true

  function applyMotion() {
    if (!dragging || !pending || !available) return
    pending = false
    if (correction.x || correction.y) win.moveBy(correction.x, correction.y)
  }
  function finish() {
    pending = false
    dragging = false
  }
  onAvailableChanged: if (!available) finish()
  onWinChanged: finish()
  onPressed: function(mouse) {
    mouse.accepted = available
    if (!available) return
    grip = Qt.point(mouse.x, mouse.y)
    pending = false
    dragging = true
  }
  onPositionChanged: function(mouse) {
    if (!dragging) return
    if (!pressed || !(mouse.buttons & Qt.LeftButton)) {
      finish()
      return
    }
    correction = Qt.point(Math.round(mouse.x - grip.x), Math.round(mouse.y - grip.y))
    pending = true
  }
  onReleased: {
    applyMotion()
    finish()
  }
  onCanceled: finish()

  FrameAnimation {
    running: root.dragging && root.pending
    onTriggered: root.applyMotion()
  }
}
