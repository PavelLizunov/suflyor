pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons
import "controls" as C

// SettingsWindow tab 10. Remote state is authoritative, including async dictation/AI results.
Column {
  id: root
  function p(key, fallback) { return win ? win.prop(key, fallback) : fallback }
  function tr(key) { return service ? service.tr(key, []) : "" }
  property var win: null
  property var service: null
  readonly property var profileNames: win ? win.prop("profile-names", []) : []
  readonly property int profileIndex: win ? win.prop("active-profile-index", -1) : -1
  readonly property string profileName: win ? win.prop("profile-name-input", "") : ""
  readonly property string context: win ? win.prop("meeting-context-input", "") : ""
  readonly property bool dictating: win ? win.prop("context-dictating", false) : false
  readonly property bool processing: win ? win.prop("context-processing", false) : false
  readonly property string result: win ? win.prop("meeting-context-result", "") : ""
  readonly property bool dirty: root.context !== root.p("saved-profile-context", "")
  readonly property bool ready: !root.dictating && !root.processing && !root.dirty
  function set(key, value) {
    if (root.win && root.service) root.service.client.set(root.win.winId, key, value)
  }
  function call(name, args) {
    if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [])
  }
  function addProfile() {
    if (!root.win || !root.service) return
    const count = root.profileNames.length
    root.service.client.call(root.win.winId, "profile-add", [root.profileName], function(value, error) {
      if (!error && root.profileNames.length > count) {
        editor.forceActiveFocus()
        editor.cursorPosition = 0
      }
    })
  }
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)

  C.SettingsCard {
    objectName: "profile-card"
    width: Math.max(0, root.width - root.padding * 2)
    C.SectionTitle { text: root.tr("Saved profiles") }
    C.SettingsComboBox {
      objectName: "profile-picker-row"
      visible: root.profileNames.length > 0
      model: root.profileNames
      currentIndex: root.profileIndex
      enabled: root.ready
      onSelected: function(index) { root.call("profile-selected", [index]) }
    }
    C.SettingsFieldRow {
      C.SettingsLineEdit {
        objectName: "profile-name-field"
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        placeholderText: root.tr("profile name")
        text: root.profileName
        onTextEdited: root.set("profile-name-input", text)
        onAccepted: if (add.enabled) root.addProfile()
      }
      C.SettingsButton {
        objectName: "profile-rename"
        compact: true
        text: root.tr("Rename")
        enabled: root.ready && root.profileIndex >= 0 && root.profileName.trim() !== ""
        onClicked: root.call("profile-rename", [root.profileName])
      }
      C.SettingsButton {
        objectName: "profile-delete"
        compact: true
        iconName: "trash"
        text: root.tr("Move to trash")
        enabled: root.ready && root.profileIndex >= 0
        onClicked: root.call("profile-delete")
      }
    }
    C.SettingsFieldRow {
      C.SettingsComboBox {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Accessible.name: root.tr("New profile template")
        model: root.p("profile-templates", [])
        currentIndex: root.p("profile-template-index", 0)
        onSelected: function(index) { root.set("profile-template-index", index) }
      }
      C.SettingsButton {
        id: add
        objectName: "profile-add"
        compact: true
        iconName: "plus"
        text: root.tr("Add profile")
        enabled: root.ready && (root.profileName.trim() !== "" || root.p("profile-template-index", 0) > 0)
        onClicked: root.addProfile()
      }
    }
    C.WrapBlock {
      visible: root.p("deleted-profiles", []).length > 0
      C.SettingsFieldRow {
        C.SettingsCaption { text: root.tr("Trash") }
        C.SettingsComboBox {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          model: root.p("deleted-profiles", [])
          currentIndex: root.p("restore-profile-index", 0)
          onSelected: function(index) {
            root.set("restore-profile-index", index)
            root.set("profile-trash-confirm", 0)
          }
        }
        C.SettingsButton {
          compact: true
          text: root.tr("Restore")
          enabled: root.ready
          onClicked: {
            root.set("profile-trash-confirm", 0)
            root.call("profile-restore", [root.p("restore-profile-index", 0)])
          }
        }
        C.SettingsButton {
          compact: true
          text: root.tr("Delete permanently")
          enabled: root.ready
          onClicked: root.set("profile-trash-confirm", 1)
        }
        C.SettingsButton {
          visible: root.p("deleted-profiles", []).length > 1
          compact: true
          text: root.tr("Empty trash")
          enabled: root.ready
          onClicked: root.set("profile-trash-confirm", 2)
        }
      }
      C.SettingsFieldRow {
        visible: root.p("profile-trash-confirm", 0) !== 0
        C.SettingsCaption {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          text: root.tr(root.p("profile-trash-confirm", 0) === 2
            ? "Empty profile trash permanently? This cannot be undone."
            : "Delete this profile from trash permanently? This cannot be undone.")
          color: Color.urgent
        }
        C.SettingsButton {
          compact: true
          text: root.tr("Cancel")
          onClicked: root.set("profile-trash-confirm", 0)
        }
        C.SettingsDangerButton {
          compact: true
          text: root.tr("Confirm delete")
          enabled: root.ready
          onClicked: {
            if (root.p("profile-trash-confirm", 0) === 2) root.call("profile-clear-trash")
            else root.call("profile-purge", [root.p("restore-profile-index", 0)])
          }
        }
      }
    }
    C.SettingsFieldRow {
      visible: root.dirty
      C.SettingsCaption { Layout.fillWidth: true; text: root.tr("Unsaved changes") }
      C.SettingsButton {
        compact: true
        text: root.tr("Discard changes")
        enabled: !root.processing && !root.dictating
        onClicked: {
          root.set("meeting-context-input", root.p("saved-profile-context", ""))
          root.set("meeting-context-result", "")
        }
      }
    }
    C.StatusLine { text: root.result; tone: "accent" }
    C.SettingsTextEdit {
      id: editor
      readOnly: root.processing
      text: root.context
      placeholderText: root.service ? root.service.tr("e.g. SRE interview; brief answers, AWS examples.", []) : ""
      onEdited: function(text) {
        if (text === root.context) return
        root.set("meeting-context-input", text)
        if (root.result) root.set("meeting-context-result", "")
      }
    }
    C.SettingsButtonsRow {
      C.SettingsButton {
        iconName: root.dictating ? "stop" : "mic"
        text: root.service ? root.service.tr(root.dictating ? "Stop recording" : "Dictate", []) : ""
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "context-dictate-clicked", [])
      }
      C.SettingsButton {
        iconName: "check"
        enabled: !root.processing && !root.dictating
        text: root.service ? root.service.tr("Save context", []) : ""
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "meeting-context-save", [root.context])
      }
      C.SettingsButton {
        iconName: "ai"
        text: root.service ? root.service.tr(root.processing ? "Structuring…" : "Structure via AI", []) : ""
        enabled: !root.processing
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "context-process-clicked", [])
      }
    }
  }
  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption {
      text: root.service ? root.service.tr("Describe your call to draft a profile with the subscription assistant. Review the draft before using it for live answers.", []) : ""
      font.pixelSize: Style.font.body
    }
    // The empty-state hint keeps a full row instead of squeezing the name field.
    C.SettingsLineEdit { id: profileLink; password: true; placeholderText: root.tr("vpnctl subscription link (if needed)"); enabled: !root.p("call-draft-busy", false) }
    C.SettingsLineEdit { text: root.win ? root.p("call-seed", "") : ""; placeholderText: root.tr("What is the call about, and what do you want to achieve?"); enabled: !root.p("call-draft-busy", false); onTextEdited: root.service.client.set(root.win.winId, "call-seed", text) }
    C.SettingsButton { text: root.tr(root.p("call-draft-busy", false) ? "Preparing draft…" : "Draft a profile with vpnctl"); enabled: !root.p("call-draft-busy", false) && root.p("call-seed", "") !== ""; onClicked: { root.service.client.call(root.win.winId, "draft-call-profile", [profileLink.text, root.p("call-seed", "")]); profileLink.clear() } }
    C.StatusLine { text: root.p("call-draft-status", ""); visible: text !== "" }
    ColumnLayout {
      visible: root.p("call-draft-name", "") !== "" || root.p("call-draft-context", "") !== ""
      width: parent.width
      C.SettingsCaption { Layout.fillWidth: true; text: root.tr("Assistant draft"); font.pixelSize: Style.font.body; font.bold: true }
      C.SettingsLineEdit { Layout.fillWidth: true; text: root.p("call-draft-name", ""); placeholderText: root.tr("draft name"); onTextEdited: if (root.win && root.service) root.service.client.set(root.win.winId, "call-draft-name", text) }
      C.SettingsTextEdit { Layout.fillWidth: true; text: root.p("call-draft-context", ""); placeholderText: root.tr("draft context"); onEdited: value => { if (root.win && root.service && value !== root.p("call-draft-context", "")) root.service.client.set(root.win.winId, "call-draft-context", value) } }
      RowLayout {
        Layout.fillWidth: true
        spacing: Style.space(8)
        C.SettingsButton { text: root.tr("Use this call profile"); enabled: !root.p("call-draft-busy", false) && root.p("call-draft-name", "") !== "" && root.p("call-draft-context", "") !== ""; onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "use-call-draft", [root.p("call-draft-name", ""),root.p("call-draft-context", "")]) }
        C.SettingsButton { text: root.tr("Discard draft"); onClicked: { if (!root.win || !root.service) return; root.service.client.set(root.win.winId, "call-draft-name", ""); root.service.client.set(root.win.winId, "call-draft-context", ""); root.service.client.set(root.win.winId, "call-draft-status", ""); } }
      }
    }
  }
}
