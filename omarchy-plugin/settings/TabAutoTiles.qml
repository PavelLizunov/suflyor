pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import "controls" as C

// SettingsWindow tab 7: detector preferences and Omarchy tile inactivity.
Column {
  id: root
  property var win: null
  property var service: null
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)

  function p(name, fallback) { return root.win ? root.win.prop(name, fallback) : fallback }
  function tr(msgid, args) { return root.service ? root.service.tr(msgid, args || []) : msgid }
  function call(name, args) {
    if (root.win && root.service) root.service.client.call(root.win.winId, name, args || [])
  }

  readonly property int semanticJobState: p("semantic-job-state", 0)
  readonly property int semanticModelState: p("semantic-model-state", 0)
  readonly property int semanticDownloadPercent: p("semantic-download-percent", 0)
  readonly property int semanticOperationError: p("semantic-operation-error", 0)

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    visible: root.p("semantic-settings-available", false)
    title: root.tr("Question detection & queue")

    C.SettingsRow {
      label: root.tr("Delivery mode")
      C.SettingsComboBox {
        Accessible.name: root.tr("Delivery mode")
        model: [root.tr("Auto-tiles"), root.tr("Question queue (1-click)")]
        currentIndex: root.p("semantic-delivery", 0)
        onSelected: function(index) { root.call("semantic-option-selected", [0, index]) }
      }
    }
    C.StatusLine {
      tone: "muted"
      text: root.tr("Works with any speech recognition backend. Archive and recording settings are unchanged.")
    }
    C.SettingsRow {
      label: root.tr("Question detector")
      C.SettingsComboBox {
        Accessible.name: root.tr("Question detector")
        model: [root.tr("Fast rules"), root.tr("Hybrid with T-Decision")]
        currentIndex: root.p("semantic-detector", 0)
        enabled: root.semanticJobState === 0
        onSelected: function(index) { root.call("semantic-option-selected", [1, index]) }
      }
    }
    C.StatusLine {
      tone: "muted"
      text: root.tr("Applies to auto-tiles and the question queue from the next session. Frequent answers bypass the detector.")
    }
    C.StatusLine {
      tone: "danger"
      text: root.p("semantic-save-failed", false) ? root.tr("Could not save question detection settings.") : ""
    }

    C.WrapBlock {
      visible: root.p("semantic-detector", 0) === 1
      spacing: Style.spacing.lg
      C.StatusLine {
        tone: "muted"
        text: root.tr("Clear questions go straight through. T-Decision checks uncertain phrases. The model uses about 1 or 2.5 GB of memory during a session.")
      }
      C.SettingsRow {
        label: root.tr("Model tier")
        C.SettingsComboBox {
          Accessible.name: root.tr("Model tier")
          model: [root.tr("0.8B Q4_K_M (~0.98 GB)"), root.tr("2B Q6_K (~2.4 GB)")]
          currentIndex: root.p("semantic-tier", 0)
          enabled: root.semanticJobState === 0
          onSelected: function(index) { root.call("semantic-option-selected", [2, index]) }
        }
      }
      C.SettingsRow {
        label: root.tr("Accelerator")
        C.SettingsComboBox {
          Accessible.name: root.tr("Accelerator")
          model: [root.tr("Auto (GPU when cloud AI)"), root.tr("CPU only")]
          currentIndex: root.p("semantic-accelerator", 0)
          onSelected: function(index) { root.call("semantic-option-selected", [3, index]) }
        }
      }
      C.StatusLine {
        text: root.semanticJobState === 1 ? root.tr("Downloading... {}%", [root.semanticDownloadPercent])
          : root.semanticJobState === 2 ? root.tr("Patching metadata...")
          : root.semanticJobState === 3 ? root.tr("Cancelling...")
          : root.semanticJobState === 4 ? root.tr("Deleting model...")
          : root.semanticModelState === 2 ? root.tr("Model installed; install llama-server in Local AI")
          : root.semanticModelState === 1 ? root.tr("Installed")
          : root.semanticModelState === 3 ? root.tr("Model needs verification")
          : root.tr("Not installed")
      }
      C.SuflyorDownloadProgress {
        visible: root.semanticJobState === 1 || root.semanticJobState === 2
        progress: root.semanticDownloadPercent / 100
      }
      C.StatusLine {
        tone: "danger"
        text: root.semanticOperationError === 0 ? ""
          : root.semanticOperationError === 1 ? root.tr("Could not install the question detector model.")
          : root.tr("Could not delete the question detector model.")
      }
      C.SettingsButtonsRow {
        visible: root.semanticJobState !== 4
        C.SettingsButton {
          visible: root.semanticJobState === 0 && (root.semanticModelState === 0 || root.semanticModelState === 3)
          text: root.tr("Install model")
          onClicked: root.call("semantic-model-install")
        }
        C.SettingsDangerButton {
          visible: root.semanticJobState === 0 && root.semanticModelState !== 0
          text: root.tr("Delete")
          onClicked: root.call("semantic-model-delete")
        }
        C.SettingsButton {
          visible: root.semanticJobState > 0 && root.semanticJobState < 4
          enabled: root.semanticJobState !== 3
          text: root.tr("Cancel")
          onClicked: root.call("semantic-model-cancel")
        }
      }
    }
  }

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption {
      text: root.service ? root.service.tr("In fast rules mode, keywords can also open an auto-tile.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.DarkCheck {
      text: root.service ? root.service.tr("Enable auto-tile detector", []) : ""
      checked: root.win ? root.win.prop("auto-tiles-enabled", true) : true
      onToggled: function(checked) {
        if (!root.win || !root.service) return
        root.service.client.set(root.win.winId, "auto-tiles-enabled", checked)
        root.service.client.call(root.win.winId, "auto-tiles-enabled-changed", [checked])
      }
    }
    C.DarkCheck {
      text: root.service ? root.service.tr("Fast answers for calls and interviews", []) : ""
      checked: root.win ? root.win.prop("fast-answers", true) : true
      onToggled: function(checked) {
        if (!root.win || !root.service) return
        root.service.client.set(root.win.winId, "fast-answers", checked)
        root.service.client.call(root.win.winId, "fast-answers-changed", [checked])
      }
    }
    C.SettingsCaption {
      text: root.service ? root.service.tr("A one-line answer, then two or three relevant points; terms under the answer open their definitions.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.DarkCheck {
      text: root.service ? root.service.tr("Listening mode — don't show tiles", []) : ""
      checked: root.win ? root.win.prop("suppress-tiles", false) : false
      onToggled: function(checked) {
        if (!root.win || !root.service) return
        root.service.client.set(root.win.winId, "suppress-tiles", checked)
        root.service.client.call(root.win.winId, "suppress-tiles-changed", [checked])
      }
    }
    C.SettingsCaption {
      text: root.service ? root.service.tr("Only auto-tiles are muted; manual asks still work.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsRow {
      label: root.service ? root.service.tr("Close inactive tiles after (seconds; 0 = never)", []) : ""
      C.SettingsSlider {
        minimum: 0
        maximum: 600
        step: 1
        value: root.win ? root.win.prop("tile-idle-seconds", 30) : 30
        onChanged: function(value) {
          if (root.win && root.service) root.service.client.set(root.win.winId, "tile-idle-seconds", Math.round(value))
        }
        onReleased: function(value) {
          if (root.win && root.service) root.service.client.call(root.win.winId, "tile-idle-seconds-changed", [Math.round(value)])
        }
      }
      C.SettingsCaption {
        text: String(root.win ? root.win.prop("tile-idle-seconds", 30) : 30)
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr("Omarchy only. Interaction restarts the timer. Answers, recording, playback and unsent edits keep the tile open.", []) : ""
      }
    }
    C.SettingsCaption {
      text: root.service ? root.service.tr("Separate words with spaces; questions also trigger.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsTextEdit {
      minimumHeight: Style.space(150)
      text: root.win ? root.win.prop("trigger-keywords-input", "") : ""
      placeholderText: root.service ? root.service.tr("e.g. kubernetes docker postgres", []) : ""
      onEdited: function(text) {
        if (root.win && root.service && text !== root.win.prop("trigger-keywords-input", ""))
          root.service.client.set(root.win.winId, "trigger-keywords-input", text)
      }
    }
    C.SettingsButton {
      text: root.service ? root.service.tr("Save words", []) : ""
      onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "trigger-keywords-save", [root.win.prop("trigger-keywords-input", "")])
    }
  }
}
