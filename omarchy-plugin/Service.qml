pragma ComponentBehavior: Bound
import QtQuick
import QtCore as Core
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import qs.Commons as Commons

// Headless owner of suflyord and of the window mirror every Suflyor view reads.
// Starts the daemon like the telebar service starts omagramd: with a cleared
// environment, restarted after an exit, never twice.
Item {
  id: root

  property var manifest: null
  signal modelCatalogueRequested()
  IpcHandler {
    target: "io.github.pavellizunov.suflyor.status"
    // The bar and desktop shortcut open the same Settings window. Wait for
    // suflyord to publish it before navigating, and preserve unsaved edits.
    function models(): bool {
      const bar = root.daemonBar
      if (!root.running || !bar) return false
      const settings = remoteClient.first("SettingsWindow")
      if (settings && settings.visible) root.modelCatalogueRequested()
      else remoteClient.call(bar.winId, "open-settings-clicked", [], function(value, error) {
        if (!error) Qt.callLater(function() { root.modelCatalogueRequested() })
      })
      return true
    }
    function strip(mode: int): bool { return root.setStrip(mode) }
    function stop(): bool { return root.quitDaemon() }
    function start(): bool { return root.startDaemon() }
    function status(): string {
      return JSON.stringify({uiSource: String(Qt.resolvedUrl(".")), running: root.running, stopped: root.userStopped, strip: root.stripMode,
        stealthRequested: root.stealthRequested, stealthRuleApplied: root.stealthRuleApplied,
        windows: remoteClient.windowList.map(function(w) { return {id: w.winId, type: w.type, visible: w.visible, geometry: w.geometry} })})
    }
  }
  // This file sits at the plugin root, next to bin/ and locales/.
  readonly property string pluginDir: decodeURIComponent(String(Qt.resolvedUrl(".")).replace("file://", "")).replace(/\/$/, "")
  readonly property string binDir: root.pluginDir + "/bin/"

  // Suflyor's own interface language once suflyord reports it, the shell's before that.
  readonly property string shellLocale: String(Commons.I18n?.language || Qt.locale().name).indexOf("ru") === 0 ? "ru" : "en"
  // A disconnect clears globals. Keep the last confirmed language for
  // the stopped and recovery controls until a new daemon reports one.
  property string lastLocale: ""
  readonly property string reportedLocale: {
    const revision = remoteClient.globalsRev
    return remoteClient.globals["Suflyor.locale"] || ""
  }
  onReportedLocaleChanged: {
    if (reportedLocale === "ru" || reportedLocale === "en") lastLocale = reportedLocale
  }
  readonly property string locale: lastLocale || shellLocale
  // Strings of the Slint catalog (locales/ru.json) plus the plugin's own (plugin.ru.json).
  property var slintCatalog: ({})
  property var pluginCatalog: ({})
  readonly property var catalog: Object.assign({}, root.slintCatalog, root.pluginCatalog)

  readonly property alias client: remoteClient
  readonly property bool running: remoteClient.connected && remoteClient.ready
  readonly property bool captureReady: {
    var revision = remoteClient.globalsRev
    // Wait for the first rule attempt; on failure keep the warning and controls usable.
    return running && (!stealthRequested || typeof remoteClient.globals["Suflyor.stealth-rule-applied"] === "boolean")
  }
  readonly property bool stealthRequested: {
    var revision = remoteClient.globalsRev
    return remoteClient.globals["Suflyor.stealth-requested"] === true
  }
  readonly property bool stealthRuleApplied: {
    var revision = remoteClient.globalsRev
    return remoteClient.globals["Suflyor.stealth-rule-applied"] === true
  }
  // Three starts without a connection: the binary is missing or broken.
  property bool daemonFailed: false
  property int startAttempts: 0
  property double lastStart: 0

  // English msgid in, the language's text out; `{}` and `{0}` holes as in Slint's @tr.
  function tr(msgid, args) {
    var text = root.locale === "ru" && typeof root.catalog[msgid] === "string" ? root.catalog[msgid] : msgid
    if (!args) return text
    var next = 0
    return text.replace(/\{(\d*)\}/g, function (_, index) {
      var i = index === "" ? next++ : Number(index)
      return i < args.length ? String(args[i]) : ""
    })
  }

  // suflyord runs detached, so a shell restart does not end a session; its singleton
  // lock makes a second start exit at once. Started only while nobody answers.
  function ensureDaemon() {
    if (remoteClient.connected || root.daemonFailed || root.userStopped) return
    var now = Date.now()
    if (now - root.lastStart < 10000) return
    if (root.startAttempts >= 3) {
      root.daemonFailed = true
      return
    }
    root.lastStart = now
    root.startAttempts++
    Quickshell.execDetached([root.binDir + "suflyord"])
    remoteClient.daemonStarting()
  }

  readonly property var daemonBar: remoteClient.first("OverlayBarWindow")
  // Quit can arrive before the detached process has opened either socket.
  // Only listen for its bar during startup; never start a daemon to stop it.
  Timer { id: pendingStop; interval: 15000 }
  onDaemonBarChanged: if (root.daemonBar && root.userStopped) root.stopBar()
  function stopBar() {
    pendingStop.stop()
    remoteClient.call(root.daemonBar.winId, "quit-confirm", [])
  }
  function quitDaemon() {
    if (root.userStopped) return true
    layoutPrefs.stopped = true
    layoutPrefs.sync()
    root.expandedTile = ""
    if (root.daemonBar) root.stopBar()
    else {
      pendingStop.start()
      Quickshell.execDetached([root.binDir + "suflyord", "--command", "quit"])
    }
    return true
  }

  function startDaemon() {
    if (root.userStopped || root.daemonFailed) {
      pendingStop.stop()
      layoutPrefs.stopped = false
      layoutPrefs.sync()
      root.daemonFailed = false
      root.startAttempts = 0
      root.lastStart = 0
    }
    root.ensureDaemon()
    remoteClient.reconnect()
    return true
  }

  // A surface opens on the focused monitor, as the shell's own overlays do, and stays there.
  function focusedScreen() {
    var monitor = Hyprland.focusedMonitor
    var name = monitor ? String(monitor.name || "") : ""
    for (let i = 0; i < Quickshell.screens.length; i++) {
      if (Quickshell.screens[i].name === name) return Quickshell.screens[i]
    }
    return Quickshell.screens.length > 0 ? Quickshell.screens[0] : null
  }

  RemoteClient {
    id: remoteClient
    locale: root.shellLocale
    autoConnect: !root.userStopped || pendingStop.running
    onConnectedChanged: if (connected) root.startAttempts = 0
    // An explicit refusal can beat the fallback timer. Recheck saved stop,
    // connection and retry limits on the same path as the watchdog.
    onConnectionFailed: if (root.lastStart === 0) Qt.callLater(root.ensureDaemon)
    onWindowClosed: function(winId) { root.clearTileScroll(winId) }
  }

  // Preserve reading scroll positions across daemon socket reconnects.
  // Entries are keyed by winId + sequence + question and cleared on explicit close.
  property var savedTileScroll: ({})
  property var savedStripScroll: ({ seq: -1, contentY: 0 })
  function saveTileScroll(winId, seq, question, contentY) {
    if (!winId) return
    savedTileScroll[winId] = { seq: seq, question: question || "", contentY: contentY }
  }
  function restoreTileScroll(winId, seq, question) {
    const entry = winId ? savedTileScroll[winId] : null
    if (!entry) return -1
    if (entry.seq !== seq || entry.question !== (question || "")) return -1
    return entry.contentY
  }
  function clearTileScroll(winId) {
    if (winId && savedTileScroll[winId] !== undefined) delete savedTileScroll[winId]
  }

  Core.Settings {
    id: layoutPrefs
    location: "file://" + (Quickshell.env("XDG_CONFIG_HOME") || Quickshell.env("HOME") + "/.config") + "/suflyor/omarchy-layout.ini"
    property int mode: 0
    property string monitor: ""
    property bool autoCloseDocked: false
    property string restoreWideMonitor: ""
    property bool stopped: false
  }
  readonly property bool userStopped: layoutPrefs.stopped
  readonly property int stripMode: layoutPrefs.mode
  readonly property bool stripAutoClose: layoutPrefs.autoCloseDocked
  readonly property var stripScreen: !layoutPrefs.mode ? null
    : (Quickshell.screens.find(s => s.name === layoutPrefs.monitor) || root.focusedScreen())
  readonly property string stripMonitorName: stripScreen ? String(stripScreen.name || "") : ""
  function sidebarWidth(screen, mode) {
    if (!screen || !mode) return 0
    return mode === 1 ? Math.round(screen.width - screen.height * 1.6)
                      : Math.min(320, Math.floor(screen.width / 3))
  }
  readonly property int stripWidth: sidebarWidth(stripScreen, stripMode)
  readonly property bool docked: root.running && root.stripWidth >= 128
  property string expandedTile: ""
  function setStrip(mode, targetScreen, restoreWideMonitor) {
    const screen = targetScreen || root.focusedScreen()
    if (![0, 1, 2].includes(mode) || (mode && sidebarWidth(screen, mode) < 128)) return false
    layoutPrefs.restoreWideMonitor = restoreWideMonitor || ""
    layoutPrefs.monitor = mode ? screen.name : ""
    layoutPrefs.mode = mode
    layoutPrefs.sync()
    root.expandedTile = ""
    return true
  }
  function toggleDesktopStrip() {
    if (stripMode !== 1)
      return setStrip(1, root.focusedScreen(), stripMode === 2 ? stripMonitorName : "")
    const previous = Quickshell.screens.find(s => s.name === layoutPrefs.restoreWideMonitor)
    return previous && sidebarWidth(previous, 2) >= 128 ? setStrip(2, previous) : setStrip(0)
  }
  function setStripAutoClose(enabled) {
    layoutPrefs.autoCloseDocked = !!enabled
    layoutPrefs.sync()
  }
  function moveStripToFocusedMonitor() {
    if (!layoutPrefs.mode) return false
    const screen = root.focusedScreen()
    if (sidebarWidth(screen, layoutPrefs.mode) < 128) return false
    layoutPrefs.monitor = screen.name
    layoutPrefs.sync()
    return true
  }
  ReadingStrip { service: root }

  // One layer per tile; Variants keeps a tile's surface while others open and close.
  Variants {
    model: remoteClient.windowList.filter(function (w) { return w.type === "TileWindow" })
    delegate: TileLayer { service: root }
  }

  Variants {
    model: remoteClient.windowList.filter(function (w) { return w.type === "SettingsWindow" })
    delegate: SettingsLayer { service: root }
  }

  // Shown on Omarchy by other means: the tray menu by the bar widget, the lock menu
  // inside the bar panel, region capture by slurp.
  readonly property var auxTypes: ["ArchiveWindow", "TranscriptWindow", "PaletteWindow", "HelpWindow",
    "WizardWindow", "RecoverOfferWindow", "TextAskWindow", "QuestionsQueueWindow"]
  Variants {
    model: remoteClient.windowList.filter(function (w) { return root.auxTypes.indexOf(w.type) >= 0 })
    delegate: AuxLayer { service: root }
  }

  Timer {
    // Let saved preferences load and give an existing socket the first turn.
    // The steady-state watchdog and ten-second spawn limit still apply.
    interval: root.lastStart === 0 ? 50 : 2000
    repeat: true
    running: !remoteClient.connected && !root.daemonFailed && !root.userStopped
    onTriggered: root.ensureDaemon()
  }

  FileView {
    path: root.pluginDir + "/locales/ru.json"
    printErrors: false
    onLoaded: {
      try { root.slintCatalog = JSON.parse(text()) } catch (e) { root.slintCatalog = ({}) }
    }
  }

  FileView {
    path: root.pluginDir + "/locales/plugin.ru.json"
    printErrors: false
    onLoaded: {
      try { root.pluginCatalog = JSON.parse(text()) } catch (e) { root.pluginCatalog = ({}) }
    }
  }
}
