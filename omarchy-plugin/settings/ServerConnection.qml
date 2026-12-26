pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import "controls" as C

// Only the shared server-request callback commits a new route, after a real answer.
C.SettingsCard {
  id: root
  required property var view
  function p(key, fallback) { return view.p(key, fallback) }
  function tr(key, args) { return view.tr(key, args) }
  function set(key, value) { view.set(key, value) }
  function edited(source) { view.call("server-edited", [source]) }
  readonly property int page: p("model-source-page", 0)
  readonly property bool busy: p("server-busy", false)
  readonly property bool showForm: page === 1 || (page === 2 && p("cloud-service-index", 0) === 0)
  readonly property bool canCheck: !busy && p("server-url", "").trim() !== ""
  readonly property var options: p("server-options", [])
  function open(page) {
    view.call("model-source-browse", [page])
    if (page === 2) {
      set("cloud-service-index", 0)
      edited(true)
    }
  }
  C.SettingsButtonsRow {
    C.SettingsButton {
      enabled: root.view.idle && !root.busy
      text: root.tr("Connect by address…")
      onClicked: root.open(1)
    }
    C.SettingsButton {
      enabled: root.view.idle && !root.busy
      text: root.tr("OpenAI-compatible bridge")
      onClicked: root.open(2)
    }
    C.SettingsButton {
      enabled: root.view.idle && !root.busy
      text: root.tr("Ninitux AI")
      onClicked: root.view.openP100()
    }
  }
  C.WrapBlock {
    visible: root.showForm
    C.SectionTitle { text: root.tr(root.page === 1 ? "Model server" : "OpenAI-compatible bridge") }
    C.SettingsLineEdit {
      text: root.p("server-url", "")
      placeholderText: root.tr("Server address")
      onTextEdited: {
        root.set("server-url", text)
        root.set("server-token", "")
        root.set("server-clear-key", false)
        if (!root.p("server-model-manual", false)) root.set("server-model", "")
        root.edited(true)
      }
    }
    C.SettingsLineEdit {
      text: root.p("server-token", "")
      password: true
      placeholderText: root.tr("Token (optional)")
      onTextEdited: {
        root.set("server-token", text)
        if (root.p("server-index", -1) >= 0 && !root.p("server-model-manual", false)) root.set("server-model", "")
        root.edited(true)
      }
    }
    C.DarkCheck {
      visible: root.p("server-key-saved", false) && !root.p("server-token", "")
      text: root.tr("Connect without a saved token")
      checked: root.p("server-clear-key", false)
      onToggled: function(value) { root.set("server-clear-key", value); root.edited(true) }
    }
    C.SettingsButton { text: root.tr("Load models"); enabled: root.canCheck; onClicked: root.view.call("server-request", [false]) }
    C.SettingsComboBox {
      visible: root.options.length > 0
      model: [root.tr("Select a model…")].concat(root.options)
      currentIndex: root.p("server-index", -1) + 1
      onSelected: function(index) {
        root.set("server-index", index - 1)
        root.set("server-model", index ? root.options[index - 1] : "")
        root.set("server-model-manual", false)
        root.edited(false)
      }
    }
    C.SettingsLineEdit {
      text: root.p("server-model", "")
      placeholderText: root.tr("Enter model ID")
      onTextEdited: {
        root.set("server-model", text)
        root.set("server-model-manual", true)
        root.set("server-index", -1)
        root.edited(false)
      }
    }
    C.DarkCheck {
      text: root.tr("Use this model for screenshots ({})", [root.p("shortcut-labels", [])[4]])
      checked: root.p("server-vision", false)
      enabled: !root.busy
      onToggled: function(value) { root.set("server-vision", value); root.edited(false) }
    }
    C.SettingsButtonsRow {
      C.SettingsButton {
        text: root.tr("Test and apply")
        enabled: root.canCheck && root.view.idle && root.p("server-model", "").trim() !== ""
        onClicked: root.view.call("server-request", [true])
      }
      C.SettingsButton {
        visible: root.p("server-vision-fallback-ready", false)
        text: root.tr("Apply for text answers only")
        enabled: !root.busy && root.view.idle
        onClicked: root.view.call("server-apply-text-only")
      }
      C.SettingsButton { text: root.tr("Close"); onClicked: root.open(0) }
    }
    C.StatusLine { text: root.p("server-status", "") }
  }
}
