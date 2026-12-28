pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import Quickshell.Io

// The connection to suflyord's shell socket (docs/OMARCHY-PLUGIN-DESIGN.md, "Protocol").
// suflyord owns the windows; this keeps a mirror of each one as a RemoteWindow object
// whose `props` the views bind to through its `rev` counter.
Item {
  id: client

  readonly property string runtimeDir: Quickshell.env("XDG_RUNTIME_DIR") || ""
  // Without XDG_RUNTIME_DIR there is no telling whose runtime directory it is: no connection.
  property string socketPath: client.runtimeDir.charAt(0) === "/" ? client.runtimeDir + "/suflyor/shell.sock" : ""
  property string locale: "en"
  property bool autoConnect: true
  readonly property bool connected: !!client.sock && client.sock.connected
  // True after the daemon has sent every open window following `hello`.
  property bool ready: false

  // id -> RemoteWindow. Reassigned on open/close so `windowList` bindings update.
  property var windows: ({})
  readonly property var windowList: Object.values(client.windows)
  // suflyord takes every Suflyor surface off screen around a screen capture.
  property bool concealed: false
  // "Theme.is-light" -> value, from `global` messages.
  property var globals: ({})
  property int globalsRev: 0

  property var sock: null
  property int nextCall: 1
  property var pending: ({})
  readonly property bool nativeDialogOpen: {
    var _ = client.globalsRev
    return client.globals["Suflyor.native-dialog-open"] === true
  }

  signal invoked(var win, string name, var args)

  function first(type) {
    return client.windowList.find(w => w.type === type) || null
  }

  function send(message) {
    // The socket itself, not `connected`: that binding may not have caught up yet inside the
    // socket's own connection handler, which is where hello is sent.
    if (!client.sock || !client.sock.connected) return false
    client.sock.write(JSON.stringify(message) + "\n")
    client.sock.flush()
    return true
  }

  // Fires a callback in suflyord. `done(value, error)` runs when the callback returns.
  function call(win, name, args, done) {
    var w = client.windows[win]
    if (w && w.type === "TileWindow") w.interacted()
    var message = { t: "call", win: win, name: name, args: args || [] }
    if (done) {
      message.id = client.nextCall++
      client.pending[message.id] = done
    }
    if (!client.send(message) && done) {
      delete client.pending[message.id]
      done(null, "Suflyor is not running")
    }
  }

  // Writes a two-way property; the local mirror updates at once.
  function set(win, name, value) {
    var w = client.windows[win]
    if (w) {
      if (w.type === "TileWindow" && w.prop(name, null) !== value) w.interacted()
      w.update(name, value)
    }
    client.send({ t: "set", win: win, name: name, value: value })
  }

  function reportGeometry(win, geometry) {
    var w = client.windows[win]
    if (w && w.type === "TileWindow") w.interacted()
    client.send({ t: "geometry", win: win, geometry: geometry })
  }

  // The host sends a move before acknowledging drag-moved, on the same
  // ordered stream. Wait for the start acknowledgement to fence off the
  // previous gesture, even when the same window is grabbed again at once.
  property var activeDrag: null
  function beginDrag(win, x, y) {
    const drag = { client: client, win: win, x: x, y: y, dx: 0, dy: 0,
                   ready: false, busy: false, dirty: false, moved: false }
    client.activeDrag = drag
    win.dragStarted()
    client.call(win.winId, "drag-start-requested", [], function(value, error) {
      if (client.activeDrag !== drag || error) return
      drag.ready = true
      client.sendMotion(drag)
    })
    return drag
  }
  function updateDrag(drag, x, y) {
    if (client.activeDrag !== drag) return
    drag.dx = Math.round(x - drag.x)
    drag.dy = Math.round(y - drag.y)
    drag.dirty = true
    client.sendMotion(drag)
  }
  function sendMotion(drag) {
    if (!drag.ready || drag.busy || !drag.dirty) return
    drag.busy = true
    drag.dirty = false
    client.call(drag.win.winId, "drag-moved", [], function(value, error) {
      if (client.activeDrag !== drag || error) return
      drag.busy = false
      client.sendMotion(drag)
    })
  }
  function endDrag(drag) {
    if (client.activeDrag !== drag) return
    client.activeDrag = null
    client.send({ t: "drag", win: drag.win.winId, action: "end" })
  }

  function handle(message) {
    let w = message.win ? client.windows[message.win] : null
    switch (message.t) {
    case "open":
      if (!w) w = windowComponent.createObject(client, { winId: message.win, type: message.type })
      if (!w) return
      w.replace(message.props || {}, !!message.visible, message.geometry || null)
      // Publish a complete window so a newly created view sees its initial state.
      if (!client.windows[message.win])
        client.windows = Object.assign({}, client.windows, { [message.win]: w })
      break
    case "prop":
      if (w) w.update(message.name, message.value)
      break
    case "show":
    case "hide":
      if (w) w.visible = message.t === "show"
      break
    case "geometry":
      if (w) w.geometry = message.geometry
      break
    case "close":
      if (w) {
        const rest = Object.assign({}, client.windows)
        delete rest[message.win]
        client.windows = rest
        w.destroy()
      }
      break
    case "invoke":
      client.invoked(w, message.name, message.args || [])
      break
    case "global":
      client.globals[message.global + "." + message.name] = message.value
      client.globalsRev++
      break
    case "ret":
      const done = client.pending[message.id]
      delete client.pending[message.id]
      if (done) done(message.value, message.error || "")
      break
    case "conceal":
      client.concealed = !!message.value
      break
    case "move": {
      const drag = client.activeDrag
      if (w && drag && drag.win === w && drag.busy && Array.isArray(message.value) && message.value.length === 2) {
        const [dx, dy] = message.value
        if (dx || dy) {
          drag.moved = true
          w.moveBy(dx, dy)
        }
      }
      break
    }
    case "focus":
      if (w) w.focusRequested()
      break
    case "ready":
      client.ready = true
      break
    }
  }

  // On a lost connection the mirror is dropped: the next `hello` sends every window again.
  function failPending() {
    client.activeDrag = null
    var calls = client.pending
    client.pending = ({})
    for (const id in calls) calls[id](null, "Suflyor stopped")
    client.ready = false
    client.concealed = false
    client.globals = ({})
    client.globalsRev++
    var old = client.windowList
    client.windows = ({})
    for (const win of old) win.destroy()
  }

  // A fresh Socket for every attempt: one whose connection was refused does not retry when
  // `connected` is set again. Connected only once assigned to `sock`, because a local
  // connection can complete synchronously (the telebar client learned both).
  function reconnect() {
    if (!client.autoConnect || !client.socketPath || client.connected) return
    var old = client.sock
    client.sock = socketComponent.createObject(client)
    if (old) old.destroy()
    if (client.sock) client.sock.connected = true
  }

  Component {
    id: windowComponent
    RemoteWindow {}
  }

  Component {
    id: socketComponent

    Socket {
      id: socket
      path: client.socketPath
      connected: false

      parser: SplitParser {
        onRead: function (line) {
          if (socket !== client.sock) return
          var message
          try { message = JSON.parse(line) } catch (e) { return }
          client.handle(message)
        }
      }

      onConnectionStateChanged: {
        if (socket !== client.sock) return
        if (connected) {
          retry.interval = 500
          client.send({ t: "hello", shell: "omarchy", locale: client.locale })
        } else {
          client.failPending()
        }
      }
    }
  }

  // Let the service finish loading its saved start preference first.
  Component.onCompleted: Qt.callLater(client.reconnect)

  // Retries while there is no connection, backing off to five seconds.
  Timer {
    id: retry
    interval: 500
    repeat: true
    running: client.autoConnect && !client.connected && client.socketPath !== ""
    onTriggered: {
      interval = Math.min(interval * 2, 5000)
      client.reconnect()
    }
  }
}
