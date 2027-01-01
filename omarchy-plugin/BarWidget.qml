pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import Quickshell.Wayland
import qs.Commons
import qs.Commons as Commons
import qs.Ui as Ui
import "icons" as Icons

// Suflyor in the Omarchy bar: the session state of suflyord's OverlayBarWindow.
// Left click opens the panel, right click starts or stops the session, middle click asks.
Ui.BarWidget {
  id: root

  moduleName: "io.github.pavellizunov.suflyor"

  property var shell: null
  readonly property var effectiveShell: shell ? shell : (bar && bar.shell ? bar.shell : null)
  property var service: null
  readonly property var effectiveService: {
    if (service) return service
    var sh = effectiveShell
    return sh && typeof sh.serviceFor === "function" ? sh.serviceFor(moduleName) : null
  }

  readonly property var barWin: effectiveService ? effectiveService.client.first("OverlayBarWindow") : null
  function p(name, fallback) { return root.barWin ? root.barWin.prop(name, fallback) : fallback }
  function tr(msgid, args) { return root.effectiveService ? root.effectiveService.tr(msgid, args) : msgid }

  readonly property bool running: !!effectiveService && effectiveService.running && !!barWin
  readonly property bool stopped: !!effectiveService && !!effectiveService.userStopped && !running
  readonly property bool stealthRequested: !effectiveService ? true
    : stopped ? false
    : (!effectiveService.running || effectiveService.stealthRequested)
  readonly property var hostWindow: root.QsWindow.window
  readonly property point markPosition: {
    const transform = markWatcher.transform // Invalidate when the bar moves.
    if (!root.hostWindow || !root.hostWindow.screen) return Qt.point(0, 0)
    const p = button.mapToItem(root.hostWindow.contentItem, 0, 0)
    // The marker is a separate layer surface. Its margins start at the
    // output origin, whereas mapToItem returns coordinates inside the bar.
    const edge = root.hostWindow.surfaceEdge || (root.bar ? root.bar.position : "top")
    const x = edge === "right" ? root.hostWindow.screen.width - root.hostWindow.width : 0
    const y = edge === "bottom" ? root.hostWindow.screen.height - root.hostWindow.height : 0
    return Qt.point(x + p.x, y + p.y)
  }
  TransformWatcher { id: markWatcher; a: root.hostWindow ? root.hostWindow.contentItem : null; b: button }

  readonly property bool sessionActive: running && p("timer-active", false)
  readonly property bool sessionPaused: sessionActive && p("session-paused", false)
  readonly property bool recording: running && (p("mic-recording", false) || p("sys-recording", false))
  readonly property string tone: running ? p("status-tone", "neutral") : "neutral"

  readonly property color ink: !running ? Commons.Color.muted
    : tone === "danger" ? Commons.Color.urgent
    : sessionActive || recording ? Commons.Color.accent
    : Commons.Color.bar.text

  readonly property string tooltip: {
    if (!effectiveService) return "Suflyor"
    if (stopped) return root.tr("Suflyor is stopped") + "\n" + root.tr("Click to start")
    if (effectiveService.userStopped) return root.tr("Suflyor is stopping…")
    if (effectiveService.daemonFailed) return root.tr("Suflyor could not start. Reinstall the plugin, then restart the shell.")
    if (!running) return root.tr("Suflyor is starting…")
    var lines = [sessionActive && p("session-name", "") ? p("session-name", "") : "Suflyor"]
    if (sessionActive) lines.push(root.tr(sessionPaused ? "Paused" : "Recording session") + " · " + p("timer-label", ""))
    if (p("mic-recording", false)) lines.push(root.tr("Microphone") + " · " + root.tr("recording"))
    if (p("sys-recording", false)) lines.push(root.tr("System audio") + " · " + root.tr("recording"))
    var status = p("stealth-fault", false) ? root.tr("[!] stealth unavailable") : root.tr(root.barWin.barStatus(""))
    if (status && !lines.includes(status) && (!sessionPaused || status.toLowerCase() !== root.tr("Paused").toLowerCase())) lines.push(status)
    return lines.join("\n")
  }

  function fire(name) {
    if (!root.running) return
    if (name === "text-ask-clicked") root.close()
    root.effectiveService.client.call(root.barWin.winId, name, [])
  }

  readonly property var panelItem: panelLoader.item
  readonly property bool opened: panelItem ? panelItem.opened : false
  readonly property bool popoutSwitchClosing: panelItem ? panelItem.popoutSwitchClosing : false

  function syncPanel() {
    if (!panelLoader.item) return
    panelLoader.item.bar = root.bar
    panelLoader.item.settings = root.settings
    panelLoader.item.hostWidget = root
    panelLoader.item.anchorItem = button
    panelLoader.item.service = root.effectiveService
  }

  function open() {
    panelLoader.active = true
    Qt.callLater(function () {
      root.syncPanel()
      if (root.panelItem) root.panelItem.open()
    })
  }

  function close() {
    if (root.panelItem) root.panelItem.close()
  }

  function toggle() {
    if (opened) close()
    else open()
  }

  function closeForPopoutSwitch() {
    if (root.panelItem) root.panelItem.closeForPopoutSwitch()
  }

  onBarChanged: syncPanel()
  onSettingsChanged: syncPanel()
  onEffectiveServiceChanged: syncPanel()
  onStealthRequestedChanged: if (stealthRequested) button.hideOwnTooltip()

  Loader {
    id: panelLoader
    active: false
    visible: false
    source: Qt.resolvedUrl("BarPanel.qml")
    onLoaded: root.syncPanel()
  }

  // Native capture concealment applies to the bar as well as the window layers.
  visible: !(effectiveService && effectiveService.client.concealed)
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  Ui.WidgetButton {
    id: button
    bar: root.bar
    hasVisualContent: true
    labelVisible: false
    fixedWidth: root.vertical ? -1 : inlineMark.implicitWidth
    fixedHeight: root.vertical ? Style.bar.iconSlot : -1
    tooltipText: root.stealthRequested ? "" : root.tooltip

    Accessible.role: Accessible.Button
    Accessible.name: root.tooltip
    Accessible.onPressAction: root.toggle()

    onPressed: function (buttonCode) {
      if (buttonCode === Qt.RightButton) { if (root.running) root.fire("timer-toggle-clicked") }
      else if (buttonCode === Qt.MiddleButton) { if (root.running) root.fire("text-ask-clicked") }
      else root.toggle()
    }

    Mark { id: inlineMark; anchors.centerIn: parent; opacity: root.stealthRequested ? 0 : (root.stopped ? 0.55 : 1) }
  }

  // Only the Suflyor pixels leave the shared omarchy-bar surface. Input stays
  // on the original button, so the native layout and drag slot are unchanged.
  PanelWindow {
    readonly property var host: root.hostWindow
    visible: root.visible && root.stealthRequested && !!root.effectiveService
      && root.effectiveService.captureReady && !!host && host.backingWindowVisible
      && !(host.margins && (host.margins.top < 0 || host.margins.bottom < 0 || host.margins.left < 0 || host.margins.right < 0))
    screen: host ? host.screen : null
    anchors { top: true; left: true }
    margins.left: Math.round(root.markPosition.x)
    margins.top: Math.round(root.markPosition.y)
    implicitWidth: Math.max(1, button.width)
    implicitHeight: Math.max(1, button.height)
    color: "transparent"
    mask: Region {}
    exclusionMode: ExclusionMode.Ignore
    WlrLayershell.namespace: "suflyor-bar-widget"
    WlrLayershell.layer: WlrLayer.Top
    WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
    Mark { anchors.centerIn: parent }
  }

  component Mark: Row {
      spacing: Style.space(5)

      Item {
        width: root.vertical ? root.barSize : Style.bar.iconSlot
        height: root.vertical ? Style.bar.iconSlot : root.barSize
        anchors.verticalCenter: parent.verticalCenter

        // Preserve the brand canvas; BarIconButton normalizes it to the smaller glyph size.
        Icons.SuflyorMark {
          visible: !pauseIcon.visible
          x: (parent.width - width) / 2
          y: (parent.height - height) / 2
          ink: root.ink
          assistantActive: root.p("ai-streaming", false)
        }
        Icons.ProjectIcon {
          id: pauseIcon
          visible: root.vertical && root.sessionPaused
          anchors.centerIn: parent
          name: "pause"
          color: root.ink
          width: Commons.Style.bar.iconCanvas
          height: width
        }
      }

      Text {
        visible: !root.vertical && root.sessionActive
        textFormat: Text.PlainText
        text: (root.sessionPaused ? root.tr("Paused") + " " : "") + root.p("timer-label", "")
        color: root.ink
        font.family: Style.font.family
        font.pixelSize: Style.font.caption
        font.features: { "tnum": 1 }
        anchors.verticalCenter: parent.verticalCenter
      }
    }
}
