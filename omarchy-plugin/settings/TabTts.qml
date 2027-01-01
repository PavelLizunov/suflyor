pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import "controls" as C

// SettingsWindow tab 5. Installation and test results remain host-owned.
Column {
  id: root
  property var win: null
  property var service: null
  readonly property int engine: win ? win.prop("tts-engine-index", 0) : 0
  readonly property bool available: win ? win.prop("tts-available", false) : false
  readonly property bool installing: win ? win.prop("tts-installing", false) : false
  readonly property int phase: win ? win.prop("tts-install-phase", 0) : 0
  readonly property string installLabel: win ? win.prop("tts-install-label", "") : ""
  readonly property bool teraInstalling: win ? win.prop("tera-installing", false) : false
  readonly property int teraPhase: win ? win.prop("tera-install-phase", 0) : 0
  readonly property string teraLabel: win ? win.prop("tera-install-label", "") : ""
  readonly property bool zonosActive: win ? win.prop("zonos-engine-active", false) : false
  readonly property bool zonosInstalled: win ? win.prop("zonos-installed", false) : false
  readonly property bool zonosInstalling: win ? win.prop("zonos-installing", false) : false
  readonly property int zonosPhase: win ? win.prop("zonos-install-phase", 0) : 0
  readonly property string zonosLabel: win ? win.prop("zonos-install-label", "") : ""
  readonly property string zonosStatus: win ? win.prop("zonos-model-status", "") : ""
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)

  function choose(propertyName, callbackName, index) {
    if (!root.win || !root.service) return
    root.service.client.set(root.win.winId, propertyName, index)
    root.service.client.call(root.win.winId, callbackName, [index])
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    title: root.service ? root.service.tr("Read aloud", []) : ""
    C.SettingsCaption {
      text: root.service && root.win ? root.service.tr("Read selected text ({}) or a screen region ({}) aloud. Pause or resume with {}.", [root.win.prop("shortcut-labels", [])[7], root.win.prop("shortcut-labels", [])[8], root.win.prop("shortcut-labels", [])[9]]) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsRow {
      label: root.service ? root.service.tr("Engine:", []) : ""
      C.SettingsComboBox {
        model: root.win ? root.win.prop("tts-engine-names", []) : []
        currentIndex: root.engine
        enabled: !root.zonosInstalling
        onSelected: function(index) {
          if (root.win && root.service) root.service.client.call(root.win.winId, "tts-engine-changed", [index])
        }
      }
    }
    C.WrapBlock {
      visible: root.engine === 0
      spacing: Style.space(6)
      C.SettingsRow {
        visible: root.available
        label: root.service ? root.service.tr("Voice:", []) : ""
        C.SettingsComboBox {
          model: root.win ? root.win.prop("tts-voice-names", []) : []
          currentIndex: root.win ? root.win.prop("tts-voice-index", 0) : 0
          onSelected: function(index) {
            root.choose("tts-voice-index", "tts-voice-changed", index)
          }
        }
      }
      C.WrapBlock {
        visible: !root.available
        spacing: Style.space(6)
        C.SettingsCaption {
          text: root.service ? root.service.tr("Neural voices aren't installed yet — download them (Irina + Ruslan, ~130 MB).", []) : ""
          font.pixelSize: Style.font.body
        }
        C.SettingsButton {
          iconName: "update"
          text: root.service ? root.service.tr(root.installing ? "Installing…" : "Install voices", []) : ""
          enabled: !root.installing
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "tts-install-clicked", [])
        }
      }
      C.StatusLine {
        visible: root.phase !== 0
        text: {
          if (!root.service) return ""
          if (root.phase === 1) return root.service.tr("Preparing…", [])
          if (root.phase === 2) return root.service.tr("Downloading: {}…", [root.installLabel])
          if (root.phase === 3) return root.service.tr("Verifying: {}…", [root.installLabel])
          if (root.phase === 4) return root.service.tr("Unpacking: {}…", [root.installLabel])
          if (root.phase === 5) return root.service.tr("{} — already installed", [root.installLabel])
          if (root.phase === 6) return root.service.tr("Voices installed", [])
          var retry = " (" + root.service.tr("Install voices", []) + ")"
          if (root.phase === 7) return root.service.tr("Installed partially; failed: {}", [root.installLabel]) + retry
          if (root.phase === 9) return root.service.tr("{} — download failed (retry later)", [root.installLabel]) + retry
          return root.service.tr("Couldn't install the voices — check the connection and retry.", []) + retry
        }
        font.pixelSize: Style.font.body
      }
    }
    C.WrapBlock {
      visible: root.engine === 1
      spacing: Style.space(6)
      C.SettingsCaption {
        text: root.service ? root.service.tr("Experimental TeraTTS v2 voices for Russian and English. Downloads about 370 MB on demand. Piper reads aloud until installation finishes. Speaker detection is configured separately.", []) : ""
        font.pixelSize: Style.font.body
      }
      C.StatusLine {
        text: root.win ? root.win.prop("tera-model-status", "") : ""
        font.pixelSize: Style.font.body
      }
      C.SettingsRow {
        visible: root.available
        label: root.service ? root.service.tr("Voice:", []) : ""
        C.SettingsComboBox {
          model: root.win ? root.win.prop("tts-voice-names", []) : []
          currentIndex: root.win ? root.win.prop("tts-voice-index", 0) : 0
          onSelected: function(index) {
            root.choose("tts-voice-index", "tts-voice-changed", index)
          }
        }
      }
      C.SettingsButtonsRow {
        visible: !root.available || root.teraInstalling
        C.SettingsButton {
          iconName: "update"
          text: root.service ? root.service.tr(root.teraInstalling ? "Installing…" : "Install model", []) : ""
          enabled: !root.teraInstalling && !root.available
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "tera-install-clicked", [])
        }
        C.SettingsButton {
          visible: root.teraInstalling
          text: root.service ? root.service.tr("Cancel", []) : ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "tera-install-cancel-clicked", [])
        }
      }
      C.StatusLine {
        visible: root.teraPhase !== 0
        text: {
          if (!root.service) return ""
          if (root.teraPhase === 1) return root.service.tr("Preparing…", [])
          if (root.teraPhase === 2) return root.service.tr("Downloading: {}…", [root.teraLabel])
          if (root.teraPhase === 3) return root.service.tr("Verifying: {}…", [root.teraLabel])
          if (root.teraPhase === 4) return root.service.tr("Publishing…", [])
          if (root.teraPhase === 6) return root.service.tr("Model installed", [])
          if (root.teraPhase === 8) return root.service.tr("Install cancelled", [])
          return root.service.tr("Couldn't install the model — check the connection and retry.", [])
            + " (" + root.service.tr("Install model", []) + ")"
        }
        font.pixelSize: Style.font.body
      }
    }
    C.WrapBlock {
      visible: root.zonosActive
      spacing: Style.space(6)
      C.SettingsCaption {
        text: root.service ? root.service.tr("Local neural voice ZONOS3-Mini (nini-work, Russian). Text stays on this computer. Downloads about 1.15 GB on demand.", []) : ""
        font.pixelSize: Style.font.body
      }
      C.StatusLine {
        visible: !root.zonosInstalling
        text: root.zonosStatus
        font.pixelSize: Style.font.body
      }
      C.SettingsRow {
        visible: root.available
        label: root.service ? root.service.tr("Voice:", []) : ""
        C.SettingsComboBox {
          model: root.win ? root.win.prop("tts-voice-names", []) : []
          currentIndex: root.win ? root.win.prop("tts-voice-index", 0) : 0
          onSelected: function(index) {
            root.choose("tts-voice-index", "tts-voice-changed", index)
          }
        }
      }
      C.SettingsButtonsRow {
        C.SettingsButton {
          iconName: "update"
          text: root.service
            ? (root.zonosInstalling
              ? root.service.tr("Installing…", [])
              : !root.zonosInstalled
                ? root.service.tr("Install voice", [])
                : root.available
                  ? root.service.tr("Verify and repair", [])
                  : root.service.tr("Verify and select", []))
            : ""
          enabled: !root.zonosInstalling
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "zonos-install-clicked", [])
        }
        C.SettingsButton {
          visible: root.zonosInstalling
          text: root.service ? root.service.tr("Cancel", []) : ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "zonos-install-cancel-clicked", [])
        }
      }
      C.StatusLine {
        visible: root.zonosPhase !== 0
        text: {
          if (!root.service) return ""
          if (root.zonosPhase === 1) return root.service.tr("Preparing…", [])
          if (root.zonosPhase === 2) return root.service.tr("Downloading: {}…", [root.zonosLabel])
          if (root.zonosPhase === 3) return root.service.tr("Checking local synthesis…", [])
          if (root.zonosPhase === 6) return root.service.tr("Voice installed and selected", [])
          if (root.zonosPhase === 8) return root.service.tr("Install cancelled", [])
          return root.service.tr("Couldn't install the voice — check the connection and free space, then retry.", [])
        }
        font.pixelSize: Style.font.body
      }
    }
    C.SettingsRow {
      label: root.service ? root.service.tr("Speed:", []) : ""
      C.SettingsComboBox {
        // These are literal multiplier labels in Slint, not catalog msgids.
        model: root.service ? [root.service.tr("0.75×", []), root.service.tr("1.0×", []), root.service.tr("1.3×", []), root.service.tr("1.5×", []), root.service.tr("2.0×", [])] : []
        currentIndex: root.win ? root.win.prop("tts-rate-index", 1) : 1
        onSelected: function(index) {
          root.choose("tts-rate-index", "tts-rate-changed", index)
        }
      }
    }
    C.SettingsButton {
      iconName: "voice"
      text: root.service ? root.service.tr("Test voice", []) : ""
      enabled: root.available
      onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "tts-test-clicked", [])
    }
    C.StatusLine {
      readonly property int result: root.win ? root.win.prop("tts-test-tone", 0) : 0
      text: root.win ? root.win.prop("tts-test-status", "") : ""
      tone: result === 2 ? "error" : result === 1 ? "success" : "neutral"
      font.pixelSize: Style.font.body
    }
  }
}
