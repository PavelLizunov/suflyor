import QtQuick

// The shell's mirror of one suflyord window. Views read `p.<name>` through `props`
// and depend on `rev`, so a property change re-evaluates only bindings of this window.
QtObject {
  id: win

  property string winId: ""
  property string type: ""
  property bool visible: false
  property var geometry: null
  property var props: ({})
  property int rev: 0

  // suflyord asked for keyboard focus (follow-up input, palette search).
  signal focusRequested()
  signal interacted()
  signal dragStarted()
  signal moveBy(real dx, real dy)

  function prop(name, fallback) {
    var _ = win.rev
    var value = win.props[name]
    return value === undefined ? fallback : value
  }

  // Armed sources can report capture while the session is idle or paused.
  // Keep diagnostics and transition messages unchanged.
  function barStatus(fallback) {
    const status = win.prop("status-text", fallback)
    if ((status === "recording" || status === "mic only")
        && !win.prop("mic-recording", false) && !win.prop("sys-recording", false)) {
      if (!win.prop("timer-active", false)) return "idle"
      if (win.prop("session-paused", false)) return "paused"
    }
    return status
  }

  function update(name, value) {
    if (win.props[name] === value) return
    win.props[name] = value
    win.rev++
  }

  function replace(props, visible, geometry) {
    win.props = props
    win.visible = visible
    if (geometry) win.geometry = geometry
    win.rev++
  }
}
