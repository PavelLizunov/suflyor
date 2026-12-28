import QtQuick
import QtTest
import "../../../omarchy-plugin" as Plugin

// QT_QPA_PLATFORM=offscreen qmltestrunner -input tools/remote-ui/tests
Item {
  id: scene
  width: 420
  height: 200

  Plugin.RemoteWindow {
    id: card
    winId: "test"
    visible: true
    onMoveBy: function(dx, dy) { suite.moves.push([dx, dy]) }
  }
  QtObject {
    id: fake
    property var client: fake
    property bool connected: true
    signal moveRequested(string winId, real dx, real dy)
    function call(id, action, args, done) { suite.calls.push({ action: action, done: done }) }
    function send(message) { suite.calls.push({ action: message.action }) }
  }
  Plugin.WindowDrag {
    id: grip
    win: card
    service: fake
    width: 100
    height: 35
  }
  TestCase {
    id: suite
    name: "WindowDrag"
    when: windowShown
    property var calls
    property var moves

    function init() {
      calls = []
      moves = []
      fake.connected = true
      card.visible = true
      grip.enabled = true
      tryCompare(grip, "available", true)
    }
    function cleanup() {
      if (grip.pressed) mouseRelease(scene, 200, 80)
    }
    function press() {
      mousePress(grip, 10, 10)
      verify(grip.dragging)
      compare(calls[calls.length - 1].action, "drag-start-requested")
    }
    function move(x) { mouseMove(scene, x, 70, 0, Qt.LeftButton) }

    function test_coalesce_and_release_outside() {
      press()
      move(105)
      move(135)
      compare(calls.length, 1)
      calls[0].done(null, "")
      compare(calls[1].action, "drag-moved")
      move(140)
      move(160)
      compare(calls.length, 2)
      fake.moveRequested("other", 80, 10)
      fake.moveRequested("test", 130, 60)
      calls[1].done(null, "")
      compare(calls[2].action, "drag-moved")
      move(180)
      mouseRelease(scene, 180, 70)
      verify(!grip.dragging)
      fake.moveRequested("test", 500, 400)
      calls[2].done(null, "")
      compare(moves, [[130, 60]])
      compare(calls.length, 4)
      compare(calls[3].action, "end")
    }

    function test_release_then_immediate_regrab() {
      press()
      calls[0].done(null, "")
      move(135)
      mouseRelease(scene, 135, 70)
      compare(moves, [[125, 60]])
      press()
      move(150)
      fake.moveRequested("test", 900, 700)
      calls[1].done(null, "")
      compare(calls.length, 4)
      calls[3].done(null, "")
      fake.moveRequested("test", 140, 60)
      calls[4].done(null, "")
      mouseRelease(scene, 150, 70)
      compare(moves, [[125, 60], [140, 60]])
    }

    function test_cancel_data() {
      return ["hidden", "disabled", "disconnected", "cancelled", "error"].map(tag => ({ tag: tag }))
    }
    function test_cancel(data) {
      press()
      calls[0].done(null, "")
      move(170)
      if (data.tag === "hidden") card.visible = false
      if (data.tag === "disabled") grip.enabled = false
      if (data.tag === "disconnected") fake.connected = false
      if (data.tag === "cancelled") grip.canceled()
      if (data.tag === "error") calls[1].done(null, "error")
      verify(!grip.dragging)
      fake.moveRequested("test", 500, 400)
      if (data.tag !== "error") calls[1].done(null, "")
      mouseRelease(scene, 170, 70)
      compare(moves, [])
    }
  }
}
