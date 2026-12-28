pragma ComponentBehavior: Bound
import QtQuick

// A Wayland layer moves under the pointer. Only the compositor knows its
// changing global origin, so use the host's cursor deltas after the first move.
MouseArea {
  id: root
  property var win: null
  property var service: null
  property var gesture: null
  readonly property bool dragging: !!gesture
  readonly property bool available: enabled && visible && !!win && win.visible
    && !!service && service.client.connected && !!Window.window && Window.window.visible
  acceptedButtons: Qt.LeftButton
  cursorShape: dragging ? Qt.ClosedHandCursor : Qt.OpenHandCursor
  preventStealing: true

  // The host sends a move before acknowledging drag-moved on the same socket.
  // Wait for the start acknowledgement to discard replies from an earlier
  // press on this window. Coalesce motion while one request is outstanding.
  function request(action) {
    const current = gesture
    current.pending = action
    current.dirty = false
    current.client.call(current.id, action, [], function(value, error) {
      if (!root || root.gesture !== current) return
      if (error) {
        root.finish()
        return
      }
      current.pending = ""
      if (current.dirty) root.request("drag-moved")
    })
  }
  Connections {
    target: root.gesture ? root.gesture.client : null
    function onMoveRequested(winId, dx, dy) {
      const current = root.gesture
      if (!current || current.id !== winId || current.pending !== "drag-moved"
          || !root.available || !(root.pressedButtons & Qt.LeftButton) || (!dx && !dy)) return
      current.moved = true
      root.win.moveBy(dx, dy)
    }
  }

  function finish() {
    const current = gesture
    if (!current) return
    gesture = null
    if (current.client && current.client.connected)
      current.client.send({ t: "drag", win: current.id, action: "end" })
  }
  onAvailableChanged: if (!available) finish()
  onWinChanged: finish()
  onServiceChanged: finish()
  Component.onDestruction: finish()
  onPressed: function(mouse) {
    mouse.accepted = available
    if (!available) return
    gesture = { client: service.client, id: win.winId, x: mouse.x, y: mouse.y,
                dx: 0, dy: 0, moved: false }
    win.dragStarted()
    request("drag-start-requested")
  }
  onPositionChanged: function(mouse) {
    if (!gesture) return
    if (!pressed || !(mouse.buttons & Qt.LeftButton)) {
      finish()
      return
    }
    gesture.dx = Math.round(mouse.x - gesture.x)
    gesture.dy = Math.round(mouse.y - gesture.y)
    if (gesture.pending) gesture.dirty = true
    else request("drag-moved")
  }
  onReleased: {
    const current = gesture
    finish()
    // A flick can finish before the first reply. Only then is the original
    // surface still in place and the last held local point safe to use.
    if (current && !current.moved && available && (current.dx || current.dy))
      win.moveBy(current.dx, current.dy)
  }
  onCanceled: finish()
}
