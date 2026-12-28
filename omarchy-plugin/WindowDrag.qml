pragma ComponentBehavior: Bound
import QtQuick

// The layer moves under the pointer, so local coordinates are only reliable
// until the first move. Use the compositor's deltas for the rest of the drag.
MouseArea {
  id: root
  property var win: null
  property var service: null
  property var gesture: null
  readonly property bool dragging: !!gesture
  readonly property bool available: enabled && visible && !!win && win.visible
    && !!service && !!Window.window && Window.window.visible
  acceptedButtons: Qt.LeftButton
  cursorShape: dragging ? Qt.ClosedHandCursor : Qt.OpenHandCursor
  preventStealing: true

  function finish() {
    const current = gesture
    if (!current) return
    gesture = null
    current.client.endDrag(current)
  }
  onAvailableChanged: if (!available) finish()
  onWinChanged: finish()
  onServiceChanged: finish()
  onPressed: function(mouse) {
    mouse.accepted = available
    if (!available) return
    gesture = service.client.beginDrag(win, mouse.x, mouse.y)
  }
  onPositionChanged: function(mouse) {
    if (!gesture) return
    if (!pressed || !(mouse.buttons & Qt.LeftButton)) {
      finish()
      return
    }
    gesture.client.updateDrag(gesture, mouse.x, mouse.y)
  }
  onReleased: {
    const current = gesture
    finish()
    // A quick flick may finish before the first compositor reply.
    if (current && !current.moved && available && (current.dx || current.dy))
      win.moveBy(current.dx, current.dy)
  }
  onCanceled: finish()
}
