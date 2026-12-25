pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons
import qs.Commons as Commons
import "controls" as C

Column {
  id: root
  property var win: null
  property var service: null
  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function tr(text, args) { return root.service ? root.service.tr(text, args || []) : "" }
  function call(name, args) {
    if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [])
  }
  readonly property var labels: p("shortcut-labels", [])
  readonly property var missing: p("shortcut-missing", [])
  readonly property int editing: p("shortcut-edit", -1)
  readonly property int errorCode: p("shortcut-error", 0)
  readonly property string preview: p("shortcut-preview", "")
  readonly property bool canSave: preview !== "" && errorCode !== 1 && errorCode !== 2
  readonly property bool focusedWindow: Window.active
  onFocusedWindowChanged: if (!focusedWindow && editing >= 0) call("shortcut-cancel")
  onEditingChanged: if (editing >= 0) Qt.callLater(function() {
    if (root.editing >= 0) root.forceActiveFocus()
  })

  // Qt delivers XKB scan codes on Wayland. Prefer physical key positions
  // so a Cyrillic layout and Shift+digit produce the same chord as Slint.
  function keyName(event) {
    const scan = event.nativeScanCode
    if (scan >= 10 && scan <= 19) return "1234567890"[scan - 10]
    if (scan >= 24 && scan <= 33) return "QWERTYUIOP"[scan - 24]
    if (scan >= 38 && scan <= 46) return "ASDFGHJKL"[scan - 38]
    if (scan >= 52 && scan <= 58) return "ZXCVBNM"[scan - 52]
    if (event.key >= Qt.Key_F1 && event.key <= Qt.Key_F24) return "F" + (1 + event.key - Qt.Key_F1)
    if (event.key === Qt.Key_Space) return "Space"
    if ((event.key >= Qt.Key_A && event.key <= Qt.Key_Z) || (event.key >= Qt.Key_0 && event.key <= Qt.Key_9))
      return String.fromCharCode(event.key)
    return ""
  }
  Keys.onPressed: function(event) {
    if (root.editing < 0) return
    event.accepted = true
    if (event.isAutoRepeat) return
    switch (event.key) {
    case Qt.Key_Shift: case Qt.Key_Control: case Qt.Key_Alt: case Qt.Key_Meta: case Qt.Key_Super_L: case Qt.Key_Super_R: return
    case Qt.Key_Escape: root.call("shortcut-cancel"); return
    case Qt.Key_Return: case Qt.Key_Enter:
      // The host validates the queued preview even if the reply is still in flight.
      root.call("shortcut-apply")
      return
    }
    const mods = event.modifiers
    const key = root.keyName(event)
    let chord = ""
    if (mods & Qt.MetaModifier) chord += "Super+"
    if (mods & Qt.ControlModifier) chord += "Ctrl+"
    if (mods & Qt.ShiftModifier) chord += "Shift+"
    if (mods & Qt.AltModifier) chord += "Alt+"
    root.call("shortcut-input", [chord + key])
  }
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)
  C.ShortcutActions { id: actions; service: root.service }

  C.SettingsCard {
    visible: root.editing < 0
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption {
      text: root.tr("Select a shortcut to change it. Shortcuts work in any app.") + " " + root.tr("Super is the Windows key.")
    }
    C.SettingsSeparator {}
    Repeater {
      model: root.labels
      delegate: RowLayout {
        id: entry
        required property int index
        required property var modelData
        width: parent.width
        spacing: Style.space(10)
        C.SettingsButton {
          text: entry.modelData.replace(/\+/g, "+\u200b")
          Layout.fillWidth: false
          Layout.preferredWidth: Style.space(150)
          Accessible.name: actions.label(entry.index) + " " + entry.modelData
          onClicked: root.call("shortcut-begin", [entry.index])
        }
        C.SettingsCaption {
          Layout.fillWidth: true
          text: actions.label(entry.index) + (root.missing[entry.index] ? " · " + root.tr("Unavailable") : "")
          color: root.missing[entry.index] ? Commons.Color.urgent : Commons.Color.foreground
          font.pixelSize: Style.font.body
        }
      }
    }
  }
  C.SettingsCard {
    visible: root.editing >= 0
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption { text: actions.label(root.editing); font.bold: true }
    C.SettingsCaption {
      text: root.preview || root.tr("Press a new shortcut")
      color: Commons.Color.accent
      font.pixelSize: Style.font.title
      font.bold: true
    }
    C.StatusLine {
      text: root.errorCode === 1 ? root.tr("Choose another shortcut. This one is reserved or unsupported.")
        : root.errorCode === 2 ? root.tr("Already used for “{}”.", [actions.label(root.p("shortcut-conflict", -1))])
        : root.errorCode === 3 ? root.tr("The system could not register this shortcut. Choose another one.")
        : root.errorCode === 4 ? root.tr("Could not save. The previous shortcut is unchanged.")
        : root.errorCode === 5 ? root.tr("Could not restore a shortcut. Check Diagnostics and restart the app.")
        : root.errorCode === 6 ? root.tr("Release the recording shortcut first.")
        : root.preview ? root.tr("Enter to save, Esc to cancel.")
        : root.tr("Use an F-key, or press a letter, number or Space with Ctrl, Alt or Super.")
      tone: root.errorCode ? "warning" : "neutral"
    }
    C.SettingsButton {
      text: root.tr("Use default ({})", [root.p("shortcut-standard", "")])
      onClicked: { root.call("shortcut-default"); root.forceActiveFocus() }
    }
    C.SettingsButtonsRow {
      C.SettingsButton { text: root.tr("Cancel"); onClicked: root.call("shortcut-cancel") }
      C.SettingsButton {
        text: root.tr("Save")
        enabled: root.canSave
        onClicked: { root.call("shortcut-apply"); root.forceActiveFocus() }
      }
    }
  }
}
