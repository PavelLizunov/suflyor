import QtQuick
import QtTest
import "../../../omarchy-plugin" as Plugin

Item {
  id: scene
  width: 160
  height: 40

  Plugin.BarHitTest { id: hitTest }
  QtObject {
    id: host
    property Item contentItem: scene
    property var screen: ({ width: 640, height: 480 })
    property int width: scene.width
    property int height: scene.height
  }
  QtObject {
    id: bar
    property string position: "top"
    property var clickTargets: [under, upper, foreign, null]
    function targetBelongsToWindow(target, window) { return window === host && target !== foreign }
  }
  component Button: Item {
    width: 36
    height: 28
    function triggerPress(button) {}
  }
  Button { id: under; x: 24; y: 6 }
  Item {
    id: drawer
    x: 20; y: 6
    width: 20; height: 28
    clip: true
    Button { id: upper; x: 4 }
  }
  Button { id: foreign; x: 24; y: 6 }

  TestCase {
    name: "BarHitTest"
    when: windowShown

    function init() {
      bar.position = "top"
      drawer.opacity = 1
      drawer.visible = true
      drawer.enabled = true
      drawer.clip = true
    }

    function test_screen_coordinates_data() {
      return [
        { tag: "top", dx: 0, dy: 0 },
        { tag: "left", dx: 0, dy: 0 },
        { tag: "right", dx: 480, dy: 0 },
        { tag: "bottom", dx: 0, dy: 440 }
      ]
    }
    function test_screen_coordinates(data) {
      bar.position = data.tag
      compare(hitTest.targetAt(bar, host, data.dx + 23, data.dy + 10), null)
      compare(hitTest.targetAt(bar, host, data.dx + 24, data.dy + 10), upper)
      compare(hitTest.targetAt(bar, host, data.dx + 40, data.dy + 10), under)
      compare(hitTest.targetAt(bar, host, data.dx + 60, data.dy + 10), null)
    }
    function test_inactive_drawer_cannot_steal_clicks() {
      drawer.clip = false
      compare(hitTest.targetAt(bar, host, 45, 10), upper)
      drawer.enabled = false
      compare(hitTest.targetAt(bar, host, 45, 10), under)
      drawer.enabled = true
      drawer.opacity = 0
      compare(hitTest.targetAt(bar, host, 45, 10), under)
      drawer.opacity = 1
      drawer.visible = false
      compare(hitTest.targetAt(bar, host, 45, 10), under)
    }
  }
}
