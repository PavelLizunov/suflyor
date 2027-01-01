pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons
import "controls" as C

// SettingsWindow tab 12, Linux: GigaAM runs locally. Whisper uses a configured server.
Column {
  id: root
  property var win: null
  property var service: null
  readonly property int provider: win ? win.prop("stt-provider-index", 0) : 0
  readonly property int selectedModel: win ? win.prop("stt-gigaam-model-index", 0) : 0
  readonly property int activeModel: win ? win.prop("stt-gigaam-active-index", -1) : -1
  readonly property bool installing: win ? win.prop("stt-gigaam-installing", false) : false
  readonly property bool failed: win ? win.prop("stt-gigaam-install-failed", false) : false
  readonly property bool cancelled: win ? win.prop("stt-gigaam-install-cancelled", false) : false
  readonly property bool installed: win ? win.prop("stt-gigaam-installed", false) : false
  readonly property string keyAddress: win ? win.prop("stt-whisper-key-address", "") : ""
  readonly property bool hasWhisperKey: keyAddress !== "" && keyAddress === whisperUrl.text
  function editRecognizer(name, value) {
    if (!win || !service) return
    service.client.set(win.winId, name, value)
    if (win.prop("stt-test-result", "") !== "")
      service.client.set(win.winId, "stt-test-result", "")
  }
  readonly property string modelAction: !installed ? "Download / Resume"
    : selectedModel === activeModel ? "Check files" : "Use this model"
  height: implicitHeight
  padding: Style.space(20)
  topPadding: 0
  spacing: Style.space(10)

  C.SettingsCard {
    width: Math.max(0, root.width - root.padding * 2)
    C.SettingsCaption {
      text: root.service ? root.service.tr("Speech-to-text engine. Local options run on this PC (no cloud, no Groq key needed).", []) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsComboBox {
      accessibleName: root.service ? root.service.tr("Speech recognition engine", []) : ""
      model: root.service ? [root.service.tr("Cloud (Groq Whisper)", []), root.service.tr("Local GigaAM", []), root.service.tr("Local Whisper (whisper.cpp)", [])] : []
      currentIndex: root.provider
      enabled: !root.installing
      onSelected: function(index) {
        if (!root.win || !root.service) return
        root.service.client.set(root.win.winId, "stt-provider-index", index)
        root.service.client.call(root.win.winId, "stt-provider-changed", [index])
      }
    }
    C.SettingsCaption {
      visible: root.provider >= 0 && root.provider <= 2
      text: root.service ? root.service.tr(root.provider === 0
        ? "Cloud: audio is sent to Groq's API for recognition. Requires a Groq API key. Supports many languages."
        : root.provider === 1 ? "Local: runs entirely on this PC. GigaAM v3 supports Russian; v4 supports Russian and English."
        : "Local: runs on your whisper-server. Multilingual. Configure the server URL and model below.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsCaption {
      text: root.service ? root.service.tr("Recognition language applies to Whisper and Groq. GigaAM uses the languages supported by the model.", []) : ""
      font.pixelSize: Style.font.body
    }
    C.SettingsComboBox {
      accessibleName: root.service ? root.service.tr("Recognition language", []) : ""
      model: root.service ? [root.service.tr("Auto-detect", []), root.service.tr("Russian", []), root.service.tr("English", [])] : []
      currentIndex: root.win ? root.win.prop("stt-language-index", 0) : 0
      onSelected: function(index) {
        if (!root.win || !root.service) return
        root.service.client.set(root.win.winId, "stt-language-index", index)
        root.service.client.call(root.win.winId, "stt-language-changed", [index])
      }
    }
    C.WrapBlock {
      visible: root.provider === 0
      spacing: Style.space(6)
      C.SettingsCaption {
        text: root.service ? root.service.tr("Cloud recognition model", []) : ""
        font.pixelSize: Style.font.body
      }
      C.SettingsComboBox {
        accessibleName: root.service ? root.service.tr("Cloud recognition model", []) : ""
        model: root.service ? [root.service.tr("Fast — recommended (whisper-large-v3-turbo)", []), root.service.tr("More accurate — slower (whisper-large-v3)", [])] : []
        currentIndex: root.win ? root.win.prop("stt-cloud-model-index", 0) : 0
        onSelected: function(index) {
          if (!root.win || !root.service) return
          root.service.client.set(root.win.winId, "stt-cloud-model-index", index)
          root.service.client.call(root.win.winId, "stt-cloud-model-changed", [index])
        }
      }
    }
    C.WrapBlock {
      visible: root.provider === 1 || root.installing || root.failed || root.cancelled
      spacing: Style.space(6)
      C.SettingsComboBox {
        visible: root.provider === 1
        enabled: !root.installing
        accessibleName: root.service ? root.service.tr("GigaAM model", []) : ""
        model: root.service ? [
          root.service.tr("GigaAM v3 INT8 (214 MiB)", []),
          root.service.tr("GigaAM v4 INT8 (231 MiB)", []),
          root.service.tr("GigaAM v4 INT4 (145 MiB)", [])
        ] : []
        currentIndex: root.selectedModel
        onSelected: function(index) {
          if (root.win && root.service)
            root.service.client.call(root.win.winId, "stt-gigaam-model-changed", [index])
        }
      }
      C.SettingsCaption {
        visible: root.provider === 1 && root.activeModel >= 0
        text: root.service ? root.service.tr(root.activeModel === 2 ? "Selected: GigaAM v4 INT4"
          : root.activeModel === 1 ? "Selected: GigaAM v4 INT8" : "Selected: GigaAM v3 INT8", []) : ""
      }
      C.SettingsCaption {
        visible: root.provider === 1 && root.selectedModel === 0
        text: root.service ? root.service.tr("Folder with model.int8.onnx and vocab.txt", []) : ""
      }
      C.SettingsFieldRow {
        visible: root.provider === 1 && root.selectedModel === 0
        C.SettingsLineEdit {
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          placeholderText: root.service ? root.service.tr("GigaAM model folder", []) : ""
          text: root.win ? root.win.prop("stt-gigaam-dir-input", "") : ""
          onTextEdited: if (root.win && root.service) root.service.client.set(root.win.winId, "stt-gigaam-dir-input", text)
        }
        C.SettingsButton {
          compact: true
          iconName: "check"
          text: root.service ? root.service.tr("Save", []) : ""
          enabled: !root.installing
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-gigaam-dir-save", [root.win.prop("stt-gigaam-dir-input", "")])
        }
      }
      C.StatusLine {
        text: {
          if (!root.service) return ""
          if (root.installing) return root.service.tr("Downloading and verifying…", [])
          if (root.failed) return root.service.tr("Download or activation failed. Retry when ready.", [])
            + " (" + root.service.tr(root.modelAction, []) + ")"
          if (root.cancelled)
            return root.service.tr("Download cancelled. Resume keeps verified files.", [])
          if (root.installed) return root.service.tr("Installed", [])
          return root.service.tr("Not installed", [])
        }
        tone: root.failed ? "danger" : root.installed && !root.installing && !root.cancelled ? "good" : "neutral"
        font.pixelSize: Style.font.body
      }
      C.SettingsCaption {
        visible: root.installing
        text: root.service ? root.service.tr("{} / {} MB downloaded", [root.win ? root.win.prop("stt-gigaam-install-done", "0") : "0", root.win ? root.win.prop("stt-gigaam-install-total", "214") : "214"]) : ""
      }
      C.SuflyorDownloadProgress {
        visible: root.installing
        progress: root.win ? root.win.prop("stt-gigaam-install-progress", 0) : 0
      }
      C.SettingsButtonsRow {
        C.SettingsButton {
          text: root.service ? root.service.tr(root.modelAction, []) : ""
          enabled: !root.installing && !(root.selectedModel === root.activeModel && root.win && root.win.prop("stt-gigaam-custom", false))
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-gigaam-install", [])
        }
        C.SettingsButton {
          visible: root.installing
          text: root.service ? root.service.tr("Cancel", []) : ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-gigaam-install-cancel", [])
        }
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr(root.selectedModel !== 0
          ? "GigaAM v4 runs on the CPU. INT4 uses less disk space than INT8."
          : "On Linux, GigaAM v3 can use an NVIDIA GPU when CUDA acceleration is available and enabled. Otherwise it runs on the CPU.", []) : ""
      }
    }
    C.WrapBlock {
      visible: root.provider === 2
      spacing: Style.space(6)
      C.SettingsCaption {
        text: root.service ? root.service.tr("Server address", []) : ""
      }
      C.SettingsFieldRow {
        C.SettingsLineEdit {
          id: whisperUrl
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          placeholderText: root.service ? root.service.tr("Example: http://127.0.0.1:8081/v1", []) : ""
          text: root.win ? root.win.prop("stt-whisper-url-input", "") : ""
          onTextEdited: root.editRecognizer("stt-whisper-url-input", text)
        }
        C.SettingsButton {
          compact: true
          iconName: "check"
          text: root.service ? root.service.tr("Save", []) : ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-whisper-url-save", [whisperUrl.text])
        }
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr("Token (optional)", []) : ""
      }
      C.SettingsFieldRow {
        C.SettingsLineEdit {
          id: whisperKey
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          password: true
          placeholderText: root.service ? root.service.tr(root.hasWhisperKey ? "Saved token for this address" : "Paste the access token", []) : ""
          text: root.win ? root.win.prop("stt-whisper-bearer-input", "") : ""
          onTextEdited: root.editRecognizer("stt-whisper-bearer-input", text)
        }
        C.SettingsButton {
          compact: true
          iconName: "check"
          text: root.service ? root.service.tr("Save", []) : ""
          enabled: whisperKey.text !== ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-whisper-bearer-save", [whisperKey.text])
        }
      }
      C.SettingsButton {
        visible: root.hasWhisperKey && whisperKey.text === ""
        text: root.service ? root.service.tr("Delete saved token", []) : ""
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-whisper-bearer-save", [""])
      }
      C.SettingsCaption {
        text: root.service ? root.service.tr("Server model ID", []) : ""
      }
      C.SettingsFieldRow {
        C.SettingsLineEdit {
          id: whisperModel
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          placeholderText: root.service ? root.service.tr("Example: whisper-large-v3-turbo", []) : ""
          text: root.win ? root.win.prop("stt-whisper-model-input", "") : ""
          onTextEdited: root.editRecognizer("stt-whisper-model-input", text)
        }
        C.SettingsButton {
          compact: true
          iconName: "check"
          text: root.service ? root.service.tr("Save", []) : ""
          onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-whisper-model-save", [whisperModel.text])
        }
      }
    }
    C.WrapBlock {
      visible: root.provider === 0
      spacing: Style.space(6)
      C.SettingsSeparator {}
      C.StatusLine {
        text: root.win ? root.win.prop("groq-api-key-status", root.service ? root.service.tr("loading...", []) : "") : ""
        font.pixelSize: Style.font.body
      }
      C.SettingsFieldRow {
        C.SettingsLineEdit {
          id: groqKey
          Layout.fillWidth: true
          Layout.minimumWidth: 0
          password: true
          placeholderText: root.service ? root.service.tr("Groq API key", []) : ""
          text: root.win ? root.win.prop("groq-api-key-input", "") : ""
          onTextEdited: root.editRecognizer("groq-api-key-input", text)
        }
        C.SettingsButton {
          compact: true
          iconName: "check"
          enabled: groqKey.text !== ""
          text: root.service ? root.service.tr("Save", []) : ""
          onClicked: {
            if (!root.win || !root.service) return
            root.service.client.call(root.win.winId, "groq-api-key-save", [groqKey.text])
            root.service.client.set(root.win.winId, "groq-api-key-input", "")
          }
        }
      }
      C.SettingsButton {
        text: root.service ? root.service.tr("Get Groq API Key (console.groq.com)", []) : ""
        onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "open-groq-keys-clicked", [])
      }
    }
    C.SettingsSeparator {}
    C.SettingsButton {
      iconName: "diag"
      text: root.service ? root.service.tr("Test STT connection", []) : ""
      enabled: !root.installing && (root.provider !== 1 || root.activeModel === root.selectedModel)
      onClicked: if (root.win && root.service) root.service.client.call(root.win.winId, "stt-test-clicked", [])
    }
    C.StatusLine {
      text: root.win ? root.win.prop("stt-test-result", "") : ""
      tone: "accent"
      font.pixelSize: Style.font.body
    }
  }
}
